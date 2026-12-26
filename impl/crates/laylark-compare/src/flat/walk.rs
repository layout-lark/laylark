mod graph;

use std::{collections::BTreeMap, rc::Rc};

use laylark_gds::{reader::Input, record::RecordKind as Kind};
use laylark_geom::GeomContext;

use crate::{
    CompareError, FieldValue, Side,
    model::{Field, Structure},
    reader::{self, Budget, Index},
};

use super::{
    FlatLimits,
    collect::{Collected, Site},
    pose::{Array, Pose, Scale},
};

const FRAME_BYTES: u64 = 256;

pub(super) fn root<'a>(
    index: &'a Index,
    requested: Option<&[u8]>,
    side: Side,
) -> Result<&'a [u8], CompareError> {
    if let Some(name) = requested {
        return index.structures.get_key_value(name).map(|(name, _)| name.as_ref()).ok_or_else(
            || CompareError::FlatRoot {
                side,
                message: format!("requested structure {name:?} is absent"),
            },
        );
    }
    let mut roots =
        index.structures.keys().filter(|name| !index.referenced.contains(name.as_ref()));
    match (roots.next(), roots.next()) {
        (Some(name), None) => Ok(name),
        (None, _) => Err(CompareError::FlatRoot { side, message: "no top structure".into() }),
        _ => Err(CompareError::FlatRoot {
            side,
            message: "multiple top structures, supply explicit roots".into(),
        }),
    }
}

pub(super) struct Source<'a> {
    pub(super) input: Input<'a>,
    pub(super) index: &'a Index,
    pub(super) scale: &'a Scale,
    pub(super) limits: FlatLimits,
    pub(super) side: Side,
}

impl<'a> Source<'a> {
    fn target(&self, field: &Field) -> Result<&'a [u8], CompareError> {
        let FieldValue::Bytes(target) = &field.value else { unreachable!("decoded SNAME") };
        self.index
            .structures
            .get_key_value(target.as_ref())
            .map(|(name, _)| name.as_ref())
            .ok_or_else(|| self.reference_error(field, target, "target is absent"))
    }

    fn reference_error(&self, field: &Field, target: &[u8], reason: &'static str) -> CompareError {
        CompareError::FlatReference {
            side: self.side,
            offset: field.offset,
            target: target.into(),
            reason,
        }
    }
}

struct Frame<'a> {
    name: &'a [u8],
    data: Rc<Structure>,
    pose: Pose,
    next: usize,
    pending: Option<Pending<'a>>,
}

struct Pending<'a> {
    target: &'a [u8],
    offset: u64,
    array: Array,
}

#[derive(Default)]
struct Cache<'a> {
    structures: BTreeMap<&'a [u8], Rc<Structure>>,
    bytes: u64,
}

impl<'a> Cache<'a> {
    fn load(
        &mut self,
        source: &Source<'a>,
        name: &'a [u8],
        budget: &mut Budget,
    ) -> Result<Rc<Structure>, CompareError> {
        if let Some(data) = self.structures.get(name) {
            return Ok(Rc::clone(data));
        }
        let start = budget.used();
        let range = source.index.structures[name].range;
        budget.charge(64, source.side, range.start)?;
        let data = Rc::new(reader::flat_structure(
            source.input,
            range,
            source.limits.record.read,
            source.side,
            budget,
        )?);
        self.structures.insert(name, Rc::clone(&data));
        self.bytes += budget.used() - start;
        Ok(data)
    }
}

pub(super) fn flatten<'a>(
    source: Source<'a>,
    root: &'a [u8],
    budget: &mut Budget,
    ctx: &mut GeomContext,
) -> Result<Collected, CompareError> {
    let mut cache = Cache::default();
    let mut result = Collected {
        uncompared: graph::validate(&source, root, &mut cache, budget, ctx)?,
        ..Collected::default()
    };
    budget.charge(FRAME_BYTES, source.side, source.index.structures[root].range.start)?;
    let mut stack = vec![Frame {
        name: root,
        data: cache.load(&source, root, budget)?,
        pose: Pose::default(),
        next: 0,
        pending: None,
    }];
    let mut instances = source.limits.max_instances;

    while let Some(frame) = stack.last_mut() {
        if let Some(pending) = &mut frame.pending {
            let site = Site { side: source.side, name: frame.name, offset: pending.offset };
            if let Some(pose) = pending
                .array
                .next_pose(&frame.pose, source.scale, ctx)
                .map_err(|error| site.geometry(error))?
            {
                budget.charge(FRAME_BYTES, source.side, pending.offset)?;
                let name = pending.target;
                let data = cache.load(&source, name, budget)?;
                stack.push(Frame { name, data, pose, next: 0, pending: None });
            } else {
                frame.pending = None;
            }
            continue;
        }
        let Some(element) = frame.data.elements.get(frame.next) else {
            stack.pop();
            budget.release(FRAME_BYTES);
            continue;
        };
        frame.next += 1;
        let site = Site { side: source.side, name: frame.name, offset: element.position.offset };
        if let Some(field) = element.field(Kind::ReferenceName) {
            ctx.work(1).map_err(|error| site.geometry(error))?;
            if let Ok(array) = Array::from_reference(element) {
                instances =
                    instances.checked_sub(array.count()).ok_or(CompareError::ExpansionLimit {
                        side: source.side,
                        offset: site.offset,
                        resource: "instances",
                        limit: source.limits.max_instances,
                    })?;
                frame.pending =
                    Some(Pending { target: source.target(field)?, offset: site.offset, array });
            }
        } else {
            result.visit(element, &frame.pose, source.scale, &site, budget, ctx)?;
        }
    }
    budget.release(cache.bytes);
    Ok(result)
}
