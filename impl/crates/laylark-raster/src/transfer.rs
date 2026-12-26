//! Bounded reuse of an isolated small instance and conservative zoom previews.
use super::*;
use laylark_record::Bounds;

pub(crate) const PLANES: [Plane; 9] = [
    Plane::Interior,
    Plane::Top,
    Plane::Bottom,
    Plane::Left,
    Plane::Right,
    Plane::TextOrigin,
    Plane::CrossHorizontal,
    Plane::CrossVertical,
    Plane::Vertex,
];

/// Device mapping (source * numerator + offset) / denominator, per axis.
#[derive(Clone, Copy, Debug)]
pub struct Zoom {
    pub numerator: u32,
    pub denominator: u32,
    pub offset: [i64; 2],
}

impl Zoom {
    // Source limits fit in 49 signed magnitude bits. Products with u32
    // scale plus the translation fit in i128, even outside the destination.
    fn scaled(self, i: usize, x: i128) -> i128 {
        x * i128::from(self.numerator) + i128::from(self.offset[i])
    }
}

impl Raster<'_> {
    /// The source contains just this instance at the same subpixel phase.
    /// Supply its conservative half-open footprint, including strokes and markers.
    /// A clipped source must be regenerated before it can serve as a stamp.
    pub fn stamp(&mut self, source: &Tile<'_>, footprint: Bounds, offset: Point) -> Result<()> {
        self.apply(|dst| {
            let s = source.spec;
            if s.view != dst.spec.view
                || source.quality != Quality::Exact
                || (0..2).any(|i| {
                    footprint.min[i] >= footprint.max[i]
                        || i128::from(footprint.min[i]) < s.lo(i)
                        || i128::from(footprint.max[i]) > s.hi(i)
                })
            {
                return Err(Error::Protocol("incomplete stamp or changed view"));
            }
            dst.copy_cells(source, Zoom { numerator: 1, denominator: 1, offset })
        })
    }

    /// Map every occupied source cell outwards. Require the source grid to
    /// cover the whole destination. A preview always needs a later repaint.
    pub fn preview(&mut self, source: &Tile<'_>, map: Zoom) -> Result<()> {
        self.apply(|dst| {
            let d = i128::from(map.denominator);
            if d == 0
                || map.numerator == 0
                || (0..2).any(|i| {
                    map.scaled(i, source.spec.lo(i)) > dst.spec.lo(i) * d
                        || map.scaled(i, source.spec.hi(i)) < dst.spec.hi(i) * d
                })
            {
                return Err(Error::Protocol("incomplete zoom source"));
            }
            dst.quality = Quality::Preview;
            dst.copy_cells(source, map)
        })
    }
}

impl Tile<'_> {
    fn copy_cells(&mut self, source: &Tile<'_>, map: Zoom) -> Result<()> {
        let (s, t) = (source.spec, self.spec);
        if s.revision != t.revision
            || s.layer != t.layer
            || s.group != t.group
            || s.k != t.k
            || s.cross_width != t.cross_width
            || t.planes & !s.planes != 0
        {
            return Err(Error::Protocol("incompatible stamp planes"));
        }
        charge(&mut self.work, s.samples() * u64::from(t.planes.count_ones()))?;
        let d = i128::from(map.denominator);
        let step = i128::from(s.step);
        for plane in PLANES {
            if !t.has(plane) {
                continue;
            }
            for row in 0..s.height {
                for col in 0..s.width {
                    if !source.sample(plane, col, row)? {
                        continue;
                    }
                    let at = [
                        s.lo(0) + i128::from(col) * step,
                        s.lo(1) + i128::from(s.height - 1 - row) * step,
                    ];
                    let lo = std::array::from_fn(|i| map.scaled(i, at[i]).div_euclid(d));
                    let hi = std::array::from_fn(|i| -(-map.scaled(i, at[i] + step)).div_euclid(d));
                    self.cover(plane, lo, hi)?;
                }
            }
        }
        Ok(())
    }
}
