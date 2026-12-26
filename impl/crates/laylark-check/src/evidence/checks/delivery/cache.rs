//! Caller-owned storage. E.1 digests detect stale entries and accidental corruption.
use super::*;
use laylark_evidence::{Md5Digest, Md5State};
#[derive(Clone)]
pub struct CacheKey<'a> {
    request: Request<'a>,
    input: Input<'a>,
    bound: bool,
    digest: Md5Digest,
    level: CheckLevel,
    gds: String,
    evidence: String,
}
impl PartialEq for CacheKey<'_> {
    fn eq(&self, rhs: &Self) -> bool {
        self.digest == rhs.digest
    }
}
impl Eq for CacheKey<'_> {}
impl std::fmt::Debug for CacheKey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CacheKey").field(&self.digest).finish()
    }
}
impl CacheKey<'_> {
    /// Evaluate a miss once, including the caller's frozen bindings.
    /// Supply a provider exactly when the binding identity is nonempty.
    /// An aborted check returns its report without a reusable entry.
    pub fn evaluate(
        &self,
        bindings: Option<&dyn BindingSource>,
    ) -> Result<(CheckReport, Option<Vec<u8>>)> {
        self.evaluate_once(bindings, false).map_err(|failure| failure.error)
    }

    /// Evaluate a miss once and retain an incomplete E.4 report on a check limit
    /// when the diagnostic budget permits. Admission and encoding errors carry
    /// no report. Neither the check nor binding reads are retried.
    pub fn evaluate_with_incomplete(
        &self,
        bindings: Option<&dyn BindingSource>,
    ) -> std::result::Result<(CheckReport, Option<Vec<u8>>), CheckFailure> {
        self.evaluate_once(bindings, true)
    }

    fn evaluate_once(
        &self,
        bindings: Option<&dyn BindingSource>,
        capture: bool,
    ) -> std::result::Result<(CheckReport, Option<Vec<u8>>), CheckFailure> {
        if self.bound != bindings.is_some() {
            return Err(
                Invalid("cache binding identity and provider must be supplied together").into()
            );
        }
        let report = run(
            self.request,
            self.level,
            bindings,
            Roots::One(self.request.root),
            self.input,
            capture,
        )?;
        let entry = if eligible(self, &report)? { Some(encode(self, &report)?) } else { None };
        Ok((report, entry))
    }
    fn charge(&self, n: usize) -> Result<()> {
        let mut c = GeomContext::new(self.request.limits.geometry);
        c.work(n as u64)
            .map_err(|e| Error::from(e).with_stage("cache").with_root(self.request.root))?;
        Ok(())
    }
    pub fn digest(&self) -> Md5Digest {
        self.digest
    }
}
// Earlier entries can read subcircuit defaults instead of the bound instance.
const VERSION: &[u8] = b"laylark-check/e4/v7";
fn hash(parts: &[&[u8]]) -> Result<Md5Digest> {
    let err = |_| Error::limit("limit:cache").with_stage("cache");
    let mut md = Md5State::new().map_err(err)?;
    for part in parts {
        md.update(&(part.len() as u64).to_be_bytes()).map_err(err)?;
        md.update(part).map_err(err)?;
    }
    md.finish().map_err(err)
}
/// Key for one selected logical root. Include any out-of-band binding,
/// waiver and configuration inputs that supplement the frozen E.3 snapshots.
pub fn cache_key<'a>(
    req: &Request<'a>,
    level: CheckLevel,
    config: &[u8],
    waivers: &[u8],
    bindings: &[u8],
) -> Result<CacheKey<'a>> {
    bind(*req, canonical(req)?, level, config, waivers, bindings)
}
pub(super) fn bind<'a>(
    req: Request<'a>,
    input: Input<'a>,
    level: CheckLevel,
    config: &[u8],
    waivers: &[u8],
    bindings: &[u8],
) -> Result<CacheKey<'a>> {
    let evidence = hex(input.digest)?;
    let gds = digest(req.gds)?;
    if req.evidence.fields().get("gds_md5").and_then(Value::as_str) != Some(&gds) {
        return Err(Invalid("GDS MD5"));
    }
    let l = req.limits;
    let g = l.geometry;
    let depth = match level {
        CheckLevel::Depth(n) => n,
        _ => 0,
    };
    let tag = match level {
        CheckLevel::Depth(_) => 0,
        CheckLevel::Auto => 1,
        CheckLevel::Full => 2,
    };
    let digest = hash(&[
        VERSION,
        env!("CARGO_PKG_VERSION").as_bytes(),
        req.root.as_bytes(),
        gds.as_bytes(),
        evidence.as_bytes(),
        &[tag],
        &depth.to_be_bytes(),
        &g.work.to_be_bytes(),
        &g.vertices.to_be_bytes(),
        &g.scratch_bytes.to_be_bytes(),
        &g.number_bits.to_be_bytes(),
        &l.occurrences.to_be_bytes(),
        &l.gds_records.to_be_bytes(),
        &l.gds_bytes.to_be_bytes(),
        config,
        waivers,
        bindings,
    ])?;
    Ok(CacheKey { digest, level, request: req, input, gds, evidence, bound: !bindings.is_empty() })
}
fn eligible(key: &CacheKey, r: &CheckReport) -> Result<bool> {
    let f = r.fields();
    let [t] = arr(f.get("tops").ok_or(Invalid("tops"))?)? else { return Ok(false) };
    if f.get("completed") != Some(&Value::Bool(true))
        || t.get("completed") != Some(&Value::Bool(true))
    {
        return Ok(false);
    }
    let top = field(t, "check_top")?;
    let inputs = field(t, "inputs_md5")?;
    let s = field(t, "summary")?;
    let n = int(arr(field(t, "instances")?)?.len() as u64);
    Ok(f.get("check_level") == Some(&level_value(key.level)?)
        && s.get("check_level") == f.get("check_level")
        && optional(top, "logical_root_id") == Some(key.request.root)
        && optional(top, "selection_mode") == Some("config_selected")
        && optional(inputs, "check_evidence") == Some(&key.evidence)
        && optional(inputs, "gds") == Some(&key.gds)
        && s.get("expected_instances") == Some(&n)
        && s.get("completed_instances") == Some(&n)
        && s.get("unvisited_instances") == Some(&int(0))
        && arr(field(t, "diagnostics")?)?.is_empty())
}
/// A detached E.4 document carries no proof of its original resource limits.
/// Reproduce it under this key before admission. Prefer [`CacheKey::evaluate`]
/// or [`CacheKey::evaluate_with_incomplete`] on a miss. Bound keys require
/// one of those methods and a provider.
pub fn store_report(key: &CacheKey<'_>, report: &CheckReport) -> Result<Vec<u8>> {
    if key.bound {
        return Err(Invalid("bound reports require CacheKey::evaluate with a provider"));
    }
    if !eligible(key, report)? {
        return Err(Invalid("incomplete or unrelated report"));
    }
    let actual = generate(key.request, key.level, None, false, key.input)?;
    if actual.fields() != report.fields() {
        return Err(Invalid("report does not match keyed evaluation"));
    }
    encode(key, &actual)
}
fn encode(key: &CacheKey<'_>, report: &CheckReport) -> Result<Vec<u8>> {
    struct Size(usize);
    impl std::fmt::Write for Size {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0 = self.0.checked_add(s.len()).ok_or(std::fmt::Error)?;
            Ok(())
        }
    }
    let mut size = Size(0);
    let cache_err = || Error::limit("limit:cache").with_stage("cache").with_root(key.request.root);
    report.write_json(&mut size).map_err(|_| cache_err())?;
    if size.0 > laylark_evidence::Limits::default().max_bytes {
        return Err(Error::limit_exceeded(
            "limit:cache",
            size.0 as u128,
            laylark_evidence::Limits::default().max_bytes as u64,
        )
        .with_stage("cache")
        .with_root(key.request.root));
    }
    key.charge(size.0)?;
    let mut payload = Sink(String::new());
    payload.0.try_reserve_exact(size.0).map_err(|_| cache_err())?;
    report.write_json(&mut payload).map_err(|_| cache_err())?;
    let bytes = payload.0.as_bytes();
    let mut out = vec_for(bytes.len().checked_add(32).ok_or_else(cache_err)?)?;
    out.extend(key.digest.bytes());
    out.extend(hash(&[VERSION, &key.digest.bytes(), bytes])?.bytes());
    out.extend_from_slice(bytes);
    Ok(out)
}
pub fn restore_report(key: &CacheKey, entry: &[u8]) -> Result<Option<CheckReport>> {
    let Some(bytes) = entry.get(32..) else { return Ok(None) };
    let limits = laylark_evidence::Limits::default();
    if bytes.len() > limits.max_bytes || entry[..16] != key.digest.bytes() {
        return Ok(None);
    }
    key.charge(bytes.len())?;
    if entry[16..32] != hash(&[VERSION, &key.digest.bytes(), bytes])?.bytes() {
        return Ok(None);
    }
    let Ok(report) = CheckReport::decode(bytes, limits) else { return Ok(None) };
    if !eligible(key, &report)? {
        return Ok(None);
    }
    Ok(Some(report))
}
