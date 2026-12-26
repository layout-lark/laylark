use super::*;
use input::{BlobCache, Object, Pull, RenderStore, Window};
use laylark_raster::{
    Error as RasterError,
    engine::{Progress, Publication, Run},
};
use laylark_view::{query::Need, session::control};
use request::Manifest;

fn interrupt(run: &mut Run<'_, '_, '_>, j: &Json, limit: u32) -> Result<bool> {
    if !matches!(op(j)?, "cancel" | "budget" | "view") {
        return Err(Failure::Busy);
    }
    budget_check(j, limit)?;
    let event = run.control(j)?;
    let stopped = matches!(event, Event::Cancelled(_) | Event::View(_));
    respond(event)?;
    Ok(stopped)
}

pub(super) async fn produce<'a>(
    b: &'a Budget<'a>,
    engine: &mut Engine<'a>,
    saved: Option<&evaluation::Snapshot<'_>>,
    pinned_blobs: &mut BlobCache<'a>,
    ticket: &mut u32,
    limit: u32,
    j: Json,
) -> Result<Option<Publication<'a>>> {
    let begin = field(&j, "begin")?;
    let key = control::key(begin)?;
    if key.stamp != engine.session().stamp() {
        return Err(Failure::Stale);
    }
    let manifest = Manifest::parse(&j, b)?;
    let mut run = engine.start_json(begin, manifest.plan())?;
    drop(j);
    let mut window = Window::default();
    let mut pending: Option<Pull> = None;
    reply(r#"{"op":"pending"}"#);
    loop {
        match next().await {
            Call::RejectedConfig(..) => port::set_error(Some(Failure::Busy)),
            Call::Request(json, data) => {
                if data.len != 0 {
                    port::set_error(Some(Failure::Invalid));
                    continue;
                }
                match interrupt(&mut run, &json, limit) {
                    Ok(true) => return Ok(None),
                    Ok(false) => (),
                    Err(e) => port::set_error(Some(e)),
                }
            }
            Call::Feed(id, bytes) => {
                let Some(pull) = pending.filter(|p| p.ticket == id) else {
                    port::set_error(Some(Failure::Stale));
                    continue;
                };
                if let Err(e) = window.feed(b, pull.object, bytes) {
                    if matches!(e, Failure::Reduce | Failure::Abort) {
                        return Err(e);
                    }
                    port::set_error(Some(e));
                    continue;
                }
                pending = None;
                if let Object::Segment(n, seg_hash) = pull.object
                    && let Some(h) = manifest.origins(n, seg_hash)
                {
                    let pull = Pull::new(ticket, Object::Origins(n, h))?;
                    pending = Some(pull);
                    reply(pull);
                } else {
                    reply(r#"{"op":"pending"}"#);
                }
            }
            Call::Poll => {
                if let Some(pull) = pending {
                    reply(pull);
                    continue;
                }
                let advance = {
                    let store = RenderStore { window: &window, blobs: pinned_blobs };
                    run.advance(key, &store)
                };
                match advance {
                    // W26 cancels this attempt before reporting an external blob miss.
                    // Pin the blob into the session-scoped side cache and ask the host to
                    // retry with a fresh key (matching laylark-serve/src/session.rs).
                    Err(RasterError::Need(Need::Blob(h))) => {
                        let Some(snap) = saved else {
                            return Err(Failure::Unsupported);
                        };
                        let bytes = snap.packed_blob(h, u64::from(limit))?;
                        pinned_blobs.pin(b, h, bytes)?;
                        reply(format_args!(
                            r#"{{"op":"reply","request":"{}","revision":"{}","view":"{}","key":{key},"error":"RetryWithNewKey"}}"#,
                            key.request, key.stamp.revision, key.stamp.view
                        ));
                        return Ok(None);
                    }
                    Ok(Progress::Missing(Need::Blob(h))) => {
                        let Some(snap) = saved else {
                            return Err(Failure::Unsupported);
                        };
                        let bytes = snap.packed_blob(h, u64::from(limit))?;
                        pinned_blobs.pin(b, h, bytes)?;
                        reply(r#"{"op":"pending"}"#);
                    }
                    Ok(Progress::Missing(need)) => {
                        let pull = Pull::new(ticket, Object::try_from(need)?)?;
                        pending = Some(pull);
                        reply(pull);
                    }
                    Ok(Progress::Ready(output)) => return Ok(Some(output)),
                    Ok(Progress::Retry(report)) => {
                        window = Window::default();
                        reply(report);
                    }
                    Ok(Progress::Pending) => {
                        window = Window::default();
                        reply(r#"{"op":"pending"}"#);
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
}
