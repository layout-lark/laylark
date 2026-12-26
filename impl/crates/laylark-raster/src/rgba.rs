//! Y-up RGBA8 bands. The application resolves opacity once, before any
//! raster work. Alpha records ink presence, not accumulated opacity.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub type Rgb = [u8; 3];
pub type Pixel = [u8; 4];

#[derive(Clone)]
pub struct Fill {
    /// Original binary64 value, losslessly retained without float arithmetic here.
    pub opacity_bits: u64,
    lut: [[u8; 256]; 3],
}
impl Fill {
    pub fn new(rgb: Rgb, opacity_bits: u64, blend: impl Fn(u8, u8) -> u8) -> Self {
        Self { opacity_bits, lut: rgb.map(|src| std::array::from_fn(|dst| blend(src, dst as u8))) }
    }
    pub fn over(&self, dst: Pixel) -> Pixel {
        [
            self.lut[0][dst[0] as usize],
            self.lut[1][dst[1] as usize],
            self.lut[2][dst[2] as usize],
            255,
        ]
    }
}

#[derive(Clone, Default)]
pub struct ResolvedPass {
    pub layers: Vec<Layer>,
    pub fill: Option<Fill>,
    pub frame: Option<Rgb>,
    pub cross: Option<Rgb>,
    pub text: Option<Rgb>,
    /// Top row first. Empty pattern or dash means solid.
    pub pattern: Vec<Vec<bool>>,
    pub dash: Vec<bool>,
    pub dash_scale: bool,
    pub width: u16,
}
#[derive(Clone, Default)]
pub struct CellFrameStyle {
    pub cell_stroke: Rgb,
    pub cell_fill: Option<Fill>,
    pub ext_stroke: Rgb,
    pub ext_fill: Option<Fill>,
    /// Reserved dash run lengths (cell and external GDS frames are always solid).
    pub dash: Vec<u32>,
    /// Visible physical layers used to determine whether a framed cell is drawn (`drawnNode`),
    /// even when `StyleSnapshot::passes` is empty (e.g. shapes & text both hidden).
    pub visible_layers: Vec<Layer>,
}

/// Expand alternating on/off logical-pixel run lengths into a repeating boolean
/// dash mask compatible with `ResolvedPass::dash`. Capped at 256 bits for safety.
pub fn dash_pattern(runs: &[u32]) -> Vec<bool> {
    if runs.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut on = true;
    for &raw in runs {
        let count = (raw as usize).min(256usize.saturating_sub(out.len()));
        out.resize(out.len() + count, on);
        if out.len() >= 256 {
            break;
        }
        on = !on;
    }
    if out.iter().all(|&b| b) {
        out.clear();
    }
    out
}

impl CellFrameStyle {
    pub fn pass(&self, external: bool) -> ResolvedPass {
        ResolvedPass {
            layers: Vec::new(),
            fill: if external { self.ext_fill.clone() } else { self.cell_fill.clone() },
            frame: Some(if external { self.ext_stroke } else { self.cell_stroke }),
            cross: None,
            text: None,
            pattern: Vec::new(),
            dash: Vec::new(),
            dash_scale: false,
            width: 1,
        }
    }
}

#[derive(Clone, Default)]
pub struct StyleSnapshot {
    pub style_revision: u64,
    pub background: Rgb,
    pub passes: Vec<ResolvedPass>,
    pub draw_text_origins: bool,
    pub cell_frames: Option<CellFrameStyle>,
}
pub fn background([r, g, b]: Rgb) -> Pixel {
    [r, g, b, 128]
}
pub fn padded_width(w: u16, halo: u16) -> Result<u16> {
    w.checked_add(halo.checked_mul(2).ok_or(Error::Reduce)?)
        .and_then(|v| v.checked_next_multiple_of(64))
        .ok_or(Error::Reduce)
}
fn at(row: &[bool], x: i64, k: i64) -> bool {
    row.is_empty() || row[x.div_euclid(k).rem_euclid(row.len() as i64) as usize]
}
fn expand(row: &[bool], x: i64, k: i64, out: &mut [u64]) {
    if row.is_empty() {
        out.fill(u64::MAX);
        return;
    }
    let period = row.len() as i64 * k;
    let word =
        |start: i64| (0..64).fold(0, |bits, i| bits | (u64::from(at(row, start + i, k)) << i));
    if 64 % period == 0 {
        out.fill(word(0).rotate_right(x.rem_euclid(period) as u32));
    } else {
        for (i, bits) in out.iter_mut().enumerate() {
            *bits = word(x + i as i64 * 64)
        }
    }
}

const GRID_8: [bool; 8] = [true, false, false, false, false, false, false, false];

/// Compose the cropped core of a word-aligned mask into a bottom-first band.
/// Set both Spec.k and cross_width to the pass stroke, independently of ks.
pub fn compose(
    tile: &Tile<'_>,
    pass: &ResolvedPass,
    style: &StyleSnapshot,
    anchor: Point,
    ks: u32,
    halo: u16,
    rgba: &mut [Pixel],
    cancel: &AtomicBool,
) -> Result<()> {
    let spec = tile.spec();
    let rows = usize::from(spec.height).saturating_sub(2 * usize::from(halo));
    blend(
        spec,
        PLANES.map(|p| tile.plane(p).unwrap_or_default()),
        tile.micro(),
        pass,
        style,
        anchor,
        ks,
        halo,
        0..rows,
        rgba,
        cancel,
    )
}

const PLANES: [Plane; 9] = [
    Plane::Interior,
    Plane::Top,
    Plane::Bottom,
    Plane::Left,
    Plane::Right,
    Plane::Vertex,
    Plane::CrossHorizontal,
    Plane::CrossVertical,
    Plane::TextOrigin,
];

/// Immutable wave storage. The caller reserves this footprint in the wave
/// budget before transferring ownership from the thread-local raster.
pub struct WaveMask {
    spec: Spec,
    bytes: Vec<u8>,
    micro: Vec<u8>,
    planes: [std::ops::Range<usize>; 9],
}

impl WaveMask {
    pub fn take(tile: Tile<'_>) -> Self {
        let planes = PLANES.map(|p| tile.range(p).unwrap_or(0..0));
        Self { spec: tile.spec, bytes: tile.bytes, micro: tile.micro, planes }
    }
    pub fn compose_rows(
        &self,
        pass: &ResolvedPass,
        style: &StyleSnapshot,
        anchor: Point,
        ks: u32,
        halo: u16,
        rows: std::ops::Range<usize>,
        rgba: &mut [Pixel],
        cancel: &AtomicBool,
    ) -> Result<()> {
        blend(
            self.spec,
            std::array::from_fn(|i| &self.bytes[self.planes[i].clone()]),
            (!self.micro.is_empty()).then_some(self.micro.as_slice()),
            pass,
            style,
            anchor,
            ks,
            halo,
            rows,
            rgba,
            cancel,
        )
    }
}

fn blend(
    spec: Spec,
    planes: [&[u8]; 9],
    micro: Option<&[u8]>,
    pass: &ResolvedPass,
    style: &StyleSnapshot,
    anchor: Point,
    ks: u32,
    halo: u16,
    rows: std::ops::Range<usize>,
    rgba: &mut [Pixel],
    cancel: &AtomicBool,
) -> Result<()> {
    let width = usize::from(spec.width);
    let height = usize::from(spec.height);
    let h = usize::from(halo);
    if ks == 0
        || width % 64 != 0
        || width <= 2 * h
        || height <= 2 * h
        || rgba.is_empty()
        || rows.is_empty()
        || rows.end > height - 2 * h
        || rgba.len() % rows.len() != 0
    {
        return Err(Error::Protocol("invalid RGBA band"));
    }
    let w = rgba.len() / rows.len();
    if w + 2 * h > width {
        return Err(Error::Protocol("invalid RGBA band"));
    }
    let k = i64::from(ks);
    let period = if pass.dash_scale { k * i64::from(pass.width.max(1)) } else { k };
    let x = anchor[0].checked_add(i64::from(spec.origin[0])).ok_or(Error::Reduce)?;
    let y = anchor[1].checked_add(i64::from(spec.origin[1])).ok_or(Error::Reduce)?;
    x.checked_add(width as i64).ok_or(Error::Reduce)?;
    y.checked_add(height as i64).ok_or(Error::Reduce)?;
    let mut dash = vec![0; width / 64];
    let mut pattern = vec![0; width / 64];
    expand(&pass.dash, x, period, &mut dash);
    let use_grid = pass.fill.is_none() && pass.frame.is_some() && micro.is_some();
    let mut grid_x = if use_grid { vec![0; width / 64] } else { Vec::new() };
    if use_grid {
        expand(&GRID_8, x, k, &mut grid_x);
    }
    let mut last = None;
    let text = style.draw_text_origins.then_some(pass.text).flatten();
    for (j, line) in rgba.chunks_exact_mut(w).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        let j = rows.start + j;
        let gy = y + (j + h) as i64;
        let row = if pass.pattern.is_empty() {
            0
        } else {
            pass.pattern.len() - 1 - gy.div_euclid(k).rem_euclid(pass.pattern.len() as i64) as usize
        };
        if last != Some(row) {
            expand(pass.pattern.get(row).map_or(&[], Vec::as_slice), x, k, &mut pattern);
            last = Some(row);
        }
        let vertical = if at(&pass.dash, gy, period) { u64::MAX } else { 0 };
        let grid_y = if use_grid && at(&GRID_8, gy, k) { u64::MAX } else { 0 };
        let top = height - 1 - h - j;
        let word = |plane: usize, r: usize, col: usize| {
            let offset = (r * width / 64 + col) * 8;
            planes[plane]
                .get(offset..offset + 8)
                .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
        };
        let micro_word = |r: usize, col: usize| {
            let Some(data) = micro else { return 0 };
            let offset = (r * width / 64 + col) * 8;
            data.get(offset..offset + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
        };
        for col in 0..width / 64 {
            let get = |i| word(i, top, col);
            let micro_bits = micro_word(top, col);
            let fill = if pass.fill.is_some() { (get(0) | micro_bits) & pattern[col] } else { 0 };
            let micro_frame = if use_grid { micro_bits & (grid_y | grid_x[col]) } else { 0 };
            let frame = if pass.frame.is_some() {
                ((get(1) | get(2)) & dash[col]) | ((get(3) | get(4)) & vertical) | get(5)
                    | micro_frame
            } else {
                0
            };
            let cross =
                if pass.cross.is_some() { (get(6) & dash[col]) | (get(7) & vertical) } else { 0 };
            let mut origins = 0;
            if text.is_some() {
                let mid = get(8);
                for d in 1..=3 {
                    if top >= d {
                        origins |= word(8, top - d, col)
                    }
                    if top + d < height {
                        origins |= word(8, top + d, col)
                    }
                    origins |= mid << d | mid >> d;
                    if col > 0 {
                        origins |= word(8, top, col - 1) >> (64 - d)
                    }
                    if col + 1 < width / 64 {
                        origins |= word(8, top, col + 1) << (64 - d)
                    }
                }
                origins |= mid;
            }
            let mut bits = origins | cross | frame | fill;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let mask = 1u64 << bit;
                bits &= bits - 1;
                let Some(px) = line.get_mut((col * 64 + bit).wrapping_sub(h)) else { continue };
                let color = if origins & mask != 0 {
                    text
                } else if cross & mask != 0 {
                    pass.cross
                } else if frame & mask != 0 {
                    pass.frame
                } else {
                    None
                };
                if let Some([r, g, b]) = color {
                    *px = [r, g, b, 255]
                } else if let Some(fill) = &pass.fill {
                    *px = fill.over(*px)
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::budget::Usage;
    #[test]
    fn phase_is_continuous_for_signed_coordinates() {
        for n in [2, 3, 5, 7, 8] {
            for k in [1, 2, 3] {
                let mut row = vec![false; n];
                row[1] = true;
                let mut bits = [0; 4];
                expand(&row, -89, k, &mut bits);
                for i in 0..256 {
                    assert_eq!(bits[i / 64] >> (i % 64) & 1, u64::from(at(&row, i as i64 - 89, k)))
                }
            }
        }
    }
    #[test]
    fn ink_priority_dashes_and_width() -> Result<()> {
        let b = Budget::new(Usage { limit: 1 << 20, ..Default::default() }, None)?;
        let mut r = Raster::new(
            &b,
            Spec {
                revision: 1,
                view: 1,
                layer: Layer(1, 0),
                group: 0,
                origin: [-3, -3],
                width: padded_width(128, 3)?,
                height: 70,
                step: 1,
                planes: ALL_PLANES,
                k: 3,
                cross_width: 3,
            },
            1 << 20,
        )?;
        r.paint(Shape::Rect([1, 1], [101, 51]))?;
        r.paint(Shape::Text([61, 31]))?;
        r.paint(Shape::Vertex([113, 9]))?;
        let tile = r.finish()?;
        let pass = ResolvedPass {
            fill: Some(Fill::new([1; 3], 0, |s, _| s)),
            frame: Some([2; 3]),
            cross: Some([3; 3]),
            text: Some([4; 3]),
            width: 3,
            dash: vec![false, true],
            ..Default::default()
        };
        let style = StyleSnapshot { draw_text_origins: true, ..Default::default() };
        let mut out = vec![background([8; 3]); 128 * 64];
        compose(&tile, &pass, &style, [0, 0], 1, 3, &mut out, &AtomicBool::new(false))?;
        let at = |x: usize, y: usize| out[y * 128 + x];
        assert_eq!(at(0, 0), [8, 8, 8, 128]);
        assert_eq!(at(19, 3), [2, 2, 2, 255]);
        assert_eq!(at(20, 3), [1, 1, 1, 255]);
        assert_eq!(at(113, 9), [2, 2, 2, 255]);
        assert_eq!(at(63, 31), [4, 4, 4, 255]);
        assert_eq!(at(51, 25), [3, 3, 3, 255]);
        assert_eq!(at(51, 27), [3, 3, 3, 255]);
        Ok(())
    }

    #[test]
    fn micro_subpixel_uses_pattern_or_8px_grid_and_preserves_large_hollow_and_priority() -> Result<()> {
        let b = Budget::new(Usage { limit: 4 << 20, ..Default::default() }, None)?;
        let bg = [10, 20, 30];
        let bg_px = background(bg);
        let style = StyleSnapshot { background: bg, draw_text_origins: true, ..Default::default() };

        // 1. Filled layer with sparse 4x4 diagonal stipple + 50% alpha + opaque frame:
        //    dense <= 2*ks micro rects must render with real stipple + alpha, never solid frame.
        {
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(1, 0),
                group: 0,
                origin: [-3, -3],
                width: padded_width(64, 3)?,
                height: 70,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            let mut r = Raster::new(&b, spec, 1 << 20)?;
            r.set_subpixel_limit(2);
            for y in (4..20).step_by(2) {
                for x in (4..20).step_by(2) {
                    r.paint(Shape::Rect([x, y], [x + 2, y + 2]))?;
                }
            }
            // Degenerate point rect (a == b) also uses micro plane.
            r.paint(Shape::Rect([32, 32], [32, 32]))?;
            let tile = r.finish()?;
            let fill_blend = Fill::new([200, 100, 50], 0x3fe0_0000_0000_0000, |s, d| s.midpoint(d));
            let expected_fill = fill_blend.over(bg_px);
            let pattern = (0..4).map(|row| (0..4).map(|col| row == col).collect()).collect();
            let pass = ResolvedPass {
                fill: Some(fill_blend),
                frame: Some([255, 0, 0]),
                pattern,
                width: 1,
                ..Default::default()
            };
            let mut out = vec![bg_px; 64 * 64];
            compose(&tile, &pass, &style, [0, 0], 1, 3, &mut out, &AtomicBool::new(false))?;
            let mut lit = 0;
            let mut unlit = 0;
            for y in 4..20 {
                for x in 4..20 {
                    let px = out[y * 64 + x];
                    assert_ne!(px, [255, 0, 0, 255], "micro rect must not paint opaque frame");
                    let pat_row = 3 - (y % 4);
                    if pat_row == x % 4 {
                        assert_eq!(px, expected_fill, "stipple hit at ({x},{y})");
                        lit += 1;
                    } else {
                        assert_eq!(px, bg_px, "stipple miss at ({x},{y})");
                        unlit += 1;
                    }
                }
            }
            assert!(lit > 0 && unlit > 0);
            // Degenerate point at (32, 32): pat_row = 3 - 0 = 3, col = 0 -> stipple miss, not frame.
            assert_eq!(out[32 * 64 + 32], bg_px);
        }

        // 2. Frame-only layer: dense micro rects -> world-aligned 8px grid,
        //    large 32x32 hollow box -> 100% hollow interior + crisp solid borders,
        //    thin 1x40 bar -> NOT classified as micro (stays solid).
        {
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(2, 0),
                group: 0,
                origin: [-3, -3],
                width: padded_width(128, 3)?,
                height: 70,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            let mut r = Raster::new(&b, spec, 1 << 20)?;
            r.set_subpixel_limit(2);
            for y in (0..32).step_by(2) {
                for x in (0..32).step_by(2) {
                    r.paint(Shape::Rect([x, y], [x + 2, y + 2]))?;
                }
            }
            // Large 32x32 hollow box on the same layer.
            r.paint(Shape::Rect([48, 8], [80, 40]))?;
            // Long thin 1x40 wire on the same layer: dx <= 2 but dy = 40 > 2.
            r.paint(Shape::Rect([96, 8], [97, 48]))?;
            let tile = r.finish()?;
            let frame_rgb = [180, 180, 180];
            let frame_px = [180, 180, 180, 255];
            let pass = ResolvedPass {
                fill: None,
                frame: Some(frame_rgb),
                width: 1,
                ..Default::default()
            };
            let anchor = [-13, -19];
            let mut out = vec![bg_px; 128 * 64];
            compose(&tile, &pass, &style, anchor, 1, 3, &mut out, &AtomicBool::new(false))?;
            for y in 0..32 {
                for x in 0..32 {
                    let gx = anchor[0] + x as i64;
                    let gy = anchor[1] + y as i64;
                    let on_grid = (gx.div_euclid(1) & 7 == 0) || (gy.div_euclid(1) & 7 == 0);
                    assert_eq!(
                        out[y * 128 + x],
                        if on_grid { frame_px } else { bg_px },
                        "8px grid mismatch at ({x},{y}) world=({gx},{gy})"
                    );
                }
            }
            // Large 32x32 box: interior strictly hollow, borders solid.
            for y in 10..38 {
                for x in 50..78 {
                    assert_eq!(out[y * 128 + x], bg_px, "large box interior must stay hollow at ({x},{y})");
                }
            }
            for x in 48..80 {
                assert_eq!(out[8 * 128 + x], frame_px);
                assert_eq!(out[39 * 128 + x], frame_px);
            }
            for y in 8..40 {
                assert_eq!(out[y * 128 + 48], frame_px);
                assert_eq!(out[y * 128 + 79], frame_px);
            }
            // Thin 1x40 bar must stay solid (never broken by 8px grid).
            for y in 8..48 {
                assert_eq!(out[y * 128 + 96], frame_px, "thin bar broken at y={y}");
            }
        }

        // 3. HiDPI ks = 2: 8 logical px = 16 physical px grid, continuous across band split & pan.
        {
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(3, 0),
                group: 0,
                origin: [-3, -3],
                width: padded_width(64, 3)?,
                height: 70,
                step: 1,
                planes: ALL_PLANES,
                k: 2,
                cross_width: 2,
            };
            let mut r = Raster::new(&b, spec, 1 << 20)?;
            r.set_subpixel_limit(4); // 2 * ks
            for y in (0..64).step_by(4) {
                for x in (0..64).step_by(4) {
                    r.paint(Shape::Rect([x, y], [x + 4, y + 4]))?;
                }
            }
            let wave = WaveMask::take(r.finish()?);
            let frame_px = [90, 200, 140, 255];
            let pass = ResolvedPass {
                fill: None,
                frame: Some([90, 200, 140]),
                width: 1,
                ..Default::default()
            };
            for anchor in [[-27, -35], [-20, -40]] {
                let mut band_a = vec![bg_px; 64 * 32];
                let mut band_b = vec![bg_px; 64 * 32];
                wave.compose_rows(&pass, &style, anchor, 2, 3, 0..32, &mut band_a, &AtomicBool::new(false))?;
                wave.compose_rows(&pass, &style, anchor, 2, 3, 32..64, &mut band_b, &AtomicBool::new(false))?;
                for y in 0..64 {
                    for x in 0..64 {
                        let gx = anchor[0] + x as i64;
                        let gy = anchor[1] + y as i64;
                        let on_grid = (gx.div_euclid(2) & 7 == 0) || (gy.div_euclid(2) & 7 == 0);
                        let px = if y < 32 { band_a[y * 64 + x] } else { band_b[(y - 32) * 64 + x] };
                        assert_eq!(
                            px,
                            if on_grid { frame_px } else { bg_px },
                            "ks=2 grid mismatch at ({x},{y}) anchor={anchor:?}"
                        );
                    }
                }
            }
        }

        // 4. Priority: normal text > cross > normal frame > micro fill on overlapping pixels.
        {
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(4, 0),
                group: 0,
                origin: [-3, -3],
                width: padded_width(64, 3)?,
                height: 70,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            let mut r = Raster::new(&b, spec, 1 << 20)?;
            r.set_subpixel_limit(2);
            r.paint(Shape::Rect([10, 10], [12, 12]))?;
            r.paint(Shape::Rect([10, 10], [30, 30]))?;
            r.paint(Shape::Text([20, 20]))?;
            let tile = r.finish()?;
            let pass = ResolvedPass {
                fill: Some(Fill::new([10, 20, 30], 0, |s, _| s)),
                frame: Some([220, 40, 40]),
                cross: Some([40, 220, 40]),
                text: Some([40, 40, 220]),
                width: 1,
                ..Default::default()
            };
            let mut out = vec![bg_px; 64 * 64];
            compose(&tile, &pass, &style, [0, 0], 1, 3, &mut out, &AtomicBool::new(false))?;
            assert_eq!(out[10 * 64 + 11], [220, 40, 40, 255], "normal frame beats micro");
            assert_eq!(out[10 * 64 + 10], [40, 220, 40, 255], "cross beats frame and micro");
            assert_eq!(out[15 * 64 + 15], [40, 220, 40, 255], "cross beats fill");
            assert_eq!(out[20 * 64 + 20], [40, 40, 220, 255], "text beats cross");
        }
        Ok(())
    }
}
