//! A pinned task owns the budget, engine and in-flight borrows. It suspends
//! only on the local mailbox. A host call supplies exactly one command.
use super::*;
use laylark_raster::{
    Budget,
    engine::{Engine, Event},
};
use laylark_view::{
    budget::{Class, InputBytes, Usage},
    session::{Stamp, control::Command},
};
use port::{Call, next, reply};
use request::{OFFER, budget_check, field, op};

mod render;
mod rgba;

fn ack(stamp: Stamp) {
    reply(format_args!(
        r#"{{"op":"reply","revision":"{}","view":"{}"}}"#,
        stamp.revision, stamp.view
    ));
}

fn stats(b: &Budget<'_>) {
    reply(format_args!(
        r#"{{"op":"stats","limit":"{}","pinned":"{}","decoded":"{}","scratch":"{}","transfer":"{}","display":"{}"}}"#,
        b.usage().limit,
        b.charged(Class::Pinned),
        b.charged(Class::Decoded),
        b.charged(Class::Scratch),
        b.charged(Class::Transfer),
        b.charged(Class::Display)
    ));
}

fn control<'a>(
    b: &'a Budget<'a>,
    engine: &mut Engine<'a>,
    saved: Option<&evaluation::Snapshot<'_>>,
    j: &Json,
    data: buffers::Input,
    limit: u32,
) -> Result<()> {
    if op(j)? == "stats" && data.len == 0 {
        stats(b);
        return Ok(());
    }
    // Only the retained recording can supply addresses and evidence.
    let cmd = laylark_view::session::control::decode(j)?;
    if let Command::Query("pick" | "source" | "search" | "exact", ticket) = cmd {
        if data.len != 0 {
            return Err(Failure::Invalid);
        }
        let source = saved.map(evaluation::Snapshot::query_source);
        reply(queries::run_source(engine, b, ticket, j, source)?);
        return Ok(());
    }
    if matches!(cmd, Command::Query(..) | Command::CancelQuery(_)) {
        return Err(Failure::Unsupported);
    }
    if matches!(cmd, Command::Budget(..)) {
        budget_check(j, limit)?;
    }
    let event = if data.len == 0 {
        engine.control(j, None)?
    } else {
        if !matches!(cmd, Command::Frame(..)) || data.len > FRAME {
            return Err(Failure::Invalid);
        }
        let pin = b.reserve(Class::Pinned, u64::from(data.len))?;
        data.read(|bytes| Ok(engine.control(j, Some(InputBytes::pinned(&pin, bytes)?))?))?
    };
    match event {
        Event::Received(batch) => {
            reply(format_args!(r#"{{"op":"reply","count":"{}"}}"#, batch.frames().len()))
        }
        other => respond(other)?,
    }
    Ok(())
}

fn respond(event: Event<'_>) -> Result<()> {
    use laylark_record::cache::Pressure;
    match event {
        Event::View(stamp) => ack(stamp),
        Event::Budget(Pressure::SerialLimit) => return Err(Failure::Abort),
        Event::Budget(Pressure::Reduce) => return Err(Failure::Reduce),
        Event::Budget(Pressure::Fits) | Event::Accepted => reply(r#"{"op":"reply"}"#),
        Event::Cancelled(c) => port::send(laylark_raster::engine::Message::Cancelled(c)),
        Event::Received(_) => return Err(Failure::Busy),
    }
    Ok(())
}

async fn dispatch<'a>(
    b: &'a Budget<'a>,
    session: &mut Option<Engine<'a>>,
    saved: &mut Option<evaluation::Snapshot<'a>>,
    pinned_blobs: &mut input::BlobCache<'a>,
    ticket: &mut u32,
    limit: u32,
    call: Call,
) -> Result<()> {
    if let Call::RejectedConfig(revision, d) = call {
        let engine = session.as_ref().ok_or(Failure::Busy)?;
        if revision != engine.session().stamp().revision {
            return Err(Failure::Stale);
        }
        let share = b.usage().limit / 5;
        let _output = b.reserve(Class::Transfer, share)?;
        let text = laylark_diag::render::to_json(&d, &laylark_diag::render::PlainSources);
        if text.len() as u64 > share {
            return Err(Failure::Reduce);
        }
        return port::product("diagnostic", revision, text.as_bytes()).await;
    }
    let Call::Request(j, data) = call else { return Err(Failure::Busy) };
    let name = op(&j)?;
    if name == "open" && session.is_none() && data.len == 0 {
        let engine = Engine::open_json(b, field(&j, "viewport")?, OFFER, &j, Default::default())?;
        let n = engine.session().negotiated();
        reply(format_args!(
            r#"{{"op":"open","revision":"1","view":"1","limit":"{limit}","lldb_version":1,"vectors":{},"planes":{},"filter_groups":{},"electrical":{{"connectivity":false,"assertions":false,"check_full":false}}}}"#,
            n.vectors, n.planes, n.filter_groups
        ));
        *session = Some(engine);
        return Ok(());
    }
    let engine = session.as_mut().ok_or(Failure::Busy)?;
    if evaluation::handles(name) {
        if matches!(name, "record" | "record_gds") {
            pinned_blobs.clear();
            if let Some(snap) = saved.as_mut() {
                snap.clear_scene();
            }
        }
        return evaluation::dispatch(b, engine, saved, j, data).await;
    }
    if name == "invalidate" && data.len == 0 {
        if !engine
            .session()
            .should_invalidate(&j, |files| saved.as_ref().ok_or(Error::Stale)?.changed(files))?
        {
            ack(engine.session().stamp());
            return Ok(());
        }
        let stamp = engine.invalidate(&[], Default::default())?.stamp;
        *saved = None;
        pinned_blobs.clear();
        reply(format_args!(
            r#"{{"op":"invalidate","revision":"{}","view":"{}"}}"#,
            stamp.revision, stamp.view
        ));
        return Ok(());
    }
    if name == "render_rgba" && data.len == 0 {
        let rev = engine.session().stamp().revision;
        return rgba::render_rgba(b, rev, saved, j).await;
    }
    if name == "cancel_rgba" && data.len == 0 {
        // Benign no-op when no RGBA render is in flight (late cancel).
        reply(r#"{"op":"reply"}"#);
        return Ok(());
    }
    if name == "viewport_texts" && data.len == 0 {
        let rev = engine.session().stamp().revision;
        return rgba::viewport_texts(b, rev, saved, j).await;
    }
    if name == "render" && data.len == 0 {
        let result =
            render::produce(b, engine, saved.as_ref(), pinned_blobs, ticket, limit, j).await;
        engine.release_tiles();
        let Some(output) = result? else { return Ok(()) };
        for (i, msg) in output.messages().enumerate() {
            if i != 0 {
                while !matches!(next().await, Call::Poll) {
                    port::set_error(Some(Failure::Busy));
                }
            }
            port::send(msg);
        }
        return Ok(());
    }
    control(b, engine, saved.as_ref(), &j, data, limit)
}

pub(crate) async fn serve(limit: u32) {
    let Ok(budget) = Budget::new(Usage { limit: u64::from(limit), ..Default::default() }, None)
    else {
        return;
    };
    let mut session = None;
    let mut saved = None;
    let mut pinned_blobs = input::BlobCache::default();
    let mut ticket = 0;
    loop {
        let call = next().await;
        if let Err(e) =
            dispatch(&budget, &mut session, &mut saved, &mut pinned_blobs, &mut ticket, limit, call)
                .await
        {
            port::set_error(Some(e));
        }
    }
}
