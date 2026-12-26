use super::*;
use laylark_view::session::Viewport;

/// ceil(n/d - 1/2). Euclidean division gives the lower integer even for negative ties.
pub fn snap(n: i128, d: i128) -> Result<i64> {
    if d <= 0 {
        return Err(Error::Protocol("nonpositive denominator"));
    }
    let q = n.div_euclid(d);
    let delta = i128::from(n.rem_euclid(d) > d / 2);
    i64::try_from(q.checked_add(delta).ok_or(Error::Reduce)?).map_err(|_| Error::Reduce)
}

/// Exact I-07 root dbu to global device grid. Keep the half-device-pixel
/// center of an odd viewport until the final snap. No per-tile resnapping.
pub fn project(view: Viewport, dbu: Point) -> Result<Point> {
    let g = view.grid;
    let scale = g.dbu_per_pixel;
    if scale.num <= 0 || scale.den == 0 {
        return Err(Error::Protocol("invalid scale"));
    }
    let mut out = [0; 2];
    for i in 0..2 {
        let c = g.center[i];
        let lo = view.device_box.min[i];
        let hi = view.device_box.max[i];
        if lo >= hi || c.den == 0 {
            return Err(Error::Protocol("invalid view"));
        }
        let center = i128::from(lo) + i128::from(hi) + 2 * i128::from(g.offset[i]);
        // Anchored RGBA strips have an integer DBU center and zero device
        // midpoint. Avoid widened division for the common representable case.
        if c.den == 1
            && center == 0
            && let Some(n) =
                dbu[i].checked_sub(c.num).and_then(|v| v.checked_mul(i64::from(scale.den)))
        {
            out[i] = n.div_euclid(scale.num) + i64::from(n.rem_euclid(scale.num) > scale.num / 2);
            continue;
        }
        let d = i128::from(c.den) * i128::from(scale.num);
        let delta = i128::from(dbu[i]) * i128::from(c.den) - i128::from(c.num);
        let twice = delta.checked_mul(2 * i128::from(scale.den)).ok_or(Error::Reduce)?;
        let n = center.checked_mul(d).and_then(|v| v.checked_add(twice)).ok_or(Error::Reduce)?;
        out[i] = snap(n, 2 * d)?;
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub revision: u64,
    pub view: u64,
    pub layer: Layer,
    pub group: u32,
    pub origin: [i32; 2],
    pub width: u16,
    pub height: u16,
    pub step: u32,
    pub planes: u16,
    /// Device pixels per style pixel and the view-wide cross width in device pixels.
    pub k: u32,
    pub cross_width: u32,
}

impl Spec {
    pub fn with_grid(self, grid: laylark_view::session::Grid) -> Result<Self> {
        let spec = Self { k: grid.style_pixel()?, cross_width: grid.cross_width, ..self };
        spec.validate()?;
        Ok(spec)
    }
    pub(super) fn validate(self) -> Result<()> {
        if self.planes == 0
            || self.planes & !ALL_PLANES != 0
            || self.k == 0
            || self.cross_width == 0
            || self.width == 0
            || self.height == 0
            || self.step == 0
        {
            return Err(Error::Protocol("invalid LLDB coverage specification"));
        }
        Ok(())
    }
    pub(super) fn coarser(self, f: u16) -> Option<Self> {
        if !self.width.is_multiple_of(f) || !self.height.is_multiple_of(f) {
            return None;
        }
        Some(Self {
            width: self.width / f,
            height: self.height / f,
            step: self.step.checked_mul(u32::from(f))?,
            ..self
        })
    }
    pub(super) fn samples(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
    pub fn has(self, p: Plane) -> bool {
        self.planes & (1 << p as u8) != 0
    }
    pub(super) fn lo(self, i: usize) -> i128 {
        i128::from(self.origin[i])
    }
    pub(super) fn hi(self, i: usize) -> i128 {
        // u16 sample count times u32 step, translated by i32.
        self.lo(i) + i128::from([self.width, self.height][i]) * i128::from(self.step)
    }
}
