//! End-to-end pixel-for-pixel parity test between `laylark-serve` (`DirectLayerEngine`)
//! and `laylark-wasm` (`op: "render_rgba"` + `op: "viewport_texts"`).
#![cfg(not(target_arch = "wasm32"))]
#![allow(unsafe_code, clippy::float_arithmetic, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use laylark_raster::Budget;
use laylark_record::{Bounds, Layer, sidecar::Json};
use laylark_serve::{
    CellDisplay, CellFrameStyle, Design, DesignOptions, EngineMode, Fill, GdsDesign, ObjectFilter,
    Ratio, ResolvedPass, RgbaEngines, RgbaPatch, RgbaRenderRequest, RgbaStage, StyleSnapshot,
    ViewportTextRequest,
};
use laylark_view::budget::Usage;
use std::{
    fs,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "laylark-wasm-parity-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct WasmSession(u32);
impl WasmSession {
    fn new() -> Self {
        let id = laylark_wasm::ll_session_new(0);
        assert_ne!(id, 0);
        let s = Self(id);
        let open = r#"{"op":"open","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{"connectivity":false,"assertions":false,"check_full":false},"viewport":{"op":"view","device_box":["0","0","1024","768"],"credit":"16777216","grid":{"center":[{"num":"0","den":1},{"num":"0","den":1}],"dbu_per_pixel":{"num":"1","den":1},"dpr":{"num":"1","den":1},"offset":[0,0],"cross_width":1,"halo":false}}}"#;
        let (code, _, _) = s.request(open, &[]);
        assert_eq!(code, 0);
        s
    }

    fn read_outputs(&self) -> (String, Vec<u8>) {
        // SAFETY: `laylark_wasm` returns valid instance-owned pointers for the completed call.
        let text = unsafe {
            let ptr = laylark_wasm::ll_result_ptr() as *const u8;
            let len = laylark_wasm::ll_result_len();
            if len == 0 {
                String::new()
            } else {
                String::from_utf8(std::slice::from_raw_parts(ptr, len).to_vec()).unwrap()
            }
        };
        let bin = unsafe {
            let ptr = laylark_wasm::ll_binary_ptr() as *const u8;
            let len = laylark_wasm::ll_binary_len();
            if len == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(ptr, len).to_vec()
            }
        };
        (text, bin)
    }

    fn request(&self, json: &str, bin: &[u8]) -> (u32, String, Vec<u8>) {
        let jlen = u32::try_from(json.len()).unwrap();
        let blen = u32::try_from(bin.len()).unwrap();
        let jptr = laylark_wasm::ll_alloc(jlen);
        assert_ne!(jptr, 0);
        // SAFETY: `jptr` is a live `ll_alloc(jlen)` slot owned exclusively until `ll_dealloc`.
        unsafe {
            std::ptr::copy_nonoverlapping(json.as_ptr(), jptr as *mut u8, json.len());
        }
        let bptr = if blen == 0 {
            0
        } else {
            let p = laylark_wasm::ll_alloc(blen);
            assert_ne!(p, 0);
            // SAFETY: `p` is a live `ll_alloc(blen)` slot owned exclusively until `ll_dealloc`.
            unsafe {
                std::ptr::copy_nonoverlapping(bin.as_ptr(), p as *mut u8, bin.len());
            }
            p
        };
        let code = laylark_wasm::ll_request(self.0, jptr, jlen, bptr, blen);
        let (text, out_bin) = self.read_outputs();
        assert_eq!(laylark_wasm::ll_dealloc(jptr, jlen), 0);
        if blen != 0 {
            assert_eq!(laylark_wasm::ll_dealloc(bptr, blen), 0);
        }
        (code, text, out_bin)
    }

    fn poll(&self) -> (u32, String, Vec<u8>) {
        let code = laylark_wasm::ll_poll(self.0);
        let (text, out_bin) = self.read_outputs();
        (code, text, out_bin)
    }

    fn drain_product(&self, first_text: String, first_bin: Vec<u8>, kind: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut text, mut bin) = (first_text, first_bin);
        loop {
            let j = Json::parse(&text).unwrap();
            let Json::Object(m) = &j else { panic!("{text}") };
            assert_eq!(m.get("op"), Some(&Json::String("product".into())));
            assert_eq!(m.get("kind"), Some(&Json::String(kind.into())), "{text}");
            out.extend_from_slice(&bin);
            if m.get("last") == Some(&Json::Bool(true)) {
                return out;
            }
            let (code, nt, nb) = self.poll();
            assert_eq!(code, 0);
            text = nt;
            bin = nb;
        }
    }

    fn render_rgba_image(&self, req_json: &str, w: usize, h: usize, y_origin: i32) -> (Vec<u8>, Json) {
        let (code, mut text, mut bin) = self.request(req_json, &[]);
        assert_eq!(code, 0, "render_rgba failed: {text}");
        let mut img = vec![0u8; w * h * 4];
        let mut covered = vec![0u32; h];
        loop {
            let j = Json::parse(&text).unwrap();
            let Json::Object(m) = &j else { panic!("{text}") };
            match m.get("op").and_then(|v| match v {
                Json::String(s) => Some(s.as_str()),
                _ => None,
            }) {
                Some("rgba_done") => {
                    assert!(covered.iter().all(|&c| c == 1), "every row must be covered once");
                    return (img, j);
                }
                Some("rgba_patch") => {
                    let Some(Json::Array(rect)) = m.get("rect") else { panic!() };
                    let y0: i32 = match &rect[1] {
                        Json::Number(s) => s.parse().unwrap(),
                        _ => panic!(),
                    };
                    let y1: i32 = match &rect[3] {
                        Json::Number(s) => s.parse().unwrap(),
                        _ => panic!(),
                    };
                    let start = (y0 - y_origin) as usize;
                    let end = (y1 - y_origin) as usize;
                    assert_eq!(bin.len(), (end - start) * w * 4);
                    img[start * w * 4..end * w * 4].copy_from_slice(&bin);
                    for row in &mut covered[start..end] {
                        *row += 1;
                    }
                    let (pcode, nt, nb) = self.poll();
                    assert_eq!(pcode, 0);
                    text = nt;
                    bin = nb;
                }
                other => panic!("unexpected op {other:?}: {text}"),
            }
        }
    }
}
impl Drop for WasmSession {
    fn drop(&mut self) {
        let _ = laylark_wasm::ll_session_drop(self.0);
    }
}

fn lut(c: [u8; 3], a: f64) -> Fill {
    Fill::new(c, a.to_bits(), |src, dst| {
        (a * f64::from(src) + (1.0 - a) * f64::from(dst)).round() as u8
    })
}

fn render_serve_direct(
    snap: laylark_serve::RgbaSnapshot,
    req: &RgbaRenderRequest,
) -> Vec<u8> {
    let [w, h] = req.dimensions().unwrap();
    let engines = RgbaEngines::default();
    let cancel = AtomicBool::new(false);
    let image = Mutex::new(vec![0u8; w * h * 4]);
    let y0 = req.rect_rel_px[1];
    let publish = |patch: RgbaPatch<'_>| {
        if !patch.complete || patch.rgba.is_empty() {
            return;
        }
        let start = (patch.rect_rel_px[1] - y0) as usize;
        let end = (patch.rect_rel_px[3] - y0) as usize;
        let mut dst = image.lock().unwrap();
        for (i, px) in patch.rgba.iter().enumerate() {
            let off = (start * w + i) * 4;
            dst[off..off + 4].copy_from_slice(px);
        }
        assert_eq!(patch.rgba.len(), (end - start) * w);
    };
    let summary = snap(&engines, req, 128 << 20, 4, &cancel, &publish).unwrap();
    assert!(!summary.cancelled && !summary.unsupported);
    assert_eq!(summary.active_engine, "direct");
    image.into_inner().unwrap()
}

fn rec(kind: u8, ty: u8, data: &[u8]) -> Vec<u8> {
    let len = u16::try_from(4 + data.len()).unwrap();
    [&len.to_be_bytes()[..], &[kind, ty], data].concat()
}

fn xy_rec(pts: &[i32]) -> Vec<u8> {
    let bytes: Vec<u8> = pts.iter().flat_map(|n| n.to_be_bytes()).collect();
    rec(16, 3, &bytes)
}

fn str_rec(kind: u8, s: &[u8]) -> Vec<u8> {
    let mut d = s.to_vec();
    if d.len() % 2 == 1 {
        d.push(0);
    }
    rec(kind, 6, &d)
}

fn cell_rec(name: &[u8], body: Vec<u8>) -> Vec<u8> {
    [rec(5, 2, &[0; 24]), str_rec(6, name), body, rec(7, 0, &[])].concat()
}

fn build_gds_fixture() -> Vec<u8> {
    // Include an external blob > PAGE_SIZE (300 KiB via PROPATTR/PROPVALUE) on layer (2, 0),
    // a stroked PATH on (3, 0), a box on (1, 0), and an AREF of child SUB.
    let mut big_poly = Vec::new();
    big_poly.extend(rec(8, 0, &[]));
    big_poly.extend(rec(13, 2, &2u16.to_be_bytes()));
    big_poly.extend(rec(14, 2, &0u16.to_be_bytes()));
    big_poly.extend(xy_rec(&[12, 14, 72, 14, 72, 92, 12, 92, 12, 14]));
    for prop in 1..=5u8 {
        big_poly.extend(rec(43, 2, &[0, prop]));
        big_poly.extend(rec(44, 6, &vec![b'A'; 60_000]));
    }
    big_poly.extend(rec(17, 0, &[]));

    let l1_rect = [
        rec(8, 0, &[]),
        rec(13, 2, &1u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        xy_rec(&[-10, -10, 120, -10, 120, 140, -10, 140, -10, -10]),
        rec(17, 0, &[]),
    ]
    .concat();
    let l3_path = [
        rec(9, 0, &[]),
        rec(13, 2, &3u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        rec(15, 3, &6i32.to_be_bytes()),
        xy_rec(&[5, 30, 100, 30, 100, 110]),
        rec(17, 0, &[]),
    ]
    .concat();
    let sub_rect = [
        rec(8, 0, &[]),
        rec(13, 2, &4u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        xy_rec(&[0, 0, 14, 0, 14, 10, 0, 10, 0, 0]),
        rec(17, 0, &[]),
    ]
    .concat();
    let sub_text = [
        rec(12, 0, &[]),
        rec(13, 2, &4u16.to_be_bytes()),
        rec(22, 2, &0u16.to_be_bytes()),
        xy_rec(&[4, 4]),
        str_rec(25, b"M4_LBL"),
        rec(17, 0, &[]),
    ]
    .concat();
    let aref_sub = [
        rec(11, 0, &[]),
        str_rec(18, b"SUB"),
        rec(19, 2, &[0, 3, 0, 2]),
        xy_rec(&[20, 20, 80, 20, 20, 70]),
        rec(17, 0, &[]),
    ]
    .concat();
    [
        rec(0, 2, &600u16.to_be_bytes()),
        rec(1, 2, &[0; 24]),
        str_rec(2, b"PARITY"),
        rec(
            3,
            5,
            &[
                0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0,
                0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x53,
            ],
        ),
        cell_rec(b"SUB", [sub_rect, sub_text].concat()),
        cell_rec(b"TOP", [l1_rect, big_poly, l3_path, aref_sub].concat()),
        rec(4, 0, &[]),
    ]
    .concat()
}

#[test]
fn wasm_and_serve_direct_are_pixel_for_pixel_identical() {
    // 1. Standalone GDS (including > 128 KiB external blob, paths, AREF, Display Filter, cell frames).
    {
        let dir = TempDir::new("gds");
        let gds = build_gds_fixture();
        let gds_path = dir.0.join("parity.gds");
        fs::write(&gds_path, &gds).unwrap();

        let budget = Budget::new(Usage { limit: 128 << 20, ..Default::default() }, None).unwrap();
        let design = GdsDesign::open(&budget, gds_path).unwrap();

        let wasm = WasmSession::new();
        let (code, text, bin) =
            wasm.request(r#"{"op":"record_gds","name":"parity.gds","revision":"1"}"#, &gds);
        assert_eq!(code, 0, "{text}");
        let _ = wasm.drain_product(text, bin, "record");

        let passes_serve = vec![
            ResolvedPass {
                layers: vec![Layer(1, 0)],
                fill: Some(lut([180, 40, 40], 1.0)),
                frame: Some([255, 220, 180]),
                cross: Some([90, 90, 90]),
                text: None,
                pattern: vec![vec![true, false, true], vec![false, true, false]],
                dash: vec![true, true, false],
                dash_scale: true,
                width: 2,
            },
            ResolvedPass {
                layers: vec![Layer(2, 0), Layer(3, 0)],
                fill: Some(lut([40, 190, 80], 0.55)),
                frame: Some([20, 100, 40]),
                cross: None,
                text: None,
                pattern: vec![],
                dash: vec![],
                dash_scale: false,
                width: 1,
            },
            ResolvedPass {
                layers: vec![Layer(4, 0)],
                fill: Some(lut([50, 90, 230], 0.75)),
                frame: Some([240, 240, 60]),
                cross: None,
                text: None,
                pattern: vec![],
                dash: vec![],
                dash_scale: false,
                width: 1,
            },
        ];

        for (tag, cells_mode, cells_wire, precision) in [
            ("full-p0", CellDisplay::Full, "full", 0u8),
            ("frame-p2", CellDisplay::Frame, "frame", 2u8),
            ("hide-p254", CellDisplay::Hide, "hide", 254u8),
        ] {
            let req = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "gds-parity".into(),
                token: 42,
                attempt: 1,
                dbu_per_px: Ratio { num: 1, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [-16, -16, 136, 148],
                ks: 2,
                precision_px: precision,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Direct,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter {
                    shapes: true,
                    text: true,
                    pins: true,
                    cells: cells_mode,
                    external_gds: CellDisplay::Full,
                },
                style: StyleSnapshot {
                    style_revision: 1,
                    background: [15, 23, 42],
                    draw_text_origins: false,
                    passes: passes_serve.clone(),
                    cell_frames: Some(CellFrameStyle {
                        cell_stroke: [8, 121, 98],
                        cell_fill: Some(lut([8, 121, 98], 0.25)),
                        ext_stroke: [180, 83, 9],
                        ext_fill: None,
                        dash: Vec::new(),
                        visible_layers: vec![Layer(1, 0), Layer(2, 0), Layer(3, 0), Layer(4, 0)],
                    }),
                    ..Default::default()
                },
            };
            let serve_px = render_serve_direct(design.rgba_snapshot(), &req);
            let req_json = format!(
                r#"{{
                    "op":"render_rgba",
                    "root":null,"maxDepth":null,"generation":"gds-parity","token":42,"attempt":1,
                    "dbuPerPx":[1,1],"anchorDbu":[0,0],"anchorWorldPx":["0","0"],
                    "rectRelPx":[-16,-16,136,148],"ks":2,"precisionPx":{precision},
                    "engineMode":"direct","stage":"center","styleRevision":1,
                    "background":[15,23,42],
                    "objectFilter":{{"shapes":true,"text":true,"pins":true,"cells":"{cells_wire}","externalGds":"full"}},
                    "cellFrames":{{"cellStroke":[8,121,98],"cellFill":[8,121,98],"cellFillOpacity":0.25,"extStroke":[180,83,9],"extFill":null,"extFillOpacity":0.0,"dash":[],"visibleLayers":[[1,0],[2,0],[3,0],[4,0]]}},
                    "passes":[
                        {{"layers":[[1,0]],"fill":[180,40,40],"frame":[255,220,180],"cross":[90,90,90],"text":null,"pattern":["*.*",".*."],"dash":"**." ,"dashScale":true,"width":2,"opacity":1.0}},
                        {{"layers":[[2,0],[3,0]],"fill":[40,190,80],"frame":[20,100,40],"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":0.55}},
                        {{"layers":[[4,0]],"fill":[50,90,230],"frame":[240,240,60],"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":0.75}}
                    ]
                }}"#
            );
            let (wasm_px, _) = wasm.render_rgba_image(&req_json, 152, 164, -16);
            assert_eq!(wasm_px, serve_px, "GDS pixel parity mismatch for {tag}");
        }

        // Verify viewport_texts parity between serve and wasm on the same GDS.
        let vt_serve = design.text_snapshot()(
            &ViewportTextRequest {
                root: None,
                max_depth: None,
                window: Bounds { min: [-100, -100], max: [200, 200] },
                layers: vec![Layer(4, 0)],
                object_filter: ObjectFilter::default(),
                limit: 100,
                min_height_dbu: None,
                default_text_height_dbu: None,
                fixed_px_layers: Vec::new(),
                layer_default_height_dbu: Vec::new(),
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let (code, text, bin) = wasm.request(
            r#"{"op":"viewport_texts","root":null,"maxDepth":null,"window":["-100","-100","200","200"],"layers":[[4,0]],"limit":100}"#,
            &[],
        );
        assert_eq!(code, 0, "{text}");
        let vt_bytes = wasm.drain_product(text, bin, "viewport_texts");
        let vt_wasm = Json::parse(std::str::from_utf8(&vt_bytes).unwrap()).unwrap();
        let Json::Object(vtm) = &vt_wasm else { panic!() };
        let Some(Json::Array(items)) = vtm.get("items") else { panic!() };
        assert_eq!(items.len(), vt_serve.items.len());
        assert_eq!(items.len(), 6); // 3x2 AREF
    }

    // 2. Generated .lyk workspace with pins + Virtual Flatten + multi-layer composition.
    {
        let lyk = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = um
    grid = um
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (30, 20)), layer=M1)
    place(pin("VDD", layer=M1, shape=box((4, 4), (12, 12)), label_pos=(8, 8)))
    place(text((15, 10), "LEAF_TXT"), layer=M2)
@cell(name="host", tech=T)
def host():
    place(leaf(), x=10, y=10, flatten=True)
    place(leaf(), x=60, y=20)
    place(box((0, 70), (110, 130)), layer=M2)
@entry(tech=T, dbu=um, grid=um)
def main():
    place(host())
"#;
        let dir = TempDir::new("lyk");
        let main_path = dir.0.join("main.lyk");
        fs::write(&main_path, lyk).unwrap();
        let budget = Budget::new(Usage { limit: 128 << 20, ..Default::default() }, None).unwrap();
        let mut design = Design::open(&budget, main_path, DesignOptions::default()).unwrap();

        let wasm = WasmSession::new();
        let rec_json = format!(
            r#"{{"op":"record","entry_file":"main.lyk","files":[{{"path":"main.lyk","length":{}}}],"revision":"1","cache":true}}"#,
            lyk.len()
        );
        let (code, text, bin) = wasm.request(&rec_json, lyk.as_bytes());
        assert_eq!(code, 0, "{text}");
        let _ = wasm.drain_product(text, bin, "record");

        for (tag, shapes, pins, cells_mode, cells_wire) in [
            ("lyk-all", true, true, CellDisplay::Full, "full"),
            ("lyk-no-pins", true, false, CellDisplay::Full, "full"),
            ("lyk-only-pins", false, true, CellDisplay::Full, "full"),
            ("lyk-cells-frame", true, true, CellDisplay::Frame, "frame"),
        ] {
            let req = RgbaRenderRequest {
                root: None,
                max_depth: None,
                generation: "lyk-parity".into(),
                token: 99,
                attempt: 1,
                dbu_per_px: Ratio { num: 1, den: 1 },
                anchor_dbu: [0, 0],
                anchor_world_px: [0, 0],
                rect_rel_px: [-8, -8, 128, 144],
                ks: 1,
                precision_px: 0,
                stage: RgbaStage::Center,
                engine_mode: EngineMode::Direct,
                exact_strict: false,
                viewport_override: None,
                object_filter: ObjectFilter {
                    shapes,
                    text: true,
                    pins,
                    cells: cells_mode,
                    external_gds: CellDisplay::Full,
                },
                style: StyleSnapshot {
                    style_revision: 1,
                    background: [12, 16, 24],
                    draw_text_origins: false,
                    passes: vec![
                        ResolvedPass {
                            layers: vec![Layer(1, 0)],
                            fill: Some(lut([210, 60, 40], 0.8)),
                            frame: Some([255, 200, 120]),
                            cross: None,
                            text: None,
                            pattern: vec![],
                            dash: vec![],
                            dash_scale: false,
                            width: 1,
                        },
                        ResolvedPass {
                            layers: vec![Layer(2, 0)],
                            fill: Some(lut([40, 140, 230], 0.5)),
                            frame: Some([120, 220, 255]),
                            cross: None,
                            text: None,
                            pattern: vec![vec![true, false], vec![false, true]],
                            dash: vec![],
                            dash_scale: false,
                            width: 1,
                        },
                    ],
                    cell_frames: None,
                    ..Default::default()
                },
            };
            let serve_px = render_serve_direct(design.rgba_snapshot().unwrap(), &req);
            let req_json = format!(
                r#"{{
                    "op":"render_rgba",
                    "root":null,"maxDepth":null,"generation":"lyk-parity","token":99,"attempt":1,
                    "dbuPerPx":[1,1],"anchorDbu":[0,0],"anchorWorldPx":["0","0"],
                    "rectRelPx":[-8,-8,128,144],"ks":1,"precisionPx":0,
                    "engineMode":"direct","stage":"center","styleRevision":1,
                    "background":[12,16,24],
                    "objectFilter":{{"shapes":{shapes},"text":true,"pins":{pins},"cells":"{cells_wire}","externalGds":"full"}},
                    "passes":[
                        {{"layers":[[1,0]],"fill":[210,60,40],"frame":[255,200,120],"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":0.8}},
                        {{"layers":[[2,0]],"fill":[40,140,230],"frame":[120,220,255],"cross":null,"text":null,"pattern":["*.",".*"],"dash":"","dashScale":false,"width":1,"opacity":0.5}}
                    ]
                }}"#
            );
            let (wasm_px, _) = wasm.render_rgba_image(&req_json, 136, 152, -8);
            assert_eq!(wasm_px, serve_px, "LYK pixel parity mismatch for {tag}");
        }

        // Verify viewport_texts pins filtering parity on .lyk (with Virtual Flatten!).
        let vt_serve = design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                root: None,
                max_depth: None,
                window: Bounds { min: [-100, -100], max: [200, 200] },
                layers: vec![Layer(1, 0), Layer(2, 0)],
                object_filter: ObjectFilter {
                    shapes: true,
                    text: true,
                    pins: false,
                    cells: CellDisplay::Full,
                    external_gds: CellDisplay::Full,
                },
                limit: 100,
                min_height_dbu: None,
                default_text_height_dbu: None,
                fixed_px_layers: Vec::new(),
                layer_default_height_dbu: Vec::new(),
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let (code, text, bin) = wasm.request(
            r#"{"op":"viewport_texts","root":null,"maxDepth":null,"window":["-100","-100","200","200"],"layers":[[1,0],[2,0]],"objectFilter":{"shapes":true,"text":true,"pins":false,"cells":"full","externalGds":"full"},"limit":100}"#,
            &[],
        );
        assert_eq!(code, 0, "{text}");
        let vt_bytes = wasm.drain_product(text, bin, "viewport_texts");
        let vt_wasm = Json::parse(std::str::from_utf8(&vt_bytes).unwrap()).unwrap();
        let Json::Object(vtm) = &vt_wasm else { panic!() };
        let Some(Json::Array(items)) = vtm.get("items") else { panic!() };
        assert_eq!(items.len(), vt_serve.items.len());
        // Both VF-flattened LEAF_TXT and placed LEAF_TXT survive, while pin VDD labels are filtered out.
        assert_eq!(items.len(), 2);
        for item in items {
            let Json::Object(im) = item else { panic!() };
            assert_eq!(im.get("text"), Some(&Json::String("LEAF_TXT".into())));
        }
    }
}
