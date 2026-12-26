//! Shared placement reader for resident rows and independently fetched companion pages.
use super::*;
use crate::{RecordError, Result, wire::Reader};

pub(super) fn extent(input: &mut Reader<'_>) -> Result<Extent> {
    match input.byte()? {
        0 => Ok(Extent::Empty),
        1 => {
            let min = [i64::from_le_bytes(input.array()?), i64::from_le_bytes(input.array()?)];
            let max = [i64::from_le_bytes(input.array()?), i64::from_le_bytes(input.array()?)];
            if min[0] > max[0] || min[1] > max[1] {
                return Err(RecordError::Format("inverted extent"));
            }
            Ok(Extent::Known(Bounds { min, max }))
        }
        2 => Ok(Extent::Unknown),
        _ => Err(RecordError::Format("invalid extent tag")),
    }
}

fn point(input: &mut Reader<'_>) -> Result<Point> {
    Ok([i32::from_le_bytes(input.array()?), i32::from_le_bytes(input.array()?)])
}

fn transform(input: &mut Reader<'_>, elements: PlacementElements) -> Result<PlacementTransform> {
    let flags = input.byte()?;
    if flags == 8 && matches!(elements, PlacementElements::Flatten { .. }) {
        return Ok(PlacementTransform::Exact(crate::wire::copy_bytes(input.bytes()?)?));
    }
    if flags > 7 {
        return Err(RecordError::Format("invalid placement transform"));
    }
    let origin = point(input)?;
    let transform = Transform {
        flags: input.u16()?,
        mag: (flags & 1 != 0).then(|| input.array()).transpose()?,
        angle: (flags & 2 != 0).then(|| input.array()).transpose()?,
    };
    let array = if flags & 4 != 0 {
        let columns = input.u16()?;
        let rows = input.u16()?;
        if columns == 0 || rows == 0 {
            return Err(RecordError::Format("empty array"));
        }
        Some(ArrayReference { points: [origin, point(input)?, point(input)?], columns, rows })
    } else {
        None
    };
    Ok(PlacementTransform::Gds { origin, transform, array })
}

pub(super) fn read(
    input: &mut Reader<'_>,
    nodes: usize,
    calls: &[CallRun],
    allow_copies: bool,
) -> Result<Placement> {
    let child = input.id()?;
    if child == ENTRY || index(u64::from(child))? >= nodes {
        return Err(RecordError::Format("unknown placement child"));
    }
    let elements = match input.byte()? {
        0 => {
            let element = input.var()?;
            element.checked_add(1).ok_or(RecordError::Limit)?;
            PlacementElements::Reference { element, page: input.id()? }
        }
        1 => {
            let first = input.var()?;
            let count = input.var()?;
            if count == 0 || first.checked_add(count).is_none() {
                return Err(RecordError::Format("invalid flatten range"));
            }
            PlacementElements::Flatten { first, count }
        }
        _ => return Err(RecordError::Format("invalid placement kind")),
    };
    let transform = transform(input, elements)?;
    let origin = match input.byte()? {
        0 => {
            let ordinal = input.var()?;
            if find_call(calls, ordinal).is_none_or(|run| run.child != child) {
                return Err(RecordError::Format("placement call mismatch"));
            }
            PlacementOrigin::Call(ordinal)
        }
        1 => PlacementOrigin::Argument,
        2 => PlacementOrigin::External,
        3 if allow_copies && matches!(elements, PlacementElements::Reference { .. }) => {
            PlacementOrigin::FlattenCopy(input.var()?)
        }
        _ => return Err(RecordError::Format("invalid placement origin")),
    };
    let position = input.optional_id()?;
    let place_seq = input.flag()?.then(|| input.var()).transpose()?;
    if matches!(origin, PlacementOrigin::FlattenCopy(_)) && place_seq.is_none() {
        return Err(RecordError::Format("copy without placement sequence"));
    }
    Ok(Placement {
        child,
        elements,
        transform,
        origin,
        position,
        place_seq,
        extent: extent(input)?,
    })
}

impl Graph {
    /// Verify a companion against its resident page summary and physical ordinal range.
    pub fn decode_placement_page(
        &self,
        node: NodeId,
        page: u32,
        segment: &crate::Segment,
        bytes: &[u8],
    ) -> Result<Vec<Placement>> {
        let owner = self.node(node).ok_or(RecordError::Format("unknown placement owner"))?;
        if owner.segment != Some(segment.hash()) {
            return Err(RecordError::Format("wrong companion segment"));
        }
        let expected = self
            .reference_pages(node)
            .and_then(|pages| pages.iter().find(|p| p.page == page))
            .ok_or(RecordError::Format("unknown reference page"))?;
        let directory = segment
            .directory()
            .get(index(u64::from(page))?)
            .ok_or(RecordError::Format("missing physical page"))?;
        let mut input = Reader::new(bytes);
        let count = input.count(19)?;
        if crate::wire::size(count)? != expected.count || expected.count > directory.element_count {
            return Err(RecordError::Format("wrong companion row count"));
        }
        let calls = self.calls(node).ok_or(RecordError::Format("unknown owner"))?;
        let mut rows = Vec::new();
        rows.try_reserve_exact(count).map_err(|_| RecordError::Capacity)?;
        let mut previous = None;
        let mut bounds = Extent::Empty;
        for _ in 0..count {
            let row = read(
                &mut input,
                self.node_count(),
                calls,
                node != ENTRY && owner.semantics.is_some(),
            )?;
            let PlacementElements::Reference { element, page: actual } = row.elements else {
                return Err(RecordError::Format("flatten row in companion"));
            };
            if actual != page
                || segment.page_for_element(element) != slot(page)
                || previous.is_some_and(|last| last >= element)
            {
                return Err(RecordError::Format("invalid companion ordinal"));
            }
            previous = Some(element);
            bounds = bounds.union(row.extent);
            rows.push(row);
        }
        input.finish()?;
        if let Some(assertions) = expected.assertions
            && summary::reference_assertions(&rows, &self.summaries)? != assertions
        {
            return Err(RecordError::Format("wrong companion assertion count"));
        }
        if bounds != expected.extent {
            return Err(RecordError::Format("wrong companion bounds"));
        }
        Ok(rows)
    }
}
