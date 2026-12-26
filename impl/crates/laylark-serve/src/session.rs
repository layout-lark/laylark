//! The producer runs exclusively in the owner thread. HTTP never supplies
//! snapshot identities, memory accounting, evidence or traversal decisions.
use crate::http::Wire;
use laylark_raster::{
    Budget, Error, Result,
    engine::{Engine, Event, Plan, Progress, Publication},
};
use laylark_record::{
    display::{Capabilities, VerifiedInputs},
    sidecar::Json,
};
use laylark_view::{
    query::{Need, Store},
    session::{control::Command, *},
};
use std::io::Write;

/// The host supplies the requested data and keeps its W16 leases alive.
pub trait Feed: Store {
    fn supply(&mut self, need: Need) -> Result<()>;
}

/// HTTP rejection or the logical diagnostic of an unsuccessful entry evaluation.
#[derive(Debug)]
pub enum EntryError {
    Rejected(u16),
    Evaluation(Option<String>),
}

/// Bind one trusted snapshot. The factory constructs this inside the session
/// thread so the store and its leases never need to implement Send.
pub trait Scene {
    /// Only evaluation owners expose the retained inputs to I-07 queries.
    fn query_input(&self) -> Option<crate::QueryInput<'_>> {
        None
    }
    /// Opt into authenticated GET for the read-only scene documents.
    fn readonly_gds(&self) -> bool {
        false
    }
    fn query_sidecar(&self) -> Option<&[u8]> {
        self.query_input().and_then(|q| q.record.sidecar_slice())
    }
    fn query_source(&mut self) -> Option<crate::QuerySource<'_>> {
        self.query_input()
            .map(crate::QuerySource::Recording)
            .or_else(|| self.query_sidecar().map(crate::QuerySource::Sidecar))
    }
    /// Return true only when a complete replacement snapshot is ready.
    fn poll(&mut self) -> bool {
        false
    }
    /// Evidence verified by the native owner. The implemented feature
    /// offer remains an independent upper bound on interactive operations.
    fn verified_inputs(&self) -> VerifiedInputs {
        VerifiedInputs::default()
    }
    /// A recording owner calls publish exactly once after preparing its
    /// replacement and before swapping it in. A failed publish cancels it.
    /// Simple scenes without a recording can still signal a cache reset.
    fn refresh(
        &mut self,
        force: bool,
        publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> Result<bool> {
        if force {
            self.invalidate()?;
        } else if !self.poll() {
            return Ok(false);
        }
        publish(&[], self.verified_inputs())?;
        Ok(true)
    }
    /// Publish exactly once before installing a successfully evaluated entry.
    fn select_entry(
        &mut self,
        _body: &[u8],
        _publish: &mut dyn FnMut(&[Change], VerifiedInputs) -> Result<()>,
    ) -> std::result::Result<(), EntryError> {
        Err(EntryError::Rejected(404))
    }
    fn status(&mut self, _latest: Option<&str>) -> std::result::Result<crate::Response<'_>, u16> {
        self.request("/status", b"")
    }
    /// Test a whole, validated I-07 watch batch against the source inventory.
    fn affects(&self, _files: &[SourceFile<'_>]) -> Result<bool> {
        Err(Error::Protocol("no source inventory"))
    }
    /// Replace the snapshot atomically or preserve the last good revision.
    fn invalidate(&mut self) -> Result<()> {
        Err(Error::Protocol("no reload available"))
    }
    fn request(
        &mut self,
        _path: &str,
        _body: &[u8],
    ) -> std::result::Result<crate::Response<'_>, u16> {
        Err(404)
    }
    fn prepare(&mut self, begin: Begin, view: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)>;
}

const OFFER: Offer = Offer {
    lldb_version: 1,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    filter_groups: true,
    electrical: Capabilities { connectivity: false, assertions: false, check_full: false },
};

pub(crate) struct Session<'a> {
    pub budget: &'a Budget<'a>,
    pub engine: Option<Engine<'a>>,
    pub latest: Option<String>,
    // Mirror W16 acceptance across view changes and failed producer attempts.
    pub accepted: (u64, u64),
    pub scene: Box<dyn Scene + 'a>,
}

impl<'a> Session<'a> {
    fn publisher<'p>(
        engine: &'p mut Option<Engine<'a>>,
        latest: &'p mut Option<String>,
    ) -> impl FnMut(&[Change], VerifiedInputs) -> Result<()> + 'p {
        move |changes, verified| {
            // Before open, there is no client revision to supersede.
            let Some(engine) = engine.as_mut() else { return Ok(()) };
            // Reserve for fixed fields, maximum decimal widths and full
            // hexadecimal hashes before advancing the session stamp.
            let capacity = changes
                .len()
                .checked_mul(112)
                .and_then(|n| n.checked_add(256))
                .ok_or(Error::Capacity)?;
            let mut reply = String::new();
            reply.try_reserve_exact(capacity).map_err(|_| Error::Capacity)?;
            let event = engine.invalidate(changes, verified)?;
            encode_invalidation(&mut reply, event);
            *latest = Some(reply);
            Ok(())
        }
    }

    pub(crate) fn refresh(&mut self, force: bool) -> Result<bool> {
        self.scene.refresh(force, &mut Self::publisher(&mut self.engine, &mut self.latest))
    }

    pub(crate) fn select_entry(&mut self, body: &[u8]) -> std::result::Result<(), EntryError> {
        self.scene.select_entry(body, &mut Self::publisher(&mut self.engine, &mut self.latest))
    }

    pub(crate) fn handle(&mut self, wire: &mut Wire, body: &[u8]) -> Result<()> {
        let bad = Error::Protocol("invalid control");
        let json = Json::parse(std::str::from_utf8(body).map_err(|_| bad)?)
            .map_err(|_| Error::Protocol("invalid JSON"))?;
        if control::operation(&json)? == "invalidate" {
            let engine = self.engine.as_mut().ok_or(Error::Stale)?;
            let hit = engine.session().should_invalidate(&json, |rows| self.scene.affects(rows))?;
            if hit {
                if !self.refresh(true)? {
                    return Err(Error::Stale);
                }
                let reply = self.latest.as_deref().ok_or(Error::Stale)?;
                return wire.json(200, reply).map_err(|_| Error::Backpressure);
            }
            let stamp = engine.session().stamp();
            let reply = format!(
                r#"{{"op":"reply","revision":"{}","view":"{}"}}"#,
                stamp.revision, stamp.view
            );
            return wire.json(200, &reply).map_err(|_| Error::Backpressure);
        }
        let Json::Object(ref fields) = json else {
            return Err(Error::Protocol("object required"));
        };
        let request =
            control::unsigned(fields.get("request").ok_or(Error::Protocol("missing request"))?)?;
        if request == 0 {
            return Err(Error::Protocol("zero request"));
        }
        match control::decode(&json)? {
            Command::Open(_) if self.engine.is_none() => {
                let view = fields.get("viewport").ok_or(Error::Protocol("missing viewport"))?;
                self.engine = Some(Engine::open_json(
                    self.budget,
                    view,
                    OFFER,
                    &json,
                    self.scene.verified_inputs(),
                )?);
            }
            Command::View(_) => {
                let engine = self.engine.as_mut().ok_or(Error::Stale)?;
                let Event::View(_) = engine.control(&json, None)? else { return Err(Error::Stale) };
            }
            Command::Query("pick" | "source" | "search" | "exact", ticket) => {
                let engine = self.engine.as_mut().ok_or(Error::Stale)?;
                let reply = match self.scene.query_source() {
                    Some(crate::QuerySource::Recording(input)) => {
                        crate::queries::run(engine, self.budget, ticket, &json, Some(input))
                    }
                    other => crate::run_query(engine, self.budget, ticket, &json, other),
                }?;
                self.accepted.0 = request;
                return wire.json(200, &reply).map_err(|_| Error::Backpressure);
            }
            Command::Begin(begin, []) => {
                let engine = self.engine.as_mut().ok_or(Error::Stale)?;
                if begin.key.stamp != engine.session().stamp()
                    || request <= self.accepted.0
                    || begin.key.tx_id <= self.accepted.1
                {
                    return Err(Error::Stale);
                }
                let result = self.render(wire, begin, &json);
                return match result {
                    Err(Error::Reduce | Error::Capacity) if wire.started.is_none() => {
                        outcome(wire, begin.key, "Reduce")
                    }
                    other => other,
                };
            }
            _ => return Err(Error::Protocol("unsupported control")),
        }
        let s = self.engine.as_ref().ok_or(Error::Stale)?.session();
        let stamp = s.stamp();
        let n = s.negotiated();
        let reply = format!(
            r#"{{"op":"reply","request":"{request}","revision":"{}","view":"{}","limit":"{}","lldb_version":1,"vectors":{},"planes":{},"filter_groups":{},"electrical":{{"connectivity":{},"assertions":{},"check_full":{}}}}}"#,
            stamp.revision,
            stamp.view,
            self.budget.usage().limit,
            n.vectors,
            n.planes,
            n.filter_groups,
            n.electrical.connectivity,
            n.electrical.assertions,
            n.electrical.check_full
        );
        wire.json(200, &reply).map_err(|_| Error::Backpressure)
    }

    fn render(&mut self, wire: &mut Wire, begin: Begin, json: &Json) -> Result<()> {
        let engine = self.engine.as_mut().ok_or(Error::Stale)?;
        let (plan, store) = self.scene.prepare(begin, engine.session().viewport())?;
        let mut run = engine.start_json(json, plan)?;
        self.accepted = (begin.key.request, begin.key.tx_id);
        loop {
            if wire.expired() {
                return Err(Error::Backpressure);
            }
            let progress = match run.advance(begin.key, store) {
                // W26 cancels this attempt before reporting an external blob miss.
                Err(Error::Need(need @ Need::Blob(_))) => {
                    store.supply(need)?;
                    return outcome(wire, begin.key, "RetryWithNewKey");
                }
                result => result?,
            };
            match progress {
                Progress::Pending | Progress::Retry(_) => {}
                Progress::Missing(need) => store.supply(need)?,
                Progress::Ready(p) => return publish(wire, &p),
            }
        }
    }
}

fn encode_invalidation(out: &mut String, event: Invalidation<'_>) {
    use std::fmt::Write;
    let e = event.electrical;
    write!(out,
        r#"{{"op":"invalidate","revision":"{}","view":"{}","electrical":{{"connectivity":{},"assertions":{},"check_full":{}}},"changes":["#,
        event.stamp.revision, event.stamp.view, e.connectivity, e.assertions, e.check_full
    ).expect("writing to String");
    for (i, change) in event.changes.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        write!(out, r#"{{"node":{},"segment_hash":"#, change.node).expect("writing to String");
        match change.segment_hash {
            Some(hash) => write!(out, r#""{hash}""#).expect("writing to String"),
            None => out.push_str("null"),
        }
        out.push('}');
    }
    out.push_str("]}");
}

fn outcome(wire: &mut Wire, key: Key, error: &str) -> Result<()> {
    let reply = format!(
        r#"{{"op":"reply","request":"{}","revision":"{}","view":"{}","key":{key},"error":"{error}"}}"#,
        key.request, key.stamp.revision, key.stamp.view
    );
    wire.json(200, &reply).map_err(|_| Error::Backpressure)
}

// Fixed-size W26 metadata (integer fields and protocol enums only).
// Stream borrowed payloads without copying them out of the charged batch.
fn publish(wire: &mut Wire, p: &Publication<'_>) -> Result<()> {
    wire.headers(200, "application/octet-stream", None).map_err(|_| Error::Backpressure)?;
    packet(wire, p, None).map_err(|_| Error::Backpressure)
}
pub(crate) fn packet(
    wire: &mut impl Write,
    p: &Publication<'_>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> std::io::Result<()> {
    use std::fmt::Write as _;
    let mut text = String::new();
    for msg in p.messages() {
        if cancel.is_some_and(|v| v.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        text.clear();
        write!(text, "{msg}").map_err(std::io::Error::other)?;
        let binary = msg.binary().unwrap_or_default();
        for len in [text.len(), binary.len()] {
            wire.write_all(&u32::try_from(len).map_err(std::io::Error::other)?.to_le_bytes())?;
        }
        for bytes in [text.as_bytes(), binary] {
            wire.write_all(bytes)?;
            wire.write_all(&[0; 7][..(8 - bytes.len() % 8) % 8])?;
        }
    }
    Ok(())
}
