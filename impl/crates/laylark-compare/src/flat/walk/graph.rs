use std::{collections::BTreeMap, rc::Rc};

use laylark_gds::record::RecordKind;
use laylark_geom::GeomContext;

use crate::{CompareError, model::Structure, reader::Budget};

use super::{Cache, Site, Source};
use crate::flat::{pose, report::Uncompared};

const STATE_BYTES: u64 = 64;
const FRAME_BYTES: u64 = 64;

#[derive(Clone, Copy)]
enum State {
    Active,
    Complete(u64),
}

struct Frame<'a> {
    name: &'a [u8],
    data: Rc<Structure>,
    next: usize,
    height: u64,
}

/// Validate definitions once per side, independently of their placements.
/// Completed subtrees store their maximum depth so a shared definition also
/// observes the limit when reached again by a longer path.
pub(super) fn validate<'a>(
    source: &Source<'a>,
    root: &'a [u8],
    cache: &mut Cache<'a>,
    budget: &mut Budget,
    ctx: &mut GeomContext,
) -> Result<BTreeMap<u64, Uncompared>, CompareError> {
    budget.charge(
        STATE_BYTES + FRAME_BYTES,
        source.side,
        source.index.structures[root].range.start,
    )?;
    let mut states = BTreeMap::from([(root, State::Active)]);
    let mut stack =
        vec![Frame { name: root, data: cache.load(source, root, budget)?, next: 0, height: 0 }];
    let mut uncompared = BTreeMap::new();
    loop {
        let depth = stack.len() as u64;
        let Some(frame) = stack.last_mut() else { break };
        let Some(element) = frame.data.elements.get(frame.next) else {
            let frame = stack.pop().expect("active frame");
            states.insert(frame.name, State::Complete(frame.height));
            budget.release(FRAME_BYTES);
            if let Some(parent) = stack.last_mut() {
                parent.height = parent.height.max(frame.height + 1);
            }
            continue;
        };
        frame.next += 1;
        let Some(field) = element.field(RecordKind::ReferenceName) else { continue };
        let site = Site { side: source.side, name: frame.name, offset: element.position.offset };
        ctx.work(1).map_err(|error| site.geometry(error))?;
        let target = source.target(field)?;
        let height = match states.get(target).copied() {
            Some(State::Active) => {
                return Err(source.reference_error(
                    field,
                    target,
                    "cycle on the active placement path",
                ));
            }
            Some(State::Complete(height)) => Some(height),
            None => None,
        };
        if depth > source.limits.max_depth || height.unwrap_or(0) > source.limits.max_depth - depth
        {
            return Err(CompareError::ExpansionLimit {
                side: source.side,
                offset: site.offset,
                resource: "depth",
                limit: source.limits.max_depth,
            });
        }
        if let Some(reason) = pose::unsupported(element) {
            budget.charge(
                128 + (frame.name.len() + target.len()) as u64,
                source.side,
                site.offset,
            )?;
            uncompared.insert(
                site.offset,
                Uncompared {
                    side: source.side,
                    structure: frame.name.into(),
                    target: target.into(),
                    offset: site.offset,
                    reason,
                },
            );
        }
        if let Some(height) = height {
            frame.height = frame.height.max(height + 1);
        } else {
            budget.charge(STATE_BYTES + FRAME_BYTES, source.side, site.offset)?;
            let data = cache.load(source, target, budget)?;
            states.insert(target, State::Active);
            stack.push(Frame { name: target, data, next: 0, height: 0 });
        }
    }
    budget.release(states.len() as u64 * STATE_BYTES);
    Ok(uncompared)
}
