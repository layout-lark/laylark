//! Exact coverage, y-up compositing, then top-to-bottom PNG scanlines.
use super::*;
use overlay::Canvas;
use scene::{Point, Shape};

pub(super) struct Image {
    w: u32,
    h: u32,
    pixels: Vec<[u8; 4]>,
}
impl Image {
    fn blend(&mut self, i: usize, c: Color, a: f64) {
        let px = &mut self.pixels[i];
        if a >= 1. {
            *px = [c[0], c[1], c[2], 255];
            return;
        }
        let back = f64::from(px[3]) / 255. * (1. - a);
        let sum = a + back;
        if sum > 0. {
            for j in 0..3 {
                px[j] = ((a * f64::from(c[j]) + back * f64::from(px[j])) / sum).round() as u8
            }
            px[3] = (sum * 255.).round() as u8
        }
    }
    fn encode(self, level: u8) -> Vec<u8> {
        let mut raw = Vec::with_capacity(self.pixels.len() * 4 + self.h as usize);
        for row in self.pixels.chunks_exact(self.w as usize).rev() {
            raw.push(0);
            raw.extend_from_slice(row.as_flattened());
        }
        drop(self.pixels);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = self.w.to_be_bytes().to_vec();
        ihdr.extend(self.h.to_be_bytes());
        ihdr.extend([8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, level);
        drop(raw);
        for block in compressed.chunks(1 << 24) {
            chunk(&mut png, b"IDAT", block)
        }
        chunk(&mut png, b"IEND", &[]);
        png
    }
}
fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(data);
    let mut crc = !0u32;
    for b in kind.iter().chain(data) {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1))
        }
    }
    out.extend((!crc).to_be_bytes())
}
impl Canvas for Image {
    fn rect(&mut self, [x, y]: Point, w: i64, h: i64, c: Color) {
        let left = x.clamp(0, i64::from(self.w)) as usize;
        let right = x.saturating_add(w).clamp(0, i64::from(self.w)) as usize;
        if right <= left {
            return;
        }
        for j in y.max(0)..y.saturating_add(h).min(i64::from(self.h)) {
            let off = j as usize * self.w as usize;
            self.pixels[off + left..off + right].fill([c[0], c[1], c[2], 255])
        }
    }
    fn text(&mut self, [x, y]: Point, s: &str, k: i64, c: Color) {
        for (i, ch) in (0i64..).zip(s.chars()) {
            for (j, row) in (0i64..).zip(overlay::glyph(ch)) {
                for col in 0..5 {
                    if row & (16 >> col) != 0 {
                        self.rect(
                            [x + (i * i64::from(overlay::ADVANCE) + col) * k, y + (6 - j) * k],
                            k,
                            k,
                            c,
                        )
                    }
                }
            }
        }
    }
}

struct Mask<'a> {
    v: &'a View,
    p: &'a Pass,
    bits: Vec<u8>,
    used: BTreeSet<Layer>,
}
impl Mask<'_> {
    fn add(&mut self, b: DisplayBlock<'_>) -> Result<()> {
        let Payload::Tile { origin: [x0, y0], width, height, step: 1, plane, encoding, mut data } =
            b.payload
        else {
            return Err(bad("expected step 1 coverage"));
        };
        let (flag, horizontal) = match plane {
            Plane::Interior if self.p.fill.is_some() && self.p.opacity > 0. => (1, false),
            Plane::Top | Plane::Bottom if self.p.frame.is_some() => (2, true),
            Plane::Right | Plane::Left if self.p.frame.is_some() => (2, false),
            Plane::CrossHorizontal if self.p.cross.is_some() => (4, true),
            Plane::CrossVertical if self.p.cross.is_some() => (4, false),
            _ => return Ok(()),
        };
        let w = u32::from(width);
        let h = u32::from(height);
        let p = self.p;
        let v = self.v;
        let mut used = false;
        let [dx, dy] = v.phase(if flag == 1 {
            [p.rows[0].len() as u32 * v.k, p.rows.len() as u32 * v.k]
        } else {
            [p.dash.len() as u32 * p.period(v.k); 2]
        });
        let mut put = |i: u32| {
            let x = x0 as u32 + i % w;
            let y = y0 as u32 + h - 1 - i / w;
            if x >= v.plot || y >= v.h {
                return;
            }
            let ink = if flag == 1 {
                overlay::dot(p, v.k, x + dx, y + dy)
            } else {
                let a = if horizontal { x + dx } else { y + dy };
                p.dash[(a / p.period(v.k)) as usize % p.dash.len()] == b'*'
            };
            if ink {
                self.bits[y as usize * v.w as usize + x as usize] |= flag;
                used = true
            }
        };
        match encoding {
            Encoding::Full => (0..w * h).for_each(put),
            Encoding::Raw => {
                for (i, &byte) in data.iter().enumerate() {
                    let mut bits = byte;
                    while bits != 0 {
                        put(i as u32 * 8 + bits.trailing_zeros());
                        bits &= bits - 1
                    }
                }
            }
            Encoding::Runs => {
                let mut start = 0;
                while !data.is_empty() {
                    start += scene::var(&mut data) as u32;
                    let end = start + scene::var(&mut data) as u32;
                    (start..end).for_each(&mut put);
                    start = end
                }
            }
        }
        if used {
            self.used.insert(b.layer);
        }
        Ok(())
    }
    fn packet(&mut self, layer: LayerResult) -> Result<()> {
        let LayerOutcome::Ready { lldb, step: 1, bitmap: true } = layer.outcome else {
            return Err(bad(format!(
                "exact coverage unavailable for {} ({:?}); narrow --bbox or use --depth",
                ldstr(layer.layer),
                layer.diagnostics.reduce_reason
            )));
        };
        let mut data = lldb.as_slice();
        while !data.is_empty() {
            let len = |i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            let n = len(0);
            let m = len(4);
            let start = 8 + n.next_multiple_of(8);
            if m > 0 {
                self.add(DisplayBlock::decode(&data[start..start + m], MEMORY).map_err(err)?)?
            }
            data = &data[start + m.next_multiple_of(8)..]
        }
        Ok(())
    }
    fn draw(&mut self, img: &mut Image) {
        for (i, mask) in self.bits.iter_mut().enumerate() {
            if *mask == 0 {
                continue;
            }
            if *mask & 4 != 0 {
                img.blend(i, self.p.cross.unwrap(), 1.)
            } else if *mask & 2 != 0 {
                img.blend(i, self.p.frame.unwrap(), 1.)
            } else {
                img.blend(i, self.p.fill.unwrap(), self.p.opacity)
            }
            *mask = 0;
        }
    }
    fn scoped(&mut self, g: &Geometry, view: Viewport) -> Result<()> {
        use laylark_raster::{Raster, Shape as R, Spec};
        let b = budget()?;
        for (&(layer, _, _, _), group) in &g.groups {
            if !self.p.layers.contains(&layer) {
                continue;
            }
            for y in (0..self.v.h).step_by(4096) {
                for x in (0..self.v.plot).step_by(4096) {
                    let spec = Spec {
                        revision: 1,
                        view: 1,
                        layer,
                        group: 0,
                        origin: [x.cast_signed(), y.cast_signed()],
                        width: (self.v.plot - x).min(4096) as u16,
                        height: (self.v.h - y).min(4096) as u16,
                        step: 1,
                        planes: ALL_PLANES,
                        k: view.grid.cross_width,
                        cross_width: view.grid.cross_width,
                    };
                    let mut r = Raster::new(&b, spec, u64::MAX).map_err(err)?;
                    for &tr in &group.instances {
                        let pt = |p| tr.device(p, self.v);
                        for item in &group.items {
                            let shape = match *item {
                                Shape::Rect(a, b, whole) => {
                                    let (a, b) = (pt(a)?, pt(b)?);
                                    let min = std::array::from_fn(|i| a[i].min(b[i]));
                                    let max = std::array::from_fn(|i| a[i].max(b[i]));
                                    if whole { R::Rect(min, max) } else { R::FillRect(min, max) }
                                }
                                Shape::Edge(a, b) => {
                                    if tr.rot.reflected() {
                                        R::Edge(pt(b)?, pt(a)?)
                                    } else {
                                        R::Edge(pt(a)?, pt(b)?)
                                    }
                                }
                                Shape::Tri([a, b, c]) => R::Triangle([pt(a)?, pt(b)?, pt(c)?]),
                                Shape::Text(..) => continue,
                            };
                            r.paint(shape).map_err(err)?;
                        }
                    }
                    let tile = r.finish().map_err(err)?;
                    for plane in [
                        Plane::Interior,
                        Plane::Top,
                        Plane::Bottom,
                        Plane::Left,
                        Plane::Right,
                        Plane::CrossHorizontal,
                        Plane::CrossVertical,
                    ] {
                        self.add(DisplayBlock {
                            revision: 1,
                            view: 1,
                            group: 0,
                            layer,
                            payload: Payload::Tile {
                                origin: spec.origin,
                                width: spec.width,
                                height: spec.height,
                                step: 1,
                                plane,
                                encoding: Encoding::Raw,
                                data: tile.plane(plane).map_err(err)?,
                            },
                        })?;
                    }
                }
            }
        }
        Ok(())
    }
}
pub(super) fn draw(
    s: &mut impl Source,
    v: &View,
    o: &RenderOptions,
    styles: &Styles,
    g: &Geometry,
    standard: bool,
) -> Result<(Vec<u8>, u32)> {
    let n = v.w as usize * v.h as usize;
    let mut img =
        Image { w: v.w, h: v.h, pixels: vec![v.bg.map_or([0; 4], |[r, g, b]| [r, g, b, 255]); n] };
    overlay::grid(&mut img, v, o)?;
    let mut bits = vec![0; n];
    let mut used = BTreeSet::new();
    for p in &styles.passes {
        let mut mask = Mask { p, v, bits, used };
        let mut view = v.viewport;
        // Coverage bands are one grid style pixel wide. Pattern and dash sampling
        // use the original DPR separately in the compositor.
        view.grid.cross_width = v.k * p.width;
        view.grid.dpr.num = i64::from(view.grid.cross_width);
        if standard {
            let mut jobs = vec![];
            for &layer in &p.layers {
                for y in (0..v.h).step_by(1024) {
                    for x in (0..v.plot).step_by(1024) {
                        let covered_box = Bounds {
                            min: [x, y].map(i64::from),
                            max: [(x + 1024).min(v.plot), (y + 1024).min(v.h)].map(i64::from),
                        };
                        jobs.push(LayerJob {
                            layer,
                            covered_box,
                            bitmap: true,
                            prefer_vectors: false,
                            whole_scope: false,
                            focus_box: None,
                            streamed_only: false,
                            preview_step: Some(1),
                        });
                    }
                }
            }
            let mut result = Ok(());
            s.parallel(view, &jobs, o.workers, |l| {
                if result.is_ok() {
                    result = mask.packet(l)
                }
            })?;
            result?;
        } else {
            mask.scoped(g, view)?
        }
        mask.draw(&mut img);
        bits = mask.bits;
        used = mask.used;
    }
    drop(bits);
    let required = overlay::finish(&mut img, v, o, styles, g, used)?;
    Ok((img.encode(o.compression), required))
}
