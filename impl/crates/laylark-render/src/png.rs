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
    fn blend_over(&mut self, i: usize, src: [u8; 4]) {
        if src[3] == 0 {
            return;
        }
        if src[3] == 255 {
            self.pixels[i] = src;
            return;
        }
        self.blend(i, [src[0], src[1], src[2]], f64::from(src[3]) / 255.);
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
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(data);
    let mut crc = !0u32;
    for &b in kind.iter().chain(data) {
        crc = (crc >> 8) ^ CRC32_TABLE[((crc ^ u32::from(b)) & 0xff) as usize];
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
fn resolve_v2_passes(passes: &[Pass]) -> Vec<laylark_serve::ResolvedPass> {
    passes
        .iter()
        .map(|p| {
            let fill = p.fill.filter(|_| p.opacity > 0.).map(|rgb| {
                let a = p.opacity;
                laylark_serve::Fill::new(rgb, a.to_bits(), move |src, dst| {
                    if a >= 1. {
                        src
                    } else {
                        (a * f64::from(src) + (1. - a) * f64::from(dst)).round() as u8
                    }
                })
            });
            let solid_pattern = p.rows.len() == 1 && p.rows[0] == b"*";
            let pattern = if solid_pattern {
                Vec::new()
            } else {
                p.rows.iter().map(|row| row.iter().map(|&b| b == b'*').collect()).collect()
            };
            let dash = if p.dash == b"*" {
                Vec::new()
            } else {
                p.dash.iter().map(|&b| b == b'*').collect()
            };
            laylark_serve::ResolvedPass {
                layers: p.layers.clone(),
                fill,
                frame: p.frame,
                cross: p.cross,
                text: None,
                pattern,
                dash,
                dash_scale: p.dash_scale,
                width: p.width as u16,
            }
        })
        .collect()
}

fn draw_v2_direct(
    s: &mut impl Source,
    root: u32,
    v: &View,
    o: &RenderOptions,
    styles: &Styles,
    img: &mut Image,
) -> Result<BTreeSet<Layer>> {
    use laylark_serve::{
        EngineMode, ObjectFilter, RgbaEngines, RgbaRenderRequest, RgbaStage, StyleSnapshot,
    };
    use std::sync::Mutex;

    let transparent_bg = o.overlays.grid || v.bg.is_none();
    let style = StyleSnapshot {
        style_revision: 1,
        background: v.bg.unwrap_or([0; 3]),
        passes: resolve_v2_passes(&styles.passes),
        draw_text_origins: false,
        cell_frames: None,
        transparent_bg,
        suppress_vertices: true,
    };
    let anchor_world_px = v.world_origin(&styles.passes);
    let anchor_dbu = [v.viewport.grid.center[0].num / 2, v.viewport.grid.center[1].num / 2];
    let engines = RgbaEngines::default();
    let mut used = BTreeSet::new();

    // V2 request contract supports up to 8192x8192 and 48M pixels per call;
    // tile larger exports cleanly into 4096x4096 blocks.
    let need_tile =
        v.plot > 8192 || v.h > 8192 || u64::from(v.plot) * u64::from(v.h) > (48u64 << 20);
    let step_x = if need_tile { 4096 } else { v.plot.max(1) };
    let step_y = if need_tile { 4096 } else { v.h.max(1) };

    let mut token = 1u64;
    for y0 in (0..v.h).step_by(step_y as usize) {
        let y1 = (y0 + step_y).min(v.h);
        for x0 in (0..v.plot).step_by(step_x as usize) {
            let x1 = (x0 + step_x).min(v.plot);
            let req = RgbaRenderRequest {
                root: Some(root),
                max_depth: None,
                generation: "render".into(),
                token,
                attempt: 1,
                dbu_per_px: v.viewport.grid.dbu_per_pixel,
                anchor_dbu,
                anchor_world_px,
                rect_rel_px: [
                    x0.cast_signed(),
                    y0.cast_signed(),
                    x1.cast_signed(),
                    y1.cast_signed(),
                ],
                ks: v.k,
                precision_px: o.precision.precision_px(),
                stage: RgbaStage::Surround,
                engine_mode: EngineMode::Direct,
                exact_strict: o.precision.is_exact(),
                viewport_override: Some(v.viewport),
                object_filter: ObjectFilter::default(),
                style: style.clone(),
            };
            token += 1;
            let dst = Mutex::new(&mut *img);
            let summary = s.render_v2_rgba(&engines, &req, o.workers, &|patch| {
                if !patch.complete || patch.rgba.is_empty() {
                    return;
                }
                let [rx0, ry0, rx1, ry1] = patch.rect_rel_px;
                let bw = (rx1 - rx0) as usize;
                let bh = (ry1 - ry0) as usize;
                let mut img = dst.lock().unwrap();
                let img_w = img.w as usize;
                for row in 0..bh {
                    let src_off = row * bw;
                    let dst_off = (ry0 as usize + row) * img_w + rx0 as usize;
                    let src_row = &patch.rgba[src_off..src_off + bw];
                    if o.overlays.grid {
                        for (dx, &px) in src_row.iter().enumerate() {
                            img.blend_over(dst_off + dx, px);
                        }
                    } else if v.bg.is_none() {
                        img.pixels[dst_off..dst_off + bw].copy_from_slice(src_row);
                    } else {
                        for (d, &[r, g, b, _]) in
                            img.pixels[dst_off..dst_off + bw].iter_mut().zip(src_row)
                        {
                            *d = [r, g, b, 255];
                        }
                    }
                }
            })?;
            if summary.unsupported {
                return Err(bad(
                    "V2 PNG rendering unavailable: unsupported non-D4 or fractional transform",
                ));
            }
            if !summary.degraded_layers.is_empty() {
                let layers = summary
                    .degraded_layers
                    .iter()
                    .map(|&ld| ldstr(ld))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(io::Error::other(format!(
                    "V2 PNG rendering degraded or exceeded limits on layers: {layers}"
                )));
            }
            used.extend(summary.drawn_layers);
        }
    }
    Ok(used)
}

fn query_v2_labels(
    s: &mut impl Source,
    root: u32,
    v: &View,
    o: &RenderOptions,
    styles: &Styles,
) -> Result<Vec<laylark_serve::ViewportTextItem>> {
    let layers: Vec<Layer> =
        styles.layers.iter().filter(|l| l.visible && l.text.is_some()).map(|l| l.ld).collect();
    if layers.is_empty() {
        return Ok(Vec::new());
    }
    let pad =
        (v.viewport.grid.dbu_per_pixel.num / i64::from(v.viewport.grid.dbu_per_pixel.den)).max(1);
    let req = ViewportTextRequest {
        root: Some(root),
        max_depth: o.depth,
        window: Bounds {
            min: [v.bounds[0].saturating_sub(pad), v.bounds[1].saturating_sub(pad)],
            max: [v.bounds[2].saturating_add(pad), v.bounds[3].saturating_add(pad)],
        },
        layers,
        object_filter: laylark_serve::ObjectFilter::default(),
        limit: 4_000,
        min_height_dbu: None,
        default_text_height_dbu: None,
        fixed_px_layers: Vec::new(),
        layer_default_height_dbu: Vec::new(),
    };
    let mut items = s.viewport_texts(&req)?.items;
    items.sort_by_key(|item| item.layer);
    Ok(items)
}

pub(super) fn draw(
    s: &mut impl Source,
    root: u32,
    v: &View,
    o: &RenderOptions,
    styles: &Styles,
    g: &Geometry,
    use_v2: bool,
) -> Result<(Vec<u8>, u32)> {
    let n = v.w as usize * v.h as usize;
    let mut img =
        Image { w: v.w, h: v.h, pixels: vec![v.bg.map_or([0; 4], |[r, g, b]| [r, g, b, 255]); n] };
    overlay::grid(&mut img, v, o)?;
    let used = if use_v2 {
        draw_v2_direct(s, root, v, o, styles, &mut img)?
    } else {
        let mut bits = vec![0; n];
        let mut used = BTreeSet::new();
        for p in &styles.passes {
            let mut mask = Mask { p, v, bits, used };
            let mut view = v.viewport;
            // Coverage bands are one grid style pixel wide. Pattern and dash sampling
            // use the original DPR separately in the compositor.
            view.grid.cross_width = v.k * p.width;
            view.grid.dpr.num = i64::from(view.grid.cross_width);
            mask.scoped(g, view)?;
            mask.draw(&mut img);
            bits = mask.bits;
            used = mask.used;
        }
        used
    };
    let v2_labels = if use_v2 && o.overlays.labels {
        query_v2_labels(s, root, v, o, styles)?
    } else {
        Vec::new()
    };
    let required = overlay::finish(&mut img, v, o, styles, g, &v2_labels, used)?;
    Ok((img.encode(o.compression), required))
}
