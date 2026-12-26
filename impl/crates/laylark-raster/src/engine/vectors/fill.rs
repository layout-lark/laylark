//! W16 triangulates before projection. Snapping can fold an ear across
//! the boundary, so a union of separately snapped triangles is not a fill.
use super::*;
use crate::polygon::{Edge, sort_cost};

type Local = [i32; 2];

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Side {
    ordinal: u64,
    a: Local,
    b: Local,
}

impl Side {
    pub(super) fn new(ordinal: u64, a: Local, b: Local) -> Self {
        Self { ordinal, a: a.min(b), b: a.max(b) }
    }
}

pub(super) fn paint(
    tile: &mut Tile<'_>,
    view: Viewport,
    page: Page,
    sides: &mut [Side],
) -> Result<()> {
    charge(&mut tile.work, sort_cost(size(sides.len())?)?)?;
    sides.sort_unstable();
    for group in sides.chunk_by(|a, b| a.ordinal == b.ordinal) {
        // Paired keyhole bridges and mesh diagonals cancel in exact dbu.
        // Never infer an exterior from a (possibly closed) visible hole.
        let mut projected = buffer(group.len())?;
        for same in group.chunk_by(|a, b| a == b) {
            if same.len() % 2 == 1 {
                let s = same[0];
                projected.push(Edge(position(view, page, s.a)?, position(view, page, s.b)?));
            }
        }
        tile.fill_edges(&projected)?;
    }
    Ok(())
}
