use super::*;
use laylark_record::display::{DisplayBlock, Payload, Primitive};
mod fill;

pub(super) fn position(view: Viewport, page: Page, p: [i32; 2]) -> Result<Point> {
    project(view, page.transform.apply(page.offset, p.map(i64::from))?)
}

pub(super) fn rectangle(a: Point, b: Point, whole: bool) -> Shape<'static> {
    let lo = [a[0].min(b[0]), a[1].min(b[1])];
    let hi = [a[0].max(b[0]), a[1].max(b[1])];
    if whole { Shape::Rect(lo, hi) } else { Shape::FillRect(lo, hi) }
}

pub(super) fn page_scope(p: Page, batch: &Batch<'_>, layer: Layer, group: u32) -> Result<()> {
    let scope = batch.begin.scope;
    if scope.target != (Target::Page { node: p.node, page: p.page, kinds: VECTOR_KINDS })
        || scope.layer != layer
        || scope.group != group
    {
        return Err(BAD);
    }
    Ok(())
}

fn rows<'s>(
    p: Page,
    entry: &laylark_record::PageEntry,
    batch: &'s Batch<'_>,
    work: &mut u64,
    mut visit: impl FnMut(DisplayBlock<'s>, Primitive, &[u8], &[u8], &mut u64) -> Result<()>,
) -> Result<()> {
    charge(work, size(batch.frames().len())?)?;
    for frame in batch.frames() {
        let n = size(frame.bytes().len())?;
        charge(work, n)?;
        let block = DisplayBlock::decode(frame.bytes(), n)?;
        let Payload::Vectors { node, page, count, kind, data } = block.payload else {
            return Err(BAD);
        };
        if node != p.node
            || page != p.page
            || block.layer != batch.begin.scope.layer
            || block.group != batch.begin.scope.group
            || block.revision != batch.begin.key.stamp.revision
            || block.view != batch.begin.key.stamp.view
        {
            return Err(Error::Stale);
        }
        let (ids, xy) = data.split_at_checked(index(u64::from(count) * 8)?).ok_or(BAD)?;
        for bytes in ids.chunks_exact(8) {
            let id = u64::from_le_bytes(bytes.try_into().map_err(|_| BAD)?);
            if id.checked_sub(entry.first_element).is_none_or(|i| i >= entry.element_count) {
                return Err(BAD);
            }
        }
        visit(block, kind, ids, xy, work)?;
    }
    Ok(())
}

pub(super) fn forward(
    tx: &mut Transaction<'_>,
    p: Page,
    store: &dyn Store,
    batch: &Batch<'_>,
    work: &mut u64,
) -> Result<()> {
    if tx.key().stamp != batch.begin.key.stamp || tx.grid() != batch.grid {
        return Err(Error::Stale);
    }
    page_scope(p, batch, tx.scope().layer, tx.scope().group)?;
    let (_, entry) = p.resolve(store)?;
    rows(p, entry, batch, work, |b, kind, _, _, work| {
        if matches!(tx.scope().target,Target::Page{kinds,..} if kinds & (1<<kind as u8)==0) {
            return Ok(());
        }
        charge(work, tx.count())?;
        tx.stage(tx.count(), b)
    })
}

pub(super) fn paint(
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    store: &dyn Store,
    batch: &Batch<'_>,
    contours: Option<&laylark_view::vector::Contours<'_>>,
) -> Result<()> {
    page_scope(p, batch, r.spec().layer, r.spec().group)?;
    let (_, entry) = p.resolve(store)?;
    let n = entry.element_count;
    charge(&mut r.tile.work, n)?;
    let _lease = r.tile.budget.reserve(Class::Scratch, n)?;
    let mut counts = buffer(index(n)?)?;
    counts.resize(index(n)?, 0u8);
    let slot = |id: &[u8]| {
        index(u64::from_le_bytes(id.try_into().map_err(|_| BAD)?) - entry.first_element)
    };
    let mut sides = 0usize;
    rows(p, entry, batch, &mut r.tile.work, |_, kind, ids, _, _| {
        if kind == Primitive::Triangle {
            sides = sides.checked_add(ids.len() / 8 * 3).ok_or(Error::Reduce)?;
        }
        if kind != Primitive::Text {
            for id in ids.chunks_exact(8) {
                let c = counts.get_mut(slot(id)?).ok_or(BAD)?;
                *c = c.saturating_add(1);
            }
        }
        Ok(())
    })?;
    let interior = r.spec().has(Plane::Interior);
    let capacity = if interior { contours.map_or(sides, |c| c.sides().len()) } else { 0 };
    // Reserve for one local side, projected edge and scanline cut per input.
    let count = size(capacity)?;
    charge(&mut r.tile.work, count)?;
    let _scratch =
        r.tile.budget.reserve(Class::Scratch, count.checked_mul(96).ok_or(Error::Reduce)?)?;
    let mut boundary = buffer(capacity)?;
    if interior && let Some(rings) = contours {
        for (ordinal, a, b) in rings.sides() {
            boundary.push(fill::Side::new(ordinal, a, b));
        }
    }
    let mut work = r.tile.work;
    let result = rows(p, entry, batch, &mut work, |_, kind, ids, xy, work| {
        let stride = match kind {
            Primitive::Rect | Primitive::Edge => 16,
            Primitive::Triangle => 24,
            Primitive::Text => 8,
        };
        for (id, row) in ids.chunks_exact(8).zip(xy.chunks_exact(stride)) {
            let local = |k: usize| {
                let coord = |i: usize| {
                    Ok::<_, Error>(i32::from_le_bytes(
                        row.get(i..i + 4).ok_or(BAD)?.try_into().map_err(|_| BAD)?,
                    ))
                };
                Ok::<_, Error>([coord(k)?, coord(k + 4)?])
            };
            let point = |k| position(view, p, local(k)?);
            let a = point(0)?;
            let shape = match kind {
                Primitive::Rect => rectangle(a, point(8)?, counts.get(slot(id)?) == Some(&1)),
                Primitive::Triangle => {
                    // A vectors-only consumer has no sealed page. Recover its
                    // perimeter from the complete mesh, never the visible edges.
                    if interior && contours.is_none() {
                        let ordinal = u64::from_le_bytes(id.try_into().map_err(|_| BAD)?);
                        let (a, b, c) = (local(0)?, local(8)?, local(16)?);
                        for (u, v) in [(a, b), (b, c), (c, a)] {
                            boundary.push(fill::Side::new(ordinal, u, v));
                        }
                    }
                    continue;
                }
                // A reflection reverses winding. Restore material on the left.
                Primitive::Edge if p.transform.reflected() => Shape::Edge(point(8)?, a),
                Primitive::Edge => Shape::Edge(a, point(8)?),
                Primitive::Text => Shape::Text(a),
            };
            r.tile.work = *work;
            let result = r.paint(shape);
            *work = r.tile.work;
            result?;
        }
        Ok(())
    });
    r.tile.work = work;
    result?;
    fill::paint(&mut r.tile, view, p, &mut boundary)
}

pub(super) fn primitive(
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    kind: Primitive,
    points: [[i32; 2]; 3],
    whole: bool,
) -> Result<()> {
    let a = position(view, p, points[0])?;
    let b = position(view, p, points[1])?;
    r.paint(match kind {
        Primitive::Rect => rectangle(a, b, whole),
        Primitive::Edge if p.transform.reflected() => Shape::Edge(b, a),
        Primitive::Edge => Shape::Edge(a, b),
        Primitive::Text => Shape::Text(a),
        Primitive::Triangle => return Ok(()),
    })
}

pub(super) fn fill_contours(
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    rings: &laylark_view::vector::Contours<'_>,
) -> Result<()> {
    if !r.spec().has(Plane::Interior) {
        return Ok(());
    }
    fill_sides(r, view, p, rings.sides(), rings.sides().len())
}

pub(super) fn fill_sides(
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    edges: impl Iterator<Item = (u64, [i32; 2], [i32; 2])>,
    n: usize,
) -> Result<()> {
    charge(&mut r.tile.work, size(n)?)?;
    let _lease =
        r.tile.budget.reserve(Class::Scratch, size(n)?.checked_mul(96).ok_or(Error::Reduce)?)?;
    let mut sides = buffer(n)?;
    sides.extend(edges.map(|(ord, a, b)| fill::Side::new(ord, a, b)));
    fill::paint(&mut r.tile, view, p, &mut sides)
}
