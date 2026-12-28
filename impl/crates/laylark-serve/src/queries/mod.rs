//! Shared, synchronous I-07 adapter for the two W15 recording owners.
//! Only the owner supplies the recording and the verified rerun callback.
use laylark_eval::{LightRecording, Recording, SidecarSource, TraceRequest};
use laylark_raster::{Budget, Error, Result, engine::Engine};
use laylark_record::{
    Bounds, Hash, Layer, Segment,
    graph::{Graph, Placement},
    prov::{DefaultProvenance, ResidentProvenance, SourceTables},
    sidecar::{BlockKind, ContentIndex, Json, Sidecar, StoredGraph},
};
use laylark_view::{
    budget::{Class, InputBytes, Lease},
    query::*,
    session::{
        Session,
        control::{Name, signed, unsigned},
    },
    traverse::Inventory,
};
use std::{
    collections::BTreeMap,
    fmt::{self, Write},
};

mod decode;
mod exact;
mod inventory;
mod search;
mod source;
use decode::{Args, Tier};
use inventory::Data;

pub(crate) const MAX_REPLY: usize = 65536;
const BAD: Error = Error::Protocol("invalid query");

/// Shared read/replay surface implemented by both `Recording` (Wasm) and `LightRecording` (native).
pub trait Recorded {
    #[allow(dead_code)]
    fn generated(&self) -> &laylark_eval::Generated;
    fn sidecar_slice(&self) -> Option<&[u8]>;
    fn sidecar_source(&self) -> SidecarSource<'_>;
    fn sidecar_len(&self) -> u64;
    fn evaluation_steps(&self) -> u64;
    fn replay_interval(
        &self,
        host: &dyn laylark_host::Host,
        config: &laylark_eval::Config,
        options: &laylark_eval::GenerateOptions,
        request: TraceRequest,
    ) -> std::result::Result<laylark_record::prov::CompleteProvenance, laylark_eval::ReplayError>;
}

impl Recorded for Recording {
    fn generated(&self) -> &laylark_eval::Generated {
        &self.generated
    }
    fn sidecar_slice(&self) -> Option<&[u8]> {
        Recording::sidecar_slice(self)
    }
    fn sidecar_source(&self) -> SidecarSource<'_> {
        Recording::sidecar_source(self)
    }
    fn sidecar_len(&self) -> u64 {
        Recording::sidecar_len(self)
    }
    fn evaluation_steps(&self) -> u64 {
        self.generated.evaluation.usage.steps
    }
    fn replay_interval(
        &self,
        host: &dyn laylark_host::Host,
        config: &laylark_eval::Config,
        options: &laylark_eval::GenerateOptions,
        request: TraceRequest,
    ) -> std::result::Result<laylark_record::prov::CompleteProvenance, laylark_eval::ReplayError>
    {
        laylark_eval::replay_interval(host, config, options, self, request)
    }
}

impl Recorded for LightRecording {
    fn generated(&self) -> &laylark_eval::Generated {
        &self.generated
    }
    fn sidecar_slice(&self) -> Option<&[u8]> {
        LightRecording::sidecar_slice(self)
    }
    fn sidecar_source(&self) -> SidecarSource<'_> {
        LightRecording::sidecar_source(self)
    }
    fn sidecar_len(&self) -> u64 {
        LightRecording::sidecar_len(self)
    }
    fn evaluation_steps(&self) -> u64 {
        self.generated.evaluation.usage.steps
    }
    fn replay_interval(
        &self,
        host: &dyn laylark_host::Host,
        config: &laylark_eval::Config,
        options: &laylark_eval::GenerateOptions,
        request: TraceRequest,
    ) -> std::result::Result<laylark_record::prov::CompleteProvenance, laylark_eval::ReplayError>
    {
        laylark_eval::replay_interval_light(host, config, options, self, request)
    }
}

impl<T: Recorded + ?Sized> Recorded for Box<T> {
    fn generated(&self) -> &laylark_eval::Generated {
        (**self).generated()
    }
    fn sidecar_slice(&self) -> Option<&[u8]> {
        (**self).sidecar_slice()
    }
    fn sidecar_source(&self) -> SidecarSource<'_> {
        (**self).sidecar_source()
    }
    fn sidecar_len(&self) -> u64 {
        (**self).sidecar_len()
    }
    fn evaluation_steps(&self) -> u64 {
        (**self).evaluation_steps()
    }
    fn replay_interval(
        &self,
        host: &dyn laylark_host::Host,
        config: &laylark_eval::Config,
        options: &laylark_eval::GenerateOptions,
        request: TraceRequest,
    ) -> std::result::Result<laylark_record::prov::CompleteProvenance, laylark_eval::ReplayError>
    {
        (**self).replay_interval(host, config, options, request)
    }
}

impl<T: Recorded + ?Sized> Recorded for std::sync::Arc<T> {
    fn generated(&self) -> &laylark_eval::Generated {
        (**self).generated()
    }
    fn sidecar_slice(&self) -> Option<&[u8]> {
        (**self).sidecar_slice()
    }
    fn sidecar_source(&self) -> SidecarSource<'_> {
        (**self).sidecar_source()
    }
    fn sidecar_len(&self) -> u64 {
        (**self).sidecar_len()
    }
    fn evaluation_steps(&self) -> u64 {
        (**self).evaluation_steps()
    }
    fn replay_interval(
        &self,
        host: &dyn laylark_host::Host,
        config: &laylark_eval::Config,
        options: &laylark_eval::GenerateOptions,
        request: TraceRequest,
    ) -> std::result::Result<laylark_record::prov::CompleteProvenance, laylark_eval::ReplayError>
    {
        (**self).replay_interval(host, config, options, request)
    }
}

pub struct Input<'a> {
    pub record: &'a dyn Recorded,
    pub host: &'a dyn laylark_host::Host,
    pub config: &'a laylark_eval::Config,
    pub options: &'a laylark_eval::GenerateOptions,
}

#[derive(Default)]
struct Reply(String);
impl Write for Reply {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > MAX_REPLY - self.0.len() {
            return Err(fmt::Error);
        }
        self.0.try_reserve(s.len()).map_err(|_| fmt::Error)?;
        self.0.push_str(s);
        Ok(())
    }
}
impl Reply {
    fn push(&mut self, value: impl fmt::Display) -> Result<()> {
        write!(self, "{value}").map_err(|_| Error::Reduce)
    }
    fn header(&mut self, t: Ticket) -> Result<()> {
        self.push(format_args!(
            r#"{{"op":"reply","revision":"{}","view":"{}","request":"{}","group":{},"#,
            t.stamp.revision, t.stamp.view, t.request, t.group
        ))
    }
    fn comma(&mut self) -> Result<()> {
        if !self.0.ends_with('[') {
            self.push(",")?;
        }
        Ok(())
    }
}

fn consume(work: &mut u64, units: u64) -> Result<()> {
    *work = work.checked_sub(units).ok_or(Error::Reduce)?;
    Ok(())
}

/// A disk-backed owner can reuse its graph and pin only the pages
/// actually requested by the query.
pub trait QueryFeed {
    fn prepare_pick(&mut self, pick: Pick<'_>) -> Result<()>;
    fn finish_pick(&mut self) {}
    fn recording_input(&self) -> Option<Input<'_>> {
        None
    }
    fn snapshot(&self, revision: u64) -> Snapshot<'_>;
    fn supply_query(&mut self, need: Need) -> Result<()>;
}

pub enum QuerySource<'a> {
    #[allow(dead_code, reason = "the Wasm binding has no disk-backed owner")]
    Live(&'a mut dyn QueryFeed),
    Recording(Input<'a>),
    /// The native owner certifies conservative hierarchy bounds separately
    /// from the immutable provenance graph. Only picks use this projection.
    #[allow(dead_code, reason = "the Wasm binding shares only the recording path")]
    Indexed(Input<'a>, &'a Graph, &'a dyn Inventory),
    #[allow(dead_code, reason = "the Wasm binding shares this module but owns only recordings")]
    Sidecar(&'a [u8]),
}

#[allow(
    dead_code,
    reason = "the Wasm binding uses run_source directly for recordings and standalone GDS"
)]
pub(crate) fn run(
    engine: &mut Engine<'_>,
    budget: &Budget<'_>,
    ticket: Ticket,
    json: &Json,
    input: Option<Input<'_>>,
) -> Result<String> {
    run_source(engine, budget, ticket, json, input.map(QuerySource::Recording))
}

pub fn run_source(
    engine: &mut Engine<'_>,
    budget: &Budget<'_>,
    ticket: Ticket,
    json: &Json,
    input: Option<QuerySource<'_>>,
) -> Result<String> {
    if ticket.stamp != engine.session().stamp() {
        return Err(Error::Stale);
    }
    // Neither recording owner installs nonzero filter definitions.
    if ticket.request == 0 || ticket.group != 0 {
        return Err(BAD);
    }
    let (args, work) = decode::request(json)?;
    engine.with_query(ticket, |session| {
        let mut out = Reply::default();
        let result = (|| {
            let input = input.ok_or(Error::Unavailable("no recording"))?;
            let _output = budget.reserve(Class::Transfer, MAX_REPLY as u64)?;
            match input {
                QuerySource::Live(feed) => {
                    let needs_recording = match &args {
                        Args::Pick(_, _, _, f) => !f.pins || !f.shapes,
                        _ => true,
                    };
                    if needs_recording && let Some(recording) = feed.recording_input() {
                        execute(
                            session,
                            budget,
                            ticket,
                            &QuerySource::Recording(recording),
                            args,
                            work,
                            &mut out,
                        )
                    } else {
                        live(session, ticket, feed, args, work, &mut out)
                    }
                }
                _ => execute(session, budget, ticket, &input, args, work, &mut out),
            }
        })();
        if let Err(error) = result {
            // Discard every provisional hit, trace and measurement on failure.
            out.0.clear();
            out.header(ticket)?;
            match error {
                Error::Need(need) => {
                    out.push(format_args!(r#""status":"pending","pending":{need}}}"#))?
                }
                Error::Reduce | Error::Capacity | Error::Backpressure => {
                    out.push(r#""status":"unavailable","reason":"reduce"}"#)?;
                }
                Error::Unavailable(_) | Error::Unsupported { .. } => {
                    out.push(r#""status":"unavailable"}"#)?;
                }
                other => return Err(other),
            }
        }
        Ok(out.0)
    })
}

fn live(
    session: &Session<'_>,
    ticket: Ticket,
    feed: &mut dyn QueryFeed,
    args: Args<'_>,
    work: u64,
    out: &mut Reply,
) -> Result<()> {
    let result = live_inner(session, ticket, feed, args, work, out);
    feed.finish_pick();
    result
}

fn live_inner(
    session: &Session<'_>,
    ticket: Ticket,
    feed: &mut dyn QueryFeed,
    args: Args<'_>,
    mut work: u64,
    out: &mut Reply,
) -> Result<()> {
    let max_rounds = if matches!(args, Args::Pick(_, _, true, _)) { 256 } else { 32 };
    if let Args::Pick(pick, ref layers, _, _) = args {
        if pick.limit as usize > MAX_REPLY / 64 {
            return Err(Error::Reduce);
        }
        feed.prepare_pick(Pick { layers, ..pick })?;
    }
    // A coarse pick reports a missing page in-band, whereas exact
    // propagates Need. Retry within the same ticket, never exposing a
    // partially serialized result. Bound the number of new reads per call.
    for _ in 0..=max_rounds {
        consume(&mut work, 1)?;
        out.0.clear();
        let need = {
            let q = session.query(ticket, feed.snapshot(ticket.stamp.revision))?;
            match args {
                Args::Pick(pick, ref layers, dedup_layers, filter) => {
                    let req = Pick { layers, work, ..pick };
                    let picks = if dedup_layers {
                        q.pick_layers_filtered(req, filter)?
                    } else {
                        q.pick_filtered(req, filter)?
                    };
                    match picks.first_missing {
                        Some(need) => need,
                        None => return out.push(picks),
                    }
                }
                Args::Exact(node, ordinal) => {
                    out.header(ticket)?;
                    match exact::write(out, &q, node, ordinal, work, true) {
                        Err(Error::Need(n)) => n,
                        result => return result,
                    }
                }
                _ => return Err(Error::Unavailable("no source evidence")),
            }
        };
        feed.supply_query(need)?;
    }
    Err(Error::Reduce)
}

fn execute(
    session: &Session<'_>,
    budget: &Budget<'_>,
    ticket: Ticket,
    input: &QuerySource<'_>,
    args: Args<'_>,
    mut work: u64,
    out: &mut Reply,
) -> Result<()> {
    let (inline_bytes, spilled_source, limit) = match input {
        QuerySource::Live(_) => return Err(BAD),
        QuerySource::Recording(input) | QuerySource::Indexed(input, ..) => {
            if let Some(bytes) = input.record.sidecar_slice() {
                (Some(bytes), None, bytes.len() as u64)
            } else {
                (None, Some(input.record.sidecar_source()), input.record.sidecar_len())
            }
        }
        QuerySource::Sidecar(bytes) => {
            if !matches!(args, Args::Pick(..) | Args::Exact(..)) {
                return Err(Error::Unavailable("no source evidence"));
            }
            (Some(*bytes), None, bytes.len() as u64)
        }
    };
    let is_spilled = spilled_source.is_some();
    consume(&mut work, 1)?;
    let (pin, side) = if let Some(ref bytes) = inline_bytes {
        let pin = budget.reserve(Class::Pinned, limit)?;
        let side = Sidecar::open(bytes, limit)?;
        (Some(pin), side)
    } else {
        let meta_limit = budget.usage().limit;
        let side = Sidecar::open(spilled_source.as_ref().unwrap(), meta_limit)?;
        (None, side)
    };
    consume(&mut work, side.blocks().len() as u64)?;
    // Charge before decoding: every resident node, edge and index row
    // occupies at least one encoded byte, even with one-byte varints.
    for block in side.blocks() {
        if block.is(BlockKind::Skeleton)
            || block.is(BlockKind::ContentIndex)
            || block.is(BlockKind::CompanionIndex)
        {
            consume(&mut work, block.length)?;
        }
    }
    let metadata = side
        .blocks()
        .iter()
        .filter(|b| !b.is(BlockKind::SegmentPack) && !b.is(BlockKind::SourceText))
        .map(|b| b.length)
        .sum::<u64>();
    let _decoded =
        budget.reserve(Class::Decoded, metadata.checked_mul(16).ok_or(Error::Reduce)?)?;
    let index = side.content_index(limit)?.ok_or(Error::Unavailable("no index"))?;
    let stored = side.load_graph(limit)?;
    let graph = stored.graph();
    let skeleton = Hash::of(&side.block_bytes(0, limit)?);
    let mut data = match (pin, inline_bytes, input) {
        (Some(pin), Some(bytes), _) => {
            Data::load_inline(pin, bytes, &side, &stored, &index, &args, &mut work)?
        }
        (None, None, QuerySource::Recording(inp) | QuerySource::Indexed(inp, ..)) => {
            Data::load_spilled(
                inp.record.sidecar_source(),
                limit,
                &side,
                &stored,
                &index,
                &args,
                &mut work,
            )?
        }
        _ => return Err(BAD),
    };
    let physical = match (input, &args) {
        (QuerySource::Indexed(_, projection, safe), Args::Pick(..)) => {
            data.certified = Some(*safe);
            *projection
        }
        _ => graph,
    };
    if let Args::Pick(pick, layers, dedup_layers, filter) = args {
        // Each encoded hit needs more than 64 bytes. Never let an
        // untrusted u32 drive a larger allocation than a reply can use.
        if pick.limit as usize > MAX_REPLY / 64 {
            return Err(Error::Reduce);
        }
        let max_rounds = if !is_spilled {
            0
        } else if dedup_layers {
            256
        } else {
            32
        };
        for _ in 0..=max_rounds {
            let need = {
                let q = session.query(
                    ticket,
                    Snapshot {
                        revision: ticket.stamp.revision,
                        skeleton,
                        graph: physical,
                        store: &data,
                    },
                )?;
                let req = Pick { layers: &layers, work, ..pick };
                let picks = if dedup_layers {
                    q.pick_layers_filtered(req, filter)?
                } else {
                    q.pick_filtered(req, filter)?
                };
                match picks.first_missing {
                    Some(need) if is_spilled => need,
                    _ => return out.push(picks),
                }
            };
            consume(&mut work, 1)?;
            data.supply_spilled(budget, need)?;
        }
        return Err(Error::Reduce);
    }
    if let Args::Exact(node, ordinal) = args {
        let max_rounds = if is_spilled { 16 } else { 0 };
        for _ in 0..=max_rounds {
            out.0.clear();
            out.header(ticket)?;
            let need = {
                let q = session.query(
                    ticket,
                    Snapshot {
                        revision: ticket.stamp.revision,
                        skeleton,
                        graph: physical,
                        store: &data,
                    },
                )?;
                match exact::write(out, &q, node, ordinal, work, false) {
                    Err(Error::Need(need)) if is_spilled => need,
                    result => return result,
                }
            };
            consume(&mut work, 1)?;
            data.supply_spilled(budget, need)?;
        }
        return Err(Error::Reduce);
    }
    let (QuerySource::Recording(input) | QuerySource::Indexed(input, ..)) = input else {
        return Err(Error::Unavailable("no recording"));
    };
    let block = |kind| {
        let i = side
            .blocks()
            .iter()
            .position(|b| b.is(kind))
            .ok_or(Error::Unavailable("missing source evidence"))?;
        Ok::<_, Error>(side.block_bytes(i, limit)?)
    };
    let tables = SourceTables::decode(&block(BlockKind::SourceTables)?)?;
    let resident = ResidentProvenance::decode(&block(BlockKind::ResidentProvenance)?)?;
    let files = side
        .header
        .sources
        .as_ref()
        .ok_or(Error::Unavailable("no source table"))?
        .iter()
        .map(|row| row.path.as_str())
        .collect::<Vec<_>>();
    let ids = stored.identities(limit)?;
    let routes = stored.event_routes(limit)?;
    let sources = Sources {
        skeleton,
        tables: &tables,
        resident: &resident,
        files: &files,
        statements: &[],
        identities: ids.as_ref(),
        routes: routes.as_ref(),
    };
    match args {
        Args::Search(mut request) => {
            out.header(ticket)?;
            let q = session.query(
                ticket,
                Snapshot {
                    revision: ticket.stamp.revision,
                    skeleton,
                    graph: physical,
                    store: &data,
                },
            )?;
            request.work = work;
            search::write(out, &q, &sources, graph, request, &side, &index)
        }
        Args::Source(req) => {
            let max_rounds = if is_spilled { 32 } else { 0 };
            let mut found = None;
            for _ in 0..=max_rounds {
                out.0.clear();
                out.header(ticket)?;
                let mut attempt_work = work;
                let need = {
                    let q = session.query(
                        ticket,
                        Snapshot {
                            revision: ticket.stamp.revision,
                            skeleton,
                            graph: physical,
                            store: &data,
                        },
                    )?;
                    match source::write(out, &q, &sources, graph, &req, &mut attempt_work) {
                        Ok(owner) => {
                            found = Some((owner, attempt_work));
                            break;
                        }
                        Err(Error::Need(need)) if is_spilled => need,
                        Err(err) => return Err(err),
                    }
                };
                consume(&mut work, 1)?;
                data.supply_spilled(budget, need)?;
            }
            let (owner, mut work) = found.ok_or(Error::Reduce)?;
            if req.tier == Tier::Complete {
                data.rerun(budget, input, graph, owner, req.ordinal, &mut work)?;
                let record =
                    Snapshot { revision: ticket.stamp.revision, skeleton, graph, store: &data };
                session
                    .query(ticket, record)?
                    .complete(&sources, owner, req.ordinal, |entry| source::complete(out, entry))?;
            }
            out.push("}")
        }
        _ => Err(BAD),
    }
}
