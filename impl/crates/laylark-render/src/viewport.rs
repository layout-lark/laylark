use super::*;
pub(super) struct View {
    pub w: u32,
    pub h: u32,
    pub plot: u32,
    pub viewport: Viewport,
    pub scale: f64,
    pub unit: f64,
    pub bounds: [i64; 4],
    pub bg: Option<Color>,
    pub k: u32,
}
impl View {
    pub(super) fn new(o: &RenderOptions, unit: f64, b: Bounds, legend: u32) -> Result<Self> {
        o.validate()?;
        let mut a = match o.bbox {
            Some(Region::Dbu(a)) => a,
            Some(Region::Um(a)) => {
                if !a.iter().all(|n| n.is_finite()) {
                    return Err(bad("nonfinite bbox"));
                }
                a.map(|n| (n / unit).round() as i64)
            }
            None => {
                let mut a = [b.min[0], b.min[1], b.max[0], b.max[1]];
                for i in 0..2 {
                    if a[i] == a[i + 2] {
                        a[i + 2] = a[i].saturating_add(1)
                    }
                    let pad = match o.pad {
                        Padding::Um(n) => n / unit,
                        Padding::Fraction(n) => a[i].abs_diff(a[i + 2]) as f64 * n,
                    };
                    if !pad.is_finite() || pad < 0. {
                        return Err(bad("invalid padding"));
                    }
                    a[i] = a[i].saturating_sub(pad.round() as i64);
                    a[i + 2] = a[i + 2].saturating_add(pad.round() as i64);
                }
                a
            }
        };
        if a[0] >= a[2] || a[1] >= a[3] || a.iter().any(|n| n.unsigned_abs() > (1 << 52)) {
            return Err(bad("bbox must be increasing and within the supported DBU range"));
        }
        let [dx, dy] = [a[2] - a[0], a[3] - a[1]];
        let x = dx as f64;
        let y = dy as f64;
        let mut w = o.width;
        let h = o.height;
        if w.is_none() && h.is_none() && o.scale.is_none() {
            w = Some(1600)
        }
        let mut sc = o.scale.map(|s| s * unit).unwrap_or_else(|| {
            (f64::from(w.unwrap_or(u32::MAX)) / x).min(f64::from(h.unwrap_or(u32::MAX)) / y)
        });
        let width = w.unwrap_or_else(|| (x * sc).round().max(1.) as u32);
        let height = h.unwrap_or_else(|| (y * sc).round().max(1.) as u32);
        let legend = legend.min(width / 3);
        let width =
            if o.scale.is_some() && w.is_none() { width.saturating_add(legend) } else { width };
        if u64::from(width) * u64::from(height) > o.max_pixels
            || width.max(height) > i32::MAX as u32
            || u64::from(width) * u64::from(height) > isize::MAX as u64 / 5
        {
            return Err(bad(format!("{width}x{height} exceeds --max-pixels or device limits")));
        }
        let plot = width - legend;
        let (num, den) = if o.scale.is_none() {
            if i128::from(plot) * i128::from(dy) <= i128::from(height) * i128::from(dx) {
                (dx, plot)
            } else {
                (dy, height)
            }
        } else {
            let den = (sc * 1e7).clamp(1., 1e9) as u32;
            ((f64::from(den) / sc).round() as i64, den)
        };
        if num <= 0 || num == i64::MAX {
            return Err(bad("scale outside supported range"));
        }
        sc = f64::from(den) / num as f64;
        let center = [Ratio { num: a[0] + a[2], den: 2 }, Ratio { num: a[1] + a[3], den: 2 }];
        for (i, n) in [plot, height].into_iter().enumerate() {
            let c = center[i].num as f64 / 2.;
            let half = f64::from(n) / (2. * sc);
            a[i] = (c - half).round() as i64;
            a[i + 2] = (c + half).round() as i64;
        }
        let viewport = Viewport {
            grid: Grid {
                center,
                dbu_per_pixel: Ratio { num, den },
                dpr: Ratio { num: i64::from(o.dpr), den: 1 },
                offset: [0, 0],
                cross_width: o.dpr,
                halo: true,
            },
            device_box: Bounds { min: [0, 0], max: [i64::from(plot), i64::from(height)] },
            credit: MEMORY,
        };
        let bg = match o.style.background.as_deref() {
            Some("transparent") => None,
            Some(s) => Some(color::parse(s)?),
            None => Some(if o.style.theme == Theme::Dark { [0; 3] } else { [255; 3] }),
        };
        Ok(Self { w: width, h: height, plot, viewport, scale: sc, unit, bounds: a, bg, k: o.dpr })
    }
    /// Minus the snapped position of world zero, reduced before narrowing.
    /// View::new represents both center coordinates in half DBU.
    pub(super) fn phase(&self, periods: [u32; 2]) -> [u32; 2] {
        let grid = self.viewport.grid;
        let scale = grid.dbu_per_pixel;
        let num = i128::from(scale.num);
        std::array::from_fn(|i| {
            let center = i128::from(grid.center[i].num) * i128::from(scale.den);
            let size = i128::from(self.viewport.device_box.max[i]);
            (center - size * num + num).div_euclid(2 * num).rem_euclid(i128::from(periods[i]))
                as u32
        })
    }
    /// Exact world-pixel origin corresponding to plot pixel `(0, 0)` for V2 RGBA pattern/dash phase.
    pub(super) fn world_origin(&self, passes: &[Pass]) -> [i64; 2] {
        let grid = self.viewport.grid;
        let scale = grid.dbu_per_pixel;
        let num = i128::from(scale.num);
        let gcd = |mut a: u128, mut b: u128| {
            while b != 0 {
                let t = a % b;
                a = b;
                b = t;
            }
            a
        };
        let lcm = |a: u128, b: u128| {
            if a == 0 || b == 0 {
                a.max(b)
            } else {
                (a / gcd(a, b)).saturating_mul(b)
            }
        };
        let mut period = [1u128; 2];
        for p in passes {
            period[0] = lcm(period[0], p.rows[0].len() as u128 * u128::from(self.k));
            period[1] = lcm(period[1], p.rows.len() as u128 * u128::from(self.k));
            let d = p.dash.len() as u128 * u128::from(p.period(self.k));
            period[0] = lcm(period[0], d);
            period[1] = lcm(period[1], d);
        }
        std::array::from_fn(|i| {
            let center = i128::from(grid.center[i].num) * i128::from(scale.den);
            let size = i128::from(self.viewport.device_box.max[i]);
            let raw = (center - size * num + num).div_euclid(2 * num);
            if raw.unsigned_abs() < (1u128 << 50) {
                raw as i64
            } else {
                let p = period[i].clamp(1, 1u128 << 50).cast_signed();
                raw.rem_euclid(p) as i64
            }
        })
    }
    pub(super) fn point(&self, p: [i64; 2]) -> Result<[i64; 2]> {
        laylark_raster::project(self.viewport, p).map_err(err)
    }
    pub(super) fn intersects(&self, a: [i64; 2], b: [i64; 2]) -> bool {
        (0..2).all(|i| a[i].min(b[i]) <= self.bounds[i + 2] && a[i].max(b[i]) >= self.bounds[i])
    }
}
