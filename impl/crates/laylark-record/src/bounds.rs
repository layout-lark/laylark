use crate::{Layer, PathEnds, Point};

/// Inclusive, conservative dbu bounds in the page's local coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub min: [i64; 2],
    pub max: [i64; 2],
}

impl Bounds {
    pub(crate) fn from_points(mut points: impl Iterator<Item = Point>) -> Option<Self> {
        let first = points.next()?.map(i64::from);
        let mut bounds = Self { min: first, max: first };
        for point in points {
            for (axis, value) in point.into_iter().map(i64::from).enumerate() {
                bounds.min[axis] = bounds.min[axis].min(value);
                bounds.max[axis] = bounds.max[axis].max(value);
            }
        }
        Some(bounds)
    }

    pub fn expanded_path(self, width: i32, ends: PathEnds) -> Self {
        let width = i64::from(width).abs();
        let extra = match ends {
            PathEnds::Extended { start, end } => i64::from(start).abs().max(i64::from(end).abs()),
            _ => 0,
        };
        let pad = width.max((width + 1) / 2 + extra);
        Self { min: self.min.map(|x| x - pad), max: self.max.map(|x| x + pad) }
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }
}

/// Local bounds and the absolute-width hint needed when culling under a shrinking reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerBounds {
    pub layer: Layer,
    pub bounds: Bounds,
    pub has_absolute_width: bool,
}
