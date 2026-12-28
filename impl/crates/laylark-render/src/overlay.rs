use super::*;
use scene::{Point, Shape};
pub(super) trait Canvas {
    fn rect(&mut self, p: Point, w: i64, h: i64, c: Color);
    fn text(&mut self, p: Point, s: &str, k: i64, c: Color);
    fn legend_text(&mut self, p: Point, s: &str, k: i64, c: Color) {
        self.text(p, s, k, c);
    }
    fn frame(&mut self, [x, y]: Point, w: i64, h: i64, c: Color) {
        self.rect([x, y], w, 1, c);
        self.rect([x, y + h - 1], w, 1, c);
        self.rect([x, y], 1, h, c);
        self.rect([x + w - 1, y], 1, h, c)
    }
}
pub(super) fn dot(p: &Pass, k: u32, x: u32, y: u32) -> bool {
    let r = &p.rows[p.rows.len() - 1 - (y / k) as usize % p.rows.len()];
    r[(x / k) as usize % r.len()] == b'*'
}
fn tick(v: &View, px: f64) -> (f64, f64) {
    let microns = px * v.unit / v.scale;
    let decade = 10f64.powf(microns.log10().floor());
    let n = if microns >= 5. * decade {
        5.
    } else if microns >= 2. * decade {
        2.
    } else {
        1.
    };
    (n * decade, n * decade * v.scale / v.unit)
}
pub(super) fn grid(c: &mut impl Canvas, v: &View, o: &RenderOptions) -> Result<()> {
    if !o.overlays.grid {
        return Ok(());
    }
    let color = if o.style.theme == Theme::Dark { [44, 49, 56] } else { [212, 217, 222] };
    let [x, y] = v.point([0, 0])?;
    let (_, step) = tick(v, 120. * f64::from(v.k));
    for (origin, size, horiz) in [(x, v.plot, false), (y, v.h, true)] {
        let mut pos = (origin as f64).rem_euclid(step);
        while pos < f64::from(size) {
            let j = pos.round() as i64;
            if horiz {
                c.rect([0, j], v.plot.into(), 1, color)
            } else {
                c.rect([j, 0], 1, v.h.into(), color)
            }
            pos += step
        }
    }
    Ok(())
}
// Dimensions in style pixels. PNG advances by six pixels per glyph and SVG
// is given the same explicit text length, independent of the reader's fonts.
const MARGIN: u32 = 5;
const SWATCH: u32 = 14;
const TEXT_X: u32 = MARGIN + SWATCH + MARGIN;
pub(super) const ADVANCE: u32 = 6;
const MAX_WIDTH: u32 = 420;

pub(super) fn legend_label(name: &str, layer: Layer, capacity: usize) -> String {
    let ld = ldstr(layer);
    let name = name.trim();
    let token = |c: char| c.is_alphanumeric() || c == '/' || c == '_';
    let contains = |s: &str| {
        s.match_indices(&ld)
            .any(|(i, _)| !s[..i].ends_with(token) && !s[i + ld.len()..].starts_with(token))
    };
    let full = if name.is_empty() {
        ld.clone()
    } else if contains(name) {
        name.to_owned()
    } else {
        format!("{name} {ld}")
    };
    if full.chars().count() <= capacity {
        return full;
    }
    // Keep the physical identifier readable even when a long name must elide.
    if capacity <= ld.len() + 4 {
        return ld.chars().take(capacity).collect();
    }
    let prefix: String = name.chars().take(capacity - ld.len() - 4).collect();
    let prefix = prefix.trim_end();
    if contains(prefix) { format!("{prefix}...") } else { format!("{prefix}... {ld}") }
}

pub(super) fn legend_width<'a>(layers: impl Iterator<Item = &'a LayerInfo>, k: u32) -> u32 {
    let chars =
        layers.map(|l| legend_label(&l.name, l.ld, usize::MAX).chars().count()).max().unwrap_or(0);
    let columns = chars.min((MAX_WIDTH / ADVANCE) as usize) as u32;
    (TEXT_X + MARGIN + ADVANCE * columns).clamp(160, MAX_WIDTH) * k
}

pub(super) fn finish(
    c: &mut impl Canvas,
    v: &View,
    o: &RenderOptions,
    styles: &Styles,
    g: &Geometry,
    v2_labels: &[laylark_serve::ViewportTextItem],
    mut used: BTreeSet<Layer>,
) -> Result<u32> {
    let ink = if o.style.theme == Theme::Dark { [233, 237, 241] } else { [26, 31, 39] };
    let paper = if o.style.theme == Theme::Dark { [23, 28, 36] } else { [245, 246, 248] };
    let k = i64::from(v.k);
    let h = i64::from(v.h);
    let w = i64::from(v.plot);
    for &[a, b] in &g.frames {
        c.frame(
            [a[0].min(b[0]), a[1].min(b[1])],
            (a[0] - b[0]).abs().max(1),
            (a[1] - b[1]).abs().max(1),
            [128; 3],
        )
    }
    if o.overlays.axes {
        let [x, y] = v.point([0, 0])?;
        c.rect([0, y], w, k, [215, 80, 76]);
        c.rect([x, 0], k, h, [72, 183, 130]);
    }
    if o.overlays.labels {
        if !v2_labels.is_empty() {
            let colors: BTreeMap<Layer, Color> =
                styles.layers.iter().filter_map(|l| l.visible.then_some((l.ld, l.text?))).collect();
            for item in v2_labels {
                let Some(&color) = colors.get(&item.layer) else {
                    continue;
                };
                if !item.world[0].is_finite() || !item.world[1].is_finite() {
                    continue;
                }
                let wx = item.world[0].round() as i64;
                let wy = item.world[1].round() as i64;
                let [x, y] = v.point([wx, wy])?;
                if x >= 0 && x < w && y >= 0 && y < h {
                    c.text([x, y], &item.text, k, color);
                    used.insert(item.layer);
                }
            }
        } else {
            for (&(ld, _, _, _), group) in &g.groups {
                let Some(color) = styles.layers.iter().find(|l| l.ld == ld).and_then(|l| l.text)
                else {
                    continue;
                };
                for item in &group.items {
                    if let Shape::Text(p, t) = item {
                        for &tr in &group.instances {
                            let [x, y] = tr.device(*p, v)?;
                            if x >= 0 && x < w && y >= 0 && y < h {
                                c.text([x, y], t, k, color);
                                used.insert(ld);
                            }
                        }
                    }
                }
            }
        }
    }
    if o.overlays.scale_bar {
        let (um, px) = tick(v, (f64::from(v.plot) * 0.27).min(180. * f64::from(v.k)));
        let label = if um >= 1000. {
            format!("{} mm", um / 1000.)
        } else if um >= 1. {
            format!("{um} µm")
        } else {
            format!("{} nm", (um * 1e9).round() / 1e6)
        };
        let len = px.round() as i64;
        c.rect(
            [4 * k, 4 * k],
            len.max(i64::try_from(label.chars().count()).map_err(err)? * 6 * k) + 10 * k,
            21 * k,
            paper,
        );
        c.rect([9 * k, 9 * k], len, k, ink);
        for x in [9 * k, 9 * k + len] {
            c.rect([x, 7 * k], k, 5 * k, ink)
        }
        c.text([9 * k, 14 * k], &label, k, ink);
    }
    if o.overlays.legend {
        let width = i64::from(v.w) - w;
        c.rect([w, 0], width, h, paper);
        let k = k.min((width / 94).max(1));
        let mut y = h - 21 * k;
        let entries = styles.layers.iter().filter(|l| l.visible && used.contains(&l.ld));
        let required = legend_width(entries.clone(), v.k);
        let capacity = ((width / k) as u32).saturating_sub(TEXT_X + MARGIN) / ADVANCE;
        for l in entries {
            let p = styles.passes.iter().find(|p| p.layers.contains(&l.ld));
            let x = w + i64::from(MARGIN) * k;
            let size = i64::from(SWATCH) * k;
            if let Some(pass) = p {
                if let Some(fill) = pass.fill {
                    for i in 0..size {
                        for j in 0..size {
                            if dot(pass, k as u32, i as u32, j as u32) {
                                c.rect([x + i, y + j], 1, 1, fill)
                            }
                        }
                    }
                }
                if let Some(color) = pass.cross {
                    for i in 0..size {
                        c.rect([x + i, y + i], 1, 1, color);
                        c.rect([x + i, y + size - i - 1], 1, 1, color)
                    }
                }
            }
            c.frame([x, y], size, size, l.color);
            let text = legend_label(&l.name, l.ld, capacity as usize);
            if !text.is_empty() {
                c.legend_text([w + i64::from(TEXT_X) * k, y + 3 * k], &text, k, ink);
            }
            y -= 21 * k;
        }
        return Ok(required);
    }
    Ok(0)
}
// Five bits per row, most significant pixel at left. No font or platform lookup.
pub(super) fn glyph(ch: char) -> [u8; 7] {
    match ch {
        'a' => [0, 0, 14, 1, 15, 17, 15],
        'b' => [16, 16, 30, 17, 17, 17, 30],
        'c' => [0, 0, 15, 16, 16, 16, 15],
        'd' => [1, 1, 15, 17, 17, 17, 15],
        'e' => [0, 0, 14, 17, 31, 16, 15],
        'f' => [6, 9, 8, 28, 8, 8, 8],
        'g' => [0, 15, 17, 17, 15, 1, 14],
        'h' => [16, 16, 30, 17, 17, 17, 17],
        'i' => [4, 0, 12, 4, 4, 4, 14],
        'j' => [2, 0, 6, 2, 2, 18, 12],
        'k' => [16, 16, 18, 20, 24, 20, 18],
        'l' => [12, 4, 4, 4, 4, 4, 14],
        'm' => [0, 0, 26, 21, 21, 21, 21],
        'n' => [0, 0, 30, 17, 17, 17, 17],
        'o' => [0, 0, 14, 17, 17, 17, 14],
        'p' => [0, 30, 17, 17, 30, 16, 16],
        'q' => [0, 15, 17, 17, 15, 1, 1],
        'r' => [0, 0, 22, 25, 16, 16, 16],
        's' => [0, 0, 15, 16, 14, 1, 30],
        't' => [8, 8, 28, 8, 8, 9, 6],
        'u' => [0, 0, 17, 17, 17, 19, 13],
        'v' => [0, 0, 17, 17, 17, 10, 4],
        'w' => [0, 0, 17, 17, 21, 21, 10],
        'x' => [0, 0, 17, 10, 4, 10, 17],
        'y' => [0, 17, 17, 17, 15, 1, 14],
        'z' => [0, 0, 31, 2, 4, 8, 31],
        '[' => [14, 8, 8, 8, 8, 8, 14],
        ']' => [14, 2, 2, 2, 2, 2, 14],
        ':' => [0, 4, 4, 0, 4, 4, 0],
        '&' => [12, 18, 20, 8, 21, 18, 13],
        '<' => [1, 2, 4, 8, 4, 2, 1],
        '>' => [16, 8, 4, 2, 4, 8, 16],
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [15, 16, 16, 16, 16, 16, 15],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [15, 16, 16, 19, 17, 17, 15],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [14, 4, 4, 4, 4, 4, 14],
        'J' => [7, 2, 2, 2, 2, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 25, 21, 19, 17, 17, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 21, 10],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [30, 1, 1, 14, 1, 1, 30],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 16, 30, 1, 1, 30],
        '6' => [14, 16, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 1, 14],
        '_' => [0, 0, 0, 0, 0, 0, 31],
        '/' => [1, 1, 2, 4, 8, 16, 16],
        '-' => [0, 0, 0, 31, 0, 0, 0],
        '(' => [2, 4, 8, 8, 8, 4, 2],
        ')' => [8, 4, 2, 2, 2, 4, 8],
        '+' => [0, 4, 4, 31, 4, 4, 0],
        '.' => [0, 0, 0, 0, 0, 6, 6],
        'µ' | 'μ' => [0, 0, 17, 17, 17, 30, 16],
        ' ' => [0; 7],
        _ => [14, 17, 1, 2, 4, 0, 4],
    }
}
