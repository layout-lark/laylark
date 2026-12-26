//! The embedding application links I-13. The viewer supplies immutable
//! evidence, matching GDS and the validated selection for this revision.
use laylark_record::sidecar::Json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckLevel {
    #[default]
    Auto,
    Full,
    Depth(u64),
}
impl CheckLevel {
    pub(crate) fn parse(v: &Json) -> Option<Self> {
        match v {
            Json::String(s) if s == "auto" => Some(Self::Auto),
            Json::String(s) if s == "full" => Some(Self::Full),
            Json::Number(n) => n.parse().ok().map(Self::Depth),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Policy {
    pub level: CheckLevel,
    pub tops: Vec<String>,
    pub memory: Option<u64>,
    pub vertices: Option<u64>,
    pub occurrences: Option<u64>,
}

pub struct CheckInput<'a> {
    pub evidence: &'a [u8],
    pub gds: &'a [u8],
    pub level: CheckLevel,
    pub root: Option<&'a str>,
    pub tops: &'a [String],
    pub memory: Option<u64>,
    pub vertices: Option<u64>,
    pub occurrences: Option<u64>,
}

/// Return encoded E.4 (including any incomplete report), or an HTTP error status.
pub type OfflineChecker = fn(CheckInput<'_>) -> Result<String, u16>;

/// Bind the application's existing laylark-check dependency to the native
/// viewer. Use `checker: Some(laylark_serve::offline_checker!(laylark_check))`
/// in DesignOptions. No checker runs at launch or during evaluation.
#[macro_export]
macro_rules! offline_checker {
    ($checker:path) => {{
        use $checker as checker;
        |input: $crate::CheckInput<'_>| -> ::std::result::Result<::std::string::String, u16> {
            let level = match input.level {
                $crate::CheckLevel::Auto => checker::CheckLevel::Auto,
                $crate::CheckLevel::Full => checker::CheckLevel::Full,
                $crate::CheckLevel::Depth(n) => checker::CheckLevel::Depth(n),
            };
            let mut limits = checker::Limits::default();
            if let Some(n) = input.memory {
                limits.gds_bytes = n;
                limits.geometry.scratch_bytes = n;
            }
            if let Some(n) = input.vertices {
                limits.geometry.vertices = n;
            }
            if let Some(n) = input.occurrences {
                limits.occurrences = n;
            }
            let status = |e| match e {
                checker::Error::Limit(_) => 503u16,
                _ => 409u16,
            };
            let checked = if input.tops.is_empty() {
                checker::check_offline(input.evidence, input.gds, input.root, level, limits)
            } else {
                let ids: Vec<_> = input.tops.iter().map(String::as_str).collect();
                checker::OfflineRequest::decode(input.evidence, input.gds, "", limits)
                    .map_err(status)?
                    .check_roots(&ids, level, None)
            };
            let report = match checked {
                Ok(r) => r,
                Err(f) => f.report.ok_or_else(|| status(f.error))?,
            };
            let mut out = String::new();
            report.write_json(&mut out).map_err(|_| 503u16)?;
            Ok(out)
        }
    }};
}

impl Policy {
    pub(crate) fn run_with_gds_loader<'a>(
        &self,
        checker: Option<OfflineChecker>,
        recording: &laylark_eval::Recording,
        body: &[u8],
        load_gds: impl FnOnce() -> Result<std::borrow::Cow<'a, [u8]>, u16>,
    ) -> Result<String, u16> {
        let mut level = self.level;
        let mut root = None;
        if !body.is_empty() {
            let Json::Object(mut fields) =
                Json::parse(std::str::from_utf8(body).map_err(|_| 400u16)?).map_err(|_| 400u16)?
            else {
                return Err(400);
            };
            if let Some(v) = fields.remove("level") {
                level = match &v {
                    Json::Object(m) if m.len() == 1 => {
                        let Some(Json::Number(n)) = m.get("depth") else { return Err(400) };
                        CheckLevel::Depth(n.parse().map_err(|_| 400u16)?)
                    }
                    v => CheckLevel::parse(v).ok_or(400u16)?,
                };
            }
            if let Some(v) = fields.remove("root") {
                let Json::String(id) = v else { return Err(400) };
                root = Some(id);
            }
            if !fields.is_empty() {
                return Err(400);
            }
        }
        let tops = if root.is_some() { &[][..] } else { self.tops.as_slice() };
        let roots = recording
            .evidence
            .fields()
            .get("logical_roots")
            .and_then(|v| v.as_array())
            .ok_or(409u16)?;
        for id in root.iter().chain(tops) {
            if !roots.iter().any(|r| r.get("logical_root_id").and_then(|v| v.as_str()) == Some(id))
            {
                return Err(400);
            }
        }
        let checker = checker.ok_or(503u16)?;
        let gds = load_gds()?;
        checker(CheckInput {
            evidence: &recording.evidence.encode(),
            gds: &gds,
            root: root.as_deref(),
            tops,
            level,
            memory: self.memory,
            vertices: self.vertices,
            occurrences: self.occurrences,
        })
    }
}
