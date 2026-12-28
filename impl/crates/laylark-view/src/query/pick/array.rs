//! AREF vectors are expressed in the parent frame and span count pitches.
//! Bisect the index rectangle against an exact origin window, including
//! skew, negative and coincident pitches. Only surviving instances are visited.
use super::*;
use laylark_gds::{ReadPolicy, real8::Real8};
use laylark_record::Transform;

fn real(bits: Option<[u8; 8]>, fallback: Num) -> Result<Num> {
    match bits {
        None => Ok(fallback),
        Some(bits) => Real8::from_bytes_with_policy(bits, ReadPolicy::TapeoutCompat)
            .and_then(|v| v.to_num())
            .map_err(|_| Error::Protocol("invalid REAL8")),
    }
}

struct Linear {
    swap: bool,
    sign: [bool; 2],
    scale: Num,
}
impl Linear {
    fn new(t: Transform) -> Result<Self> {
        let scale = real(t.mag, Num::ONE)?;
        let angle = real(t.angle, Num::ZERO)?
            .to_i64()
            .ok_or(Error::Unavailable("fractional rotation"))?
            .rem_euclid(360);
        if !scale.is_positive() || t.flags & 0x7fff != 0 || angle % 90 != 0 {
            return Err(Error::Unavailable("non-orthogonal or absolute transform"));
        }
        let swap = angle % 180 != 0;
        let mut sign = [matches!(angle, 90 | 180), matches!(angle, 180 | 270)];
        sign[usize::from(!swap)] ^= t.flags & 0x8000 != 0;
        Ok(Self { swap, sign, scale })
    }
    fn forward(&self, b: Bounds) -> Window {
        let mut result = Window::from(b);
        if self.swap {
            result.lo.swap(0, 1);
            result.hi.swap(0, 1);
        }
        for i in 0..2 {
            if self.sign[i] {
                (result.lo[i], result.hi[i]) = (-&result.hi[i], -&result.lo[i]);
            }
            result.lo[i] = &result.lo[i] * &self.scale;
            result.hi[i] = &result.hi[i] * &self.scale;
        }
        result
    }
    fn inverse(&self, w: &Window, offset: &P) -> Result<Window> {
        let mut result = w.clone();
        for (i, x) in offset.iter().enumerate() {
            let lo = div(&(&w.lo[i] - x), &self.scale)?;
            let hi = div(&(&w.hi[i] - x), &self.scale)?;
            (result.lo[i], result.hi[i]) = if self.sign[i] { (-&hi, -&lo) } else { (lo, hi) };
            if result.lo[i].bit_size().max(result.hi[i].bit_size()) > 512 {
                return Err(Error::Reduce);
            }
        }
        if self.swap {
            result.lo.swap(0, 1);
            result.hi.swap(0, 1);
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Default)]
struct Block {
    lo: [u16; 2],
    hi: [u16; 2],
}
pub(super) struct Instances<'a> {
    pub extent: Extent,
    pub edge: &'a Placement,
    linear: Linear,
    origin: P,
    pitch: [P; 2],
    allowed: Option<Window>,
    pending: [Block; 34],
    len: usize,
}

impl<'a> Instances<'a> {
    pub(super) fn new(edge: &'a Placement, extent: Extent, window: &Window) -> Result<Self> {
        let mut rows = Self::placement(edge, extent)?;
        if let Extent::Known(b) = extent {
            let child = rows.linear.forward(b);
            rows.allowed = Some(Window {
                lo: std::array::from_fn(|i| &window.lo[i] - &child.hi[i]),
                hi: std::array::from_fn(|i| &window.hi[i] - &child.lo[i]),
            });
        }
        Ok(rows)
    }

    // Enclose all AREF members using the four extreme lattice offsets.
    pub(super) fn envelope(&self, bounds: Bounds) -> Result<Bounds> {
        let offsets = self.hull(self.pending[0], &self.origin);
        let mut b = self.linear.forward(bounds);
        for i in 0..2 {
            b.lo[i] = &b.lo[i] + &offsets.lo[i];
            b.hi[i] = &b.hi[i] + &offsets.hi[i];
        }
        b.outward().ok_or(Error::Unavailable("instance bounds overflow"))
    }

    pub(super) fn placement(edge: &'a Placement, extent: Extent) -> Result<Self> {
        let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
            return Err(Error::Protocol("invalid reference"));
        };
        let linear = Linear::new(transform)?;
        let mut pitch = [[Num::ZERO, Num::ZERO], [Num::ZERO, Num::ZERO]];
        let mut hi = [0; 2];
        if let Some(a) = array {
            for (i, n) in [a.columns, a.rows].into_iter().enumerate() {
                hi[i] = n.checked_sub(1).ok_or(Error::Protocol("empty array"))?;
                for (j, &base) in origin.iter().enumerate() {
                    pitch[i][j] =
                        Num::ratio(i64::from(a.points[i + 1][j]) - i64::from(base), i64::from(n))
                            .map_err(|_| Error::Protocol("pitch"))?;
                }
            }
        }
        let mut pending = [Block::default(); 34];
        pending[0].hi = hi;
        Ok(Self {
            edge,
            extent,
            linear,
            origin: point(origin),
            pitch,
            allowed: None,
            pending,
            len: 1,
        })
    }

    fn offset(&self, [c, r]: [u16; 2]) -> P {
        std::array::from_fn(|i| {
            &(&self.origin[i] + &(&self.pitch[0][i] * &Num::from(i64::from(c))))
                + &(&self.pitch[1][i] * &Num::from(i64::from(r)))
        })
    }
    fn hull(&self, block: Block, offset: &P) -> Window {
        let mut hull = Window { lo: offset.clone(), hi: offset.clone() };
        for other in [block.hi, [block.lo[0], block.hi[1]], [block.hi[0], block.lo[1]]] {
            hull.include(&self.offset(other));
        }
        hull
    }
    pub(super) fn next(
        &mut self,
        window: &Window,
        scale: &Num,
        work: &mut u64,
    ) -> Result<Option<(Step, Window, Num)>> {
        while self.len > 0 {
            consume(work, 1)?;
            self.len -= 1;
            let block = self.pending[self.len];
            let offset = self.offset(block.lo);
            if let Some(allowed) = &self.allowed
                && !allowed.overlaps(&self.hull(block, &offset))
            {
                continue;
            }
            if block.lo != block.hi {
                let axis = usize::from(block.hi[1] - block.lo[1] > block.hi[0] - block.lo[0]);
                let mid = block.lo[axis] + (block.hi[axis] - block.lo[axis]) / 2;
                let (mut low, mut high) = (block, block);
                low.hi[axis] = mid;
                high.lo[axis] = mid + 1;
                self.pending[self.len] = high;
                self.pending[self.len + 1] = low;
                self.len += 2;
                continue;
            }
            let PlacementElements::Reference { element, .. } = self.edge.elements else {
                return Err(Error::Protocol("not a reference"));
            };
            let array =
                matches!(self.edge.transform, PlacementTransform::Gds { array: Some(_), .. })
                    .then_some(block.lo);
            let flatten_copy = match self.edge.origin {
                PlacementOrigin::FlattenCopy(i) => Some(i),
                _ => None,
            };
            let step = Step {
                owner: 0,
                element,
                child: self.edge.child,
                array,
                flatten_copy,
                place_seq: self.edge.place_seq,
            };
            let scale = scale * &self.linear.scale;
            if scale.bit_size() > 512 {
                return Err(Error::Reduce);
            }
            return Ok(Some((step, self.linear.inverse(window, &offset)?, scale)));
        }
        Ok(None)
    }
}
