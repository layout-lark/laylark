//! Display-only colour arithmetic, matching viewer/ui/styles/color.js.
use super::*;
pub type Color = [u8; 3];
pub fn parse(s: &str) -> Result<Color> {
    if s.len() != 7 || !s.starts_with('#') || !s[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad(format!("expected #RRGGBB, got {s}")));
    }
    let [_, r, g, b] = u32::from_str_radix(&s[1..], 16).unwrap().to_be_bytes();
    Ok([r, g, b])
}
pub fn hex([r, g, b]: Color) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}
pub fn brighten(c: Color, x: i32) -> Color {
    let k = (256.0 * 2f64.powf(-f64::from(x.abs()) / 128.)).round() as u16;
    c.map(|v| {
        let dim = |v| ((k * u16::from(v)) >> 8) as u8;
        if x <= 0 { dim(v) } else { 255 - dim(255 - v) }
    })
}
fn linear(c: Color) -> [f64; 3] {
    c.map(|v| {
        let v = f64::from(v) / 255.;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    })
}
fn contrast(c: Color, light: bool) -> bool {
    let [r, g, b] = linear(c);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if light { 1.05 / (y + 0.05) >= 3. } else { (y + 0.05) / 0.05 >= 3. }
}
pub fn adjust(c: Color, light: bool) -> Color {
    if contrast(c, light) {
        return c;
    }
    let [r, g, b] = linear(c);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    let l0 = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
    let a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
    let b = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
    let at = |y: f64| {
        let rgb = |factor: f64| {
            let (a, b) = (a * factor, b * factor);
            let l = (y + 0.3963377774 * a + 0.2158037573 * b).powi(3);
            let m = (y - 0.1055613458 * a - 0.0638541728 * b).powi(3);
            let s = (y - 0.0894841775 * a - 1.291485548 * b).powi(3);
            [
                4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
                -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
                -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
            ]
        };
        let mut factor = if l0 > 0. { y / l0 } else { 0. };
        let ok = |f| rgb(f).iter().all(|v| (-1e-9..=1. + 1e-9).contains(v));
        if !ok(factor) {
            let mut hi = factor;
            factor = 0.;
            for _ in 0..16 {
                let mid = (hi + factor) / 2.;
                if ok(mid) { factor = mid } else { hi = mid }
            }
        }
        rgb(factor).map(|v| {
            let v = v.clamp(0., 1.);
            let v = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
            (255. * v).round() as u8
        })
    };
    let (mut lo, mut hi) = if light { (0., l0) } else { (l0, 1.) };
    for _ in 0..16 {
        let mid = (lo + hi) / 2.;
        if contrast(at(mid), light) == light { lo = mid } else { hi = mid }
    }
    at(if light { lo } else { hi })
}
