//! Local geometry in defs. Paint is applied in the output grid outside instance transforms.
use super::*;
use overlay::Canvas;
use scene::{Point, Shape};
use std::fmt::Write;
struct Svg(String);
impl Canvas for Svg {
    fn rect(&mut self, [x, y]: Point, w: i64, h: i64, c: Color) {
        writeln!(self.0, r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{}"/>"#, hex(c))
            .unwrap()
    }
    fn text(&mut self, p: Point, s: &str, k: i64, c: Color) {
        self.write_text(p, s, k, c, "");
    }
    fn legend_text(&mut self, p: Point, s: &str, k: i64, c: Color) {
        let length = s.chars().count() as u32 * overlay::ADVANCE * k as u32;
        self.write_text(
            p,
            s,
            k,
            c,
            &format!(r#" textLength="{length}" lengthAdjust="spacingAndGlyphs""#),
        );
    }
}
impl Svg {
    fn write_text(&mut self, [x, y]: Point, s: &str, k: i64, c: Color, fit: &str) {
        let s = s
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
            .collect::<String>()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        writeln!(self.0,r#"<text transform="translate({x} {y}) scale(1 -1)" font-family="monospace" font-size="{}" fill="{}"{fit}>{s}</text>"#,k*10,hex(c)).unwrap()
    }
}
fn pattern(v: &View, out: &mut String, id: &str, rows: &[Vec<u8>], k: u32, color: Color) -> String {
    if rows.iter().flatten().all(|&b| b == b'*') {
        return hex(color);
    }
    let w = rows[0].len() as u32 * k;
    let h = rows.len() as u32 * k;
    let [dx, dy] = v.phase([w, h]);
    write!(out,r#"<defs><pattern id="{id}" patternUnits="userSpaceOnUse" patternTransform="translate(-{dx} -{dy})" width="{w}" height="{h}"><path fill="{}" d=""#,hex(color)).unwrap();
    for (j, row) in rows.iter().rev().enumerate() {
        for (i, &b) in row.iter().enumerate() {
            if b == b'*' {
                write!(out, "M{} {}h{k}v{k}h-{k}Z", i as u32 * k, j as u32 * k).unwrap()
            }
        }
    }
    out.push_str("\"/></pattern></defs>\n");
    format!("url(#{id})")
}
#[derive(Default)]
struct Bands([String; 4]);
impl Bands {
    fn line(&mut self, a: Point, b: Point, width: u32, cross: bool) {
        if a == b {
            return;
        }
        let i = usize::from(a[0].abs_diff(b[0]) < a[1].abs_diff(b[1]));
        let j = 1 - i;
        let w = f64::from(width);
        let (mut a, mut b) = (a.map(|x| x as f64), b.map(|x| x as f64));
        if cross {
            a[j] -= w / 2.;
            b[j] -= w / 2.
        }
        let shift = if cross || (a[i] < b[i]) == (i == 0) { w } else { -w };
        let (mut c, mut d) = (b, a);
        c[j] += shift;
        d[j] += shift;
        // Consistent winding keeps overlapping bands filled under nonzero fill.
        let (a, b, c, d) = if (a[i] < b[i]) == (shift > 0.) { (a, b, c, d) } else { (d, c, b, a) };
        write!(
            self.0[2 * usize::from(cross) + i],
            "M{} {}L{} {} {} {} {} {}Z",
            a[0],
            a[1],
            b[0],
            b[1],
            c[0],
            c[1],
            d[0],
            d[1]
        )
        .unwrap()
    }
    fn emit(self, out: &mut String, p: &Pass, v: &View, index: usize) {
        for (i, d) in self.0.into_iter().enumerate() {
            if d.is_empty() {
                continue;
            }
            let Some(c) = (if i < 2 { p.frame } else { p.cross }) else { continue };
            let rows = if i % 2 == 0 {
                vec![p.dash.clone()]
            } else {
                p.dash.iter().rev().map(|&v| vec![v]).collect()
            };
            let paint = pattern(v, out, &format!("stroke{index}_{i}"), &rows, p.period(v.k), c);
            writeln!(out, r#"<path fill="{paint}" d="{d}"/>"#).unwrap()
        }
    }
}
pub(super) fn draw(
    v: &View,
    o: &RenderOptions,
    s: &Styles,
    g: &Geometry,
) -> Result<(Vec<u8>, u32)> {
    let (w, h) = (v.w, v.h);
    let mut svg = Svg(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
<g transform="translate(0 {h}) scale(1 -1)" shape-rendering="crispEdges">
"#
    ));
    if let Some(bg) = v.bg {
        svg.rect([0, 0], w.into(), h.into(), bg)
    }
    overlay::grid(&mut svg, v, o)?;
    let out = &mut svg.0;
    writeln!(
        out,
        r#"<defs><clipPath id="plot"><rect width="{}" height="{h}"/></clipPath>"#,
        v.plot
    )
    .unwrap();
    for (id, group) in g.groups.values().enumerate() {
        write!(out, r#"<path id="page{id}" d=""#).unwrap();
        for item in &group.items {
            match *item {
                Shape::Rect([x, y], [u, b], _) => write!(out, "M{x} {y}H{u}V{b}H{x}Z").unwrap(),
                Shape::Tri([[x, y], [u, b], [r, t]]) => {
                    write!(out, "M{x} {y}L{u} {b} {r} {t}Z").unwrap()
                }
                _ => (),
            }
        }
        out.push_str("\"/>\n")
    }
    out.push_str("</defs><g clip-path=\"url(#plot)\">\n");
    let mut used = BTreeSet::new();
    for (i, p) in s.passes.iter().enumerate() {
        let mut bands = Bands::default();
        let mut uses = String::new();
        for (id, (&(ld, _, _, _), group)) in g.groups.iter().enumerate() {
            if !p.layers.contains(&ld) {
                continue;
            }
            for &tr in &group.instances {
                let point = |a| tr.device(a, v);
                let mut any = false;
                let width = p.width * v.k;
                for item in &group.items {
                    let (a, b) = match *item {
                        Shape::Rect(a, b, _) | Shape::Edge(a, b) => (point(a)?, point(b)?),
                        Shape::Tri(t) => {
                            let [a, b, c] = [point(t[0])?, point(t[1])?, point(t[2])?];
                            (
                                std::array::from_fn(|i| a[i].min(b[i]).min(c[i])),
                                std::array::from_fn(|i| a[i].max(b[i]).max(c[i])),
                            )
                        }
                        Shape::Text(..) => continue,
                    };
                    if (0..2).any(|j| {
                        a[j].max(b[j]) < 0 || a[j].min(b[j]) >= v.viewport.device_box.max[j]
                    }) {
                        continue;
                    }
                    match item {
                        Shape::Rect(_, _, true) => {
                            let [x, y] = [a[0].min(b[0]), a[1].min(b[1])];
                            let [u, t] = [a[0].max(b[0]), a[1].max(b[1])];
                            if p.frame.is_some() {
                                for (a, b) in [
                                    ([x, y], [u, y]),
                                    ([u, y], [u, t]),
                                    ([u, t], [x, t]),
                                    ([x, t], [x, y]),
                                ] {
                                    bands.line(a, b, width, false)
                                }
                            }
                            if p.cross.is_some() {
                                bands.line([x, y], [u, t], width, true);
                                bands.line([x, t], [u, y], width, true)
                            }
                            any = true;
                        }
                        Shape::Edge(..) => {
                            if p.frame.is_some() {
                                let (a, b) = if tr.rot.reflected() { (b, a) } else { (a, b) };
                                bands.line(a, b, width, false);
                                used.insert(ld);
                            }
                        }
                        _ => any = true,
                    }
                }
                if !any {
                    continue;
                }
                if p.frame.is_some() || p.cross.is_some() {
                    used.insert(ld);
                }
                if p.fill.is_none() || p.opacity <= 0. {
                    continue;
                }
                used.insert(ld);
                let [a, b, c, d] = tr.rot.matrix().map(|n| f64::from(n) * v.scale);
                let [x, y] = std::array::from_fn(|j| {
                    v.viewport.device_box.max[j] as f64 / 2.
                        + (tr.at[j] as f64 - v.viewport.grid.center[j].num as f64 / 2.) * v.scale
                });
                writeln!(
                    uses,
                    r##"<use xlink:href="#page{id}" transform="matrix({a} {c} {b} {d} {x} {y})"/>"##
                )
                .unwrap();
            }
        }
        if let Some(fill) = p.fill
            && !uses.is_empty()
        {
            let paint = pattern(v, out, &format!("pattern{i}"), &p.rows, v.k, fill);
            writeln!(out,r#"<defs><clipPath id="pass{i}">{uses}</clipPath></defs><rect width="{w}" height="{h}" clip-path="url(#pass{i})" fill="{paint}" opacity="{}"/>"#,p.opacity).unwrap()
        }
        bands.emit(out, p, v, i);
    }
    out.push_str("</g>\n");
    let required = overlay::finish(&mut svg, v, o, s, g, &[], used)?;
    svg.0.push_str("</g></svg>\n");
    Ok((svg.0.into_bytes(), required))
}
