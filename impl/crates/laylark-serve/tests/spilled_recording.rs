//! End-to-end integration tests for Wave V2.4-B `SpilledRecording`, lazy range
//! reads, bounded LRU page caching, Virtual Flatten compatibility, and fail-closed
//! disk ceiling cleanup.

#![cfg(not(target_arch = "wasm32"))]

use laylark_raster::{
    Budget,
    engine::{Engine, Progress},
};
use laylark_record::{Bounds, Layer, sidecar::Json};
use laylark_serve::{
    Design, DesignOptions, EngineMode, Fill, LayerJob, LayerOutcome, Ratio, ResolvedPass, Response,
    RgbaEngines, RgbaRenderRequest, RgbaStage, Scene, SpillConfig, StyleSnapshot,
};
use laylark_view::{
    budget::Usage,
    query::Ticket,
    session::{ALL_PLANES, Begin, Grid, Key, Offer, Scope, Stamp, Target, VECTOR_KINDS, Viewport},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir()
            .join(format!("laylark-v24b-serve-{tag}-{}-{n}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, content).unwrap();
        p
    }

    fn file_count(&self) -> usize {
        fs::read_dir(&self.0).unwrap().count()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn budget(limit: u64) -> Budget<'static> {
    Budget::new(Usage { limit, ..Default::default() }, None).unwrap()
}

fn offer() -> Offer {
    Offer {
        lldb_version: 1,
        vectors: VECTOR_KINDS,
        planes: ALL_PLANES,
        filter_groups: true,
        electrical: Default::default(),
    }
}

fn req_bytes(design: &mut Design<'_>, path: &str) -> Vec<u8> {
    match design.request(path, b"").unwrap() {
        Response::Data(b) => b.into_owned(),
        Response::Json(s) => s.into_bytes(),
    }
}

fn req_json(design: &mut Design<'_>, path: &str) -> String {
    match design.request(path, b"").unwrap() {
        Response::Json(s) => s,
        Response::Data(_) => panic!("expected json response for {path}"),
    }
}

fn make_viewport(cx: i64, cy: i64, dbu_per_px: i64) -> Viewport {
    let one = Ratio { num: 1, den: 1 };
    Viewport {
        device_box: Bounds { min: [0, 0], max: [256, 256] },
        credit: 256 << 20,
        grid: Grid {
            center: [Ratio { num: cx, den: 1 }, Ratio { num: cy, den: 1 }],
            dbu_per_pixel: Ratio { num: dbu_per_px, den: 1 },
            dpr: one,
            offset: [0, 0],
            cross_width: 1,
            halo: false,
        },
    }
}

fn render_viewport_vectors(
    design: &mut Design<'_>,
    b: &Budget<'_>,
    view: Viewport,
    layer: Layer,
    req_id: u64,
) -> Vec<u8> {
    let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
    let begin = Begin {
        key: Key { request: req_id, stamp: Stamp { revision: 1, view: 1 }, tx_id: req_id },
        expected: None,
        scope: Scope {
            layer,
            group: 0,
            target: Target::Vectors,
            step: 1,
            covered_box: view.device_box,
        },
    };
    let (plan, feed) = design.prepare(begin, view).unwrap();
    let mut run = engine.start(begin, plan).unwrap();
    loop {
        match run.advance(begin.key, feed).unwrap() {
            Progress::Pending | Progress::Retry(_) => {}
            Progress::Missing(need) => feed.supply(need).unwrap(),
            Progress::Ready(pub_out) => {
                let mut out = Vec::new();
                for msg in pub_out.messages() {
                    if let Some(bytes) = msg.binary() {
                        out.extend_from_slice(bytes);
                    }
                }
                return out;
            }
        }
    }
}

fn render_parallel(design: &mut Design<'_>, view: Viewport, layer: Layer) -> Vec<u8> {
    let job = LayerJob {
        layer,
        bitmap: false,
        prefer_vectors: true,
        whole_scope: false,
        preview_step: None,
        covered_box: view.device_box,
        focus_box: None,
        streamed_only: false,
    };
    let cancel = AtomicBool::new(false);
    let mut result = None;
    design
        .render_layers_parallel(view, &[job], 64 << 20, 2, &cancel, |r| {
            result = Some(r);
        })
        .unwrap();
    match result.unwrap().outcome {
        LayerOutcome::Ready { lldb, .. } => lldb,
        other => panic!("expected Ready layer outcome, got {other:?}"),
    }
}

fn render_rgba_bytes(
    design: &mut Design<'_>,
    anchor: [i64; 2],
    dbu_per_px: i64,
    layer: Layer,
) -> Vec<u8> {
    render_rgba_bytes_filtered(design, anchor, dbu_per_px, layer, Default::default(), false)
}

fn render_rgba_bytes_filtered(
    design: &mut Design<'_>,
    anchor: [i64; 2],
    dbu_per_px: i64,
    layer: Layer,
    object_filter: laylark_serve::ObjectFilter,
    allow_empty: bool,
) -> Vec<u8> {
    let engines = RgbaEngines::default();
    let snap = design.rgba_snapshot().unwrap();
    let cancel = AtomicBool::new(false);
    let fill = Fill::new([255, 128, 64], 1.0f64.to_bits(), |src, _| src);
    let request = RgbaRenderRequest {
        root: None,
        max_depth: Some(16),
        generation: "1".into(),
        token: 1,
        attempt: 1,
        dbu_per_px: Ratio { num: dbu_per_px, den: 1 },
        anchor_dbu: anchor,
        anchor_world_px: [0, 0],
        rect_rel_px: [0, 0, 128, 128],
        ks: 1,
        precision_px: 1,
        stage: RgbaStage::Center,
        engine_mode: EngineMode::Direct,
        exact_strict: false,
        viewport_override: None,
        object_filter,
        style: StyleSnapshot {
            style_revision: 1,
            background: [0, 0, 0],
            passes: vec![ResolvedPass {
                layers: vec![layer],
                fill: Some(fill),
                frame: Some([255, 255, 255]),
                ..Default::default()
            }],
            draw_text_origins: false,
            cell_frames: None,
            ..Default::default()
        },
    };
    let collected = Mutex::new(Vec::<([i32; 4], Vec<u8>)>::new());
    let publish = |patch: laylark_serve::RgbaPatch<'_>| {
        if !patch.rgba.is_empty() {
            let flat: Vec<u8> = patch.rgba.iter().flat_map(|p| *p).collect();
            collected.lock().unwrap().push((patch.rect_rel_px, flat));
        }
    };
    snap(&engines, &request, 64 << 20, 2, &cancel, &publish).unwrap();
    let mut patches = collected.into_inner().unwrap();
    patches.sort_by_key(|(rect, _)| *rect);
    let out: Vec<u8> = patches.into_iter().flat_map(|(_, bytes)| bytes).collect();
    if !allow_empty {
        assert!(!out.is_empty());
    }
    out
}

fn run_pick(
    design: &mut Design<'_>,
    b: &Budget<'_>,
    root: u32,
    x: i64,
    y: i64,
    layer: Layer,
) -> String {
    let view = make_viewport(x, y, 100);
    let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
    let cmd = format!(
        r#"{{"op":"pick","revision":"1","view":"1","request":"1","group":0,"root":{root},"window":["{}","{}","{}","{}"],"layers":[[{},{}]],"mode":"through","limit":16,"max_depth":16,"stop_depth":16,"path_scratch":"1048576"}}"#,
        x - 100,
        y - 100,
        x + 100,
        y + 100,
        layer.0,
        layer.1
    );
    let json = Json::parse(&cmd).unwrap();
    let ticket = Ticket { request: 1, stamp: Stamp { revision: 1, view: 1 }, group: 0 };
    let src = design.query_source();
    laylark_serve::run_query(&mut engine, b, ticket, &json, src).unwrap()
}

fn run_exact(design: &mut Design<'_>, b: &Budget<'_>, node: u32, ordinal: u64) -> String {
    let view = make_viewport(0, 0, 100);
    let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
    let cmd = format!(
        r#"{{"op":"exact","revision":"1","view":"1","request":"1","group":0,"node":{node},"ordinal":"{ordinal}"}}"#
    );
    let json = Json::parse(&cmd).unwrap();
    let ticket = Ticket { request: 1, stamp: Stamp { revision: 1, view: 1 }, group: 0 };
    let src = design.query_source();
    laylark_serve::run_query(&mut engine, b, ticket, &json, src).unwrap()
}

fn run_source(
    design: &mut Design<'_>,
    b: &Budget<'_>,
    node: u32,
    ordinal: u64,
    tier: &str,
) -> String {
    let view = make_viewport(0, 0, 100);
    let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
    let cmd = format!(
        r#"{{"op":"source","revision":"1","view":"1","request":"1","group":0,"node":{node},"ordinal":"{ordinal}","tier":"{tier}"}}"#
    );
    let json = Json::parse(&cmd).unwrap();
    let ticket = Ticket { request: 1, stamp: Stamp { revision: 1, view: 1 }, group: 0 };
    let src = design.query_source();
    laylark_serve::run_query(&mut engine, b, ticket, &json, src).unwrap()
}

fn run_search(design: &mut Design<'_>, b: &Budget<'_>, file: &str, line: u32) -> String {
    let view = make_viewport(0, 0, 100);
    let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
    let cmd = format!(
        r#"{{"op":"search","revision":"1","view":"1","request":"1","group":0,"file":"{file}","lines":[{line},{}],"offset":"0","limit":16,"tier":"default"}}"#,
        line + 1
    );
    let json = Json::parse(&cmd).unwrap();
    let ticket = Ticket { request: 1, stamp: Stamp { revision: 1, view: 1 }, group: 0 };
    let src = design.query_source();
    laylark_serve::run_query(&mut engine, b, ticket, &json, src).unwrap()
}

fn root_node(design: &mut Design<'_>) -> u32 {
    let inv = req_json(design, "/inventory");
    let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
    let Json::Array(roots) = &fields["roots"] else { panic!() };
    let Json::Number(n) = &roots[0] else { panic!() };
    n.parse().unwrap()
}

fn assert_dir_empty(dir: &Path) {
    let entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert!(entries.is_empty(), "expected empty spill dir {}, found: {entries:?}", dir.display());
}

#[test]
fn small_workspace_pure_memory_fast_path_creates_zero_temp_files() {
    let work = TempDir::new("small-work");
    let spill_dir = TempDir::new("small-spill");
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    for i in range(20):
        place(box((i * 10, 0), (i * 10 + 5, 5)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    );
    let opts = DesignOptions {
        spill: Some(SpillConfig { dir: Some(spill_dir.0.clone()), ..SpillConfig::default() }),
        ..Default::default()
    };
    let b = budget(64 << 20);
    let mut design = Design::open(&b, entry, opts).unwrap();
    assert!(!design.is_sidecar_spilled());
    assert_eq!(design.sidecar_disk_bytes(), 0);
    assert!(design.sidecar_spill_path().is_none());
    assert_dir_empty(&spill_dir.0);
    assert!(!req_bytes(&mut design, "/gds").is_empty());
    assert!(!req_json(&mut design, "/inventory").is_empty());
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn spilled_recording_matches_in_memory_and_bounds_lru_and_cleans_up() {
    let work = TempDir::new("parity-work");
    let spill_dir = TempDir::new("parity-spill");
    // 18,000 hand-drawn polygons (> 400 KiB encoded pages, multiple 64 KiB pages)
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="grid", tech=T)
def grid():
    for r in range(150):
        for c in range(120):
            x = c * 10
            y = r * 10
            lay = M1 if (r + c) % 2 == 0 else M2
            place(box((x, y), (x + 6, y + 6)), layer=lay)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(grid())
"#,
    );

    let b_mem = budget(512 << 20);
    let mut mem_design = Design::open(
        &b_mem,
        entry.clone(),
        DesignOptions { spill: Some(SpillConfig::disabled()), ..Default::default() },
    )
    .unwrap();
    assert!(!mem_design.is_sidecar_spilled());

    let b_spill = budget(512 << 20);
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 64 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 192 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let mut spill_design = Design::open(
        &b_spill,
        entry,
        DesignOptions {
            spill: Some(spill_cfg),
            page_cache_bytes: Some(192 * 1024),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(spill_design.is_sidecar_spilled(), "expected large design to spill");
    assert!(spill_design.sidecar_disk_bytes() > 64 * 1024);
    let spill_path = spill_design.sidecar_spill_path().unwrap().to_path_buf();
    assert!(spill_path.exists());
    // Evaluation page-pool temp file must already be cleaned up; only the sidecar spill remains.
    assert_eq!(spill_dir.file_count(), 1);

    // 1. 100% byte-for-byte parity on all products and on-demand GDS export.
    assert_eq!(req_bytes(&mut mem_design, "/record"), req_bytes(&mut spill_design, "/record"));
    assert_eq!(req_bytes(&mut mem_design, "/gds"), req_bytes(&mut spill_design, "/gds"));
    assert_eq!(req_json(&mut mem_design, "/inventory"), req_json(&mut spill_design, "/inventory"));
    assert_eq!(req_json(&mut mem_design, "/manifest"), req_json(&mut spill_design, "/manifest"));
    assert_eq!(req_json(&mut mem_design, "/evidence"), req_json(&mut spill_design, "/evidence"));
    assert_eq!(req_json(&mut mem_design, "/report"), req_json(&mut spill_design, "/report"));
    assert_eq!(req_json(&mut spill_design, "/replay"), r#"{"verified":true}"#);

    // 2. Lazy viewport range reads across multiple regions + LRU bound check.
    let views = [
        make_viewport(100_000, 100_000, 1_000),
        make_viewport(500_000, 500_000, 1_000),
        make_viewport(1_000_000, 1_000_000, 1_000),
        make_viewport(600_000, 750_000, 8_000),
    ];
    for (idx, &view) in views.iter().enumerate() {
        let mem_vec =
            render_viewport_vectors(&mut mem_design, &b_mem, view, Layer(1, 0), idx as u64 + 1);
        let spill_vec =
            render_viewport_vectors(&mut spill_design, &b_spill, view, Layer(1, 0), idx as u64 + 1);
        assert_eq!(mem_vec, spill_vec, "vector parity mismatch on viewport {idx}");
        assert!(
            spill_design.page_cache_bytes() <= spill_design.page_cache_limit(),
            "LRU cache exceeded limit: {} > {}",
            spill_design.page_cache_bytes(),
            spill_design.page_cache_limit()
        );
    }

    // 3. Parallel layer rendering & Viewer V2 RGBA engine parity (untouched rgba_*.rs!).
    let focus = make_viewport(250_000, 250_000, 2_000);
    assert_eq!(
        render_parallel(&mut mem_design, focus, Layer(1, 0)),
        render_parallel(&mut spill_design, focus, Layer(1, 0))
    );
    assert_eq!(
        render_rgba_bytes(&mut mem_design, [0, 0], 4_000, Layer(1, 0)),
        render_rgba_bytes(&mut spill_design, [0, 0], 4_000, Layer(1, 0))
    );

    // 4. Lazy pick and exact queries via QuerySource::Live match in-memory results.
    let root = root_node(&mut mem_design);
    assert_eq!(root, root_node(&mut spill_design));
    let mem_pick = run_pick(&mut mem_design, &b_mem, root, 3_000, 3_000, Layer(1, 0));
    let spill_pick = run_pick(&mut spill_design, &b_spill, root, 3_000, 3_000, Layer(1, 0));
    assert_eq!(mem_pick, spill_pick);
    assert!(spill_pick.contains(r#""hits":[{"#));

    // Full exact (args + annotation_bytes + language_bounds), source, and search parity (M2).
    let mem_exact = run_exact(&mut mem_design, &b_mem, root, 0);
    let spill_exact = run_exact(&mut spill_design, &b_spill, root, 0);
    assert_eq!(mem_exact, spill_exact);
    assert!(spill_exact.contains(r#""annotation_bytes":{"utf8":"#));
    assert!(spill_exact.contains(r#""language_bounds":{"known":"#));

    for tier in ["resident", "default", "complete"] {
        let mem_src = run_source(&mut mem_design, &b_mem, root, 0, tier);
        let spill_src = run_source(&mut spill_design, &b_spill, root, 0, tier);
        assert_eq!(mem_src, spill_src, "source tier={tier} mismatch");
        assert!(spill_src.contains(r#""status":"ok""#), "source tier={tier}: {spill_src}");
    }

    let mem_search = run_search(&mut mem_design, &b_mem, "workspace/main.lyk", 14);
    let spill_search = run_search(&mut spill_design, &b_spill, "workspace/main.lyk", 14);
    assert_eq!(mem_search, spill_search);
    assert!(
        spill_search.contains(r#""status":"hit""#) && spill_search.contains(r#""end":"18000""#),
        "search: {spill_search}"
    );

    // 5. Dropping Design closes all handles and deletes the temp spill file cleanly.
    drop(spill_design);
    assert!(!spill_path.exists(), "spill file must be removed on drop");
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn spilled_recording_with_virtual_flatten_mixed_multipage_random_access() {
    let work = TempDir::new("vflat-work");
    let spill_dir = TempDir::new("vflat-spill");
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="sub", tech=T)
def sub():
    place(box((0, 0), (2, 2)), layer=M2)
@cell(name="leaf", tech=T)
def leaf():
    place(pin("P", layer=M1, shape=box((0, 0), (4, 4)), label_pos=(2, 2)))
    place(text((1, 1), "KEEP"), layer=M1)
    place(sub(), x=5, y=0)
@cell(name="mid", tech=T)
def mid():
    for i in range(4):
        place(leaf(), x=i * 12, y=0, angle=90, flatten=True)
@cell(name="top", tech=T)
def top():
    # Mix direct multi-page hand-drawn geometry and nested Virtual Flatten spans.
    for r in range(100):
        for c in range(80):
            x = c * 10
            y = r * 10
            place(box((x, y), (x + 4, y + 4)), layer=M1)
    for k in range(20):
        place(mid(), x=k * 60, y=1200, reflect=(k % 2 == 1), flatten=True)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    );

    let b_mem = budget(128 << 20);
    let mut mem_design = Design::open(
        &b_mem,
        entry.clone(),
        DesignOptions { spill: Some(SpillConfig::disabled()), ..Default::default() },
    )
    .unwrap();

    let b_spill = budget(128 << 20);
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 32 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 128 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let mut spill_design = Design::open(
        &b_spill,
        entry,
        DesignOptions {
            spill: Some(spill_cfg),
            page_cache_bytes: Some(128 * 1024),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(spill_design.is_sidecar_spilled());
    let spill_path = spill_design.sidecar_spill_path().unwrap().to_path_buf();

    assert_eq!(req_bytes(&mut mem_design, "/record"), req_bytes(&mut spill_design, "/record"));
    assert_eq!(req_bytes(&mut mem_design, "/gds"), req_bytes(&mut spill_design, "/gds"));
    assert_eq!(req_json(&mut mem_design, "/inventory"), req_json(&mut spill_design, "/inventory"));

    // Random access across direct geometry region and Virtual Flatten region.
    let v_direct = make_viewport(200_000, 200_000, 2_000);
    let v_flat = make_viewport(600_000, 1_200_000, 4_000);
    for (idx, view) in [v_flat, v_direct, v_flat].into_iter().enumerate() {
        assert_eq!(
            render_viewport_vectors(&mut mem_design, &b_mem, view, Layer(1, 0), idx as u64 + 1),
            render_viewport_vectors(&mut spill_design, &b_spill, view, Layer(1, 0), idx as u64 + 1)
        );
        assert!(spill_design.page_cache_bytes() <= spill_design.page_cache_limit());
    }
    assert_eq!(
        render_parallel(&mut mem_design, v_flat, Layer(1, 0)),
        render_parallel(&mut spill_design, v_flat, Layer(1, 0))
    );
    assert_eq!(
        render_rgba_bytes(&mut mem_design, [0, 1_100_000], 4_000, Layer(1, 0)),
        render_rgba_bytes(&mut spill_design, [0, 1_100_000], 4_000, Layer(1, 0))
    );

    let root = root_node(&mut mem_design);
    // Pick a direct shape and a virtually flattened shape.
    assert_eq!(
        run_pick(&mut mem_design, &b_mem, root, 2_000, 2_000, Layer(1, 0)),
        run_pick(&mut spill_design, &b_spill, root, 2_000, 2_000, Layer(1, 0))
    );
    assert_eq!(
        run_pick(&mut mem_design, &b_mem, root, -2_000, 1_202_000, Layer(1, 0)),
        run_pick(&mut spill_design, &b_spill, root, -2_000, 1_202_000, Layer(1, 0))
    );

    drop(spill_design);
    assert!(!spill_path.exists());
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn spilled_recording_disk_limit_fails_closed_with_zero_orphans() {
    let work = TempDir::new("limit-work");
    let spill_dir = TempDir::new("limit-spill");
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="big", tech=T)
def big():
    for i in range(15000):
        place(box((i * 10, 0), (i * 10 + 5, 5)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(big())
"#,
    );

    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 16 * 1024,
        max_disk_bytes: 32 * 1024,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 32 * 1024,
        dir: Some(spill_dir.0.clone()),
    };

    let b = budget(64 << 20);
    let err = match Design::open(
        &b,
        entry,
        DesignOptions { spill: Some(spill_cfg), ..Default::default() },
    ) {
        Ok(_) => panic!("expected disk spill limit failure"),
        Err(e) => e,
    };
    let failure = err
        .downcast::<laylark_serve::EvaluationFailure>()
        .expect("structured EvaluationFailure on spill disk limit");
    match &failure.0 {
        laylark_eval::EvalError::Diagnostic(d) => {
            assert_eq!(d.kind.as_str(), "resource_abort");
            assert_eq!(d.code.as_str(), "limit:spill_disk");
        }
        other => panic!("expected limit:spill_disk diagnostic, got {other:?}"),
    }
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn narrow_cache_multipage_live_query_does_not_thrash() {
    let work = TempDir::new("narrow-work");
    let spill_dir = TempDir::new("narrow-spill");
    // 10,000 boxes across 3+ 64 KiB pages on Layer(1, 0).
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="wide", tech=T)
def wide():
    for i in range(10000):
        x = (i % 100) * 20
        y = (i // 100) * 20
        place(box((x, y), (x + 10, y + 10)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(wide())
"#,
    );
    let b_mem = budget(64 << 20);
    let mut mem_design = Design::open(
        &b_mem,
        entry.clone(),
        DesignOptions { spill: Some(SpillConfig::disabled()), ..Default::default() },
    )
    .unwrap();

    // Soft page cache fits ONLY ~1 page (70 KiB), while a wide pick window spans all pages.
    let b_spill = budget(64 << 20);
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 32 * 1024,
        max_disk_bytes: 16 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 70 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let mut spill_design = Design::open(
        &b_spill,
        entry,
        DesignOptions {
            spill: Some(spill_cfg),
            page_cache_bytes: Some(70 * 1024),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(spill_design.is_sidecar_spilled());

    let root = root_node(&mut spill_design);
    let wide_pick = |design: &mut Design<'_>, b: &Budget<'_>| {
        let view = make_viewport(1_000_000, 1_000_000, 10_000);
        let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
        let cmd = format!(
            r#"{{"op":"pick","revision":"1","view":"1","request":"1","group":0,"root":{root},"window":["0","0","2000000","2000000"],"layers":[[1,0]],"mode":"through","limit":64,"max_depth":16,"stop_depth":16,"path_scratch":"1048576"}}"#
        );
        let json = Json::parse(&cmd).unwrap();
        let ticket = Ticket { request: 1, stamp: Stamp { revision: 1, view: 1 }, group: 0 };
        let src = design.query_source();
        laylark_serve::run_query(&mut engine, b, ticket, &json, src).unwrap()
    };
    let mem_reply = wide_pick(&mut mem_design, &b_mem);
    let spill_reply = wide_pick(&mut spill_design, &b_spill);
    assert_eq!(mem_reply, spill_reply);
    assert!(spill_reply.contains(r#""stage":"exact""#));
    assert!(!spill_reply.contains(r#""reason":"reduce""#));
    // SF-1: finish_pick() immediately reclaims temporary query-protected pages back to soft cap.
    assert!(
        spill_design.page_cache_bytes() <= spill_design.page_cache_limit(),
        "expected page cache {} <= limit {} after pick finishes",
        spill_design.page_cache_bytes(),
        spill_design.page_cache_limit()
    );
    // Repeated picks reuse the resident QueryFeed & LRU cache cleanly.
    let spill_reply_2 = wide_pick(&mut spill_design, &b_spill);
    assert_eq!(mem_reply, spill_reply_2);
    assert!(spill_design.page_cache_bytes() <= spill_design.page_cache_limit());

    drop(spill_design);
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn spilled_recording_render_pin_source_default_and_complete_match_in_memory() {
    let work = TempDir::new("pin-source-work");
    let spill_dir = TempDir::new("pin-source-spill");
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="pinned", tech=T)
def pinned():
    place(pin("VIN", layer=M1, shape=box((0, 0), (10, 10)), label_pos=(5, 5)))
    for i in range(6000):
        x = (i % 100) * 20
        y = 100 + (i // 100) * 20
        place(box((x, y), (x + 10, y + 10)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(pinned())
"#,
    );

    let mut limits = laylark_eval::Limits::default();
    limits.memory_bytes = 32 << 20;
    let b_mem = budget(128 << 20);
    let mut mem_design = Design::open(
        &b_mem,
        entry.clone(),
        DesignOptions {
            limits: Some(limits),
            spill: Some(SpillConfig::disabled()),
            ..Default::default()
        },
    )
    .unwrap();

    let b_spill = budget(128 << 20);
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 32 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 64 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let mut spill_design = Design::open(
        &b_spill,
        entry,
        DesignOptions {
            limits: Some(limits),
            spill: Some(spill_cfg),
            page_cache_bytes: Some(64 * 1024),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(spill_design.is_sidecar_spilled());

    let root = root_node(&mut mem_design);
    // Ordinal 0 is the box produced by render_pin("VIN"); ordinal 1 is the label text.
    for ordinal in [0u64, 1u64] {
        let mem_def = run_source(&mut mem_design, &b_mem, root, ordinal, "default");
        let spill_def = run_source(&mut spill_design, &b_spill, root, ordinal, "default");
        assert!(mem_def.contains(r#""status":"ok""#), "unexpected mem default: {mem_def}");
        assert!(
            mem_def.contains(r#""pin_name":{"utf8":"VIN"}"#),
            "expected pin_name in: {mem_def}"
        );
        assert_eq!(mem_def, spill_def, "default source mismatch for ordinal {ordinal}");

        let mem_comp = run_source(&mut mem_design, &b_mem, root, ordinal, "complete");
        let spill_comp = run_source(&mut spill_design, &b_spill, root, ordinal, "complete");
        assert!(mem_comp.contains(r#""status":"ok""#), "unexpected mem complete: {mem_comp}");
        assert!(
            mem_comp.contains(r#""pin_name":{"utf8":"VIN"}"#),
            "expected pin_name in: {mem_comp}"
        );
        assert_eq!(mem_comp, spill_comp, "complete source mismatch for ordinal {ordinal}");
    }

    // Inventory (including PR #249 pinRanges) matches byte-for-byte on spilled designs.
    let mem_inv = req_json(&mut mem_design, "/inventory");
    let spill_inv = req_json(&mut spill_design, "/inventory");
    assert!(mem_inv.contains(r#""pinRanges""#), "expected pinRanges in inventory");
    assert_eq!(mem_inv, spill_inv);

    // Display Filter (pins: false) on both pick and RGBA matches in-memory on spilled designs.
    let filtered_pick = |design: &mut Design<'_>, b: &Budget<'_>| {
        let view = make_viewport(5_000, 5_000, 100);
        let mut engine = Engine::open(b, view, offer(), offer(), Default::default()).unwrap();
        let cmd = format!(
            r#"{{"op":"pick","revision":"1","view":"1","request":"1","group":0,"root":{root},"window":["4000","4000","6000","6000"],"layers":[[1,0]],"mode":"through","limit":16,"max_depth":16,"stop_depth":16,"path_scratch":"1048576","object_filter":{{"pins":false}}}}"#
        );
        let json = Json::parse(&cmd).unwrap();
        let ticket = Ticket { request: 1, stamp: Stamp { revision: 1, view: 1 }, group: 0 };
        let src = design.query_source();
        laylark_serve::run_query(&mut engine, b, ticket, &json, src).unwrap()
    };
    let mem_pick_no_pins = filtered_pick(&mut mem_design, &b_mem);
    let spill_pick_no_pins = filtered_pick(&mut spill_design, &b_spill);
    assert!(
        mem_pick_no_pins.contains(r#""hits":[]"#),
        "pin should be filtered: {mem_pick_no_pins}"
    );
    assert_eq!(mem_pick_no_pins, spill_pick_no_pins);

    let no_pins = laylark_serve::ObjectFilter { pins: false, ..Default::default() };
    let mem_rgba_all = render_rgba_bytes(&mut mem_design, [5_000, 5_000], 100, Layer(1, 0));
    let mem_rgba_no_pins = render_rgba_bytes_filtered(
        &mut mem_design,
        [5_000, 5_000],
        100,
        Layer(1, 0),
        no_pins,
        true,
    );
    let spill_rgba_no_pins = render_rgba_bytes_filtered(
        &mut spill_design,
        [5_000, 5_000],
        100,
        Layer(1, 0),
        no_pins,
        true,
    );
    assert_ne!(mem_rgba_all, mem_rgba_no_pins, "hiding pins must alter rendered pixels");
    assert_eq!(mem_rgba_no_pins, spill_rgba_no_pins);

    drop(spill_design);
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn spilled_eval_config_open_passes_spill_through_preflight_validation() {
    let work = TempDir::new("config-spill-work");
    let spill_dir = TempDir::new("config-spill-dir");
    // Generate 25,000 hand-drawn boxes across 10+ 64 KiB frozen segment pages so
    // spilling cell pages saves >400 KiB in E.5 preflight validation alone.
    let app_dir = work.0.join("app");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(
        app_dir.join("main.lyk"),
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    for i in range(25000):
        x = (i % 250) * 10
        y = (i // 250) * 10
        place(box((x, y), (x + 5, y + 5)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    let roomy_cfg = work.write(
        "eval-config-roomy.json",
        r#"{
            "schema": "laylark.eval_config",
            "schema_version": "0.2",
            "roots": { "app": { "path": "app" } },
            "entry_root": "app",
            "entry_file": "main.lyk",
            "resource_limits": { "steps": 5000000, "memory_bytes": 67108864 }
        }"#,
    );

    // Measure exact preflight memory usage without vs with spill to pick a tight limit
    // strictly between the two, verifying SpillConfig reaches deliver_config_spilled_to.
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 16 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 128 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let (unspilled_mem, spilled_mem) = {
        use laylark_host::{MemHost, RootKind, VPath};
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let src = fs::read_to_string(app_dir.join("main.lyk")).unwrap();
        host.insert_file(&root.join("main.lyk").unwrap(), &src).unwrap();
        let cfg_bytes = fs::read(&roomy_cfg).unwrap();
        let resolve = |s: &str| (s == "app").then(|| root.clone());
        let mut sink_a = std::io::sink();
        let unspilled =
            laylark_eval::deliver_config_to(&host, &cfg_bytes, &resolve, Some(&mut sink_a))
                .unwrap()
                .outcome
                .unwrap()
                .evaluation
                .usage
                .memory_bytes;
        let mut sink_b = std::io::sink();
        let spilled = laylark_eval::deliver_config_spilled_to(
            &host,
            &cfg_bytes,
            &resolve,
            spill_cfg.clone(),
            Some(&mut sink_b),
        )
        .unwrap()
        .outcome
        .unwrap()
        .evaluation
        .usage
        .memory_bytes;
        (unspilled, spilled)
    };
    assert!(
        spilled_mem + 128 * 1024 < unspilled_mem,
        "expected spill to save >128 KiB in E.5 preflight (spilled={spilled_mem}, unspilled={unspilled_mem})"
    );
    assert_dir_empty(&spill_dir.0);

    // 1. Directly prove deliver_config_spilled_to survives a tight memory_bytes ceiling
    // strictly between spilled and unspilled preflight usage where deliver_config_to fails.
    let tight_limit = unspilled_mem - 64 * 1024;
    let tight_cfg = work.write(
        "eval-config.json",
        &format!(
            r#"{{
                "schema": "laylark.eval_config",
                "schema_version": "0.2",
                "roots": {{ "app": {{ "path": "app" }} }},
                "entry_root": "app",
                "entry_file": "main.lyk",
                "resource_limits": {{ "steps": 5000000, "memory_bytes": {tight_limit} }}
            }}"#
        ),
    );
    {
        use laylark_host::{MemHost, RootKind, VPath};
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let src = fs::read_to_string(app_dir.join("main.lyk")).unwrap();
        host.insert_file(&root.join("main.lyk").unwrap(), &src).unwrap();
        let cfg_bytes = fs::read(&tight_cfg).unwrap();
        let resolve = |s: &str| (s == "app").then(|| root.clone());
        let mut sink_fail = std::io::sink();
        let err =
            laylark_eval::deliver_config_to(&host, &cfg_bytes, &resolve, Some(&mut sink_fail))
                .unwrap()
                .outcome
                .unwrap_err();
        match err {
            laylark_eval::EvalError::Diagnostic(d) => assert_eq!(d.code.as_str(), "limit:memory"),
            other => panic!("expected limit:memory without spill, got {other:?}"),
        }
        let mut sink_ok = std::io::sink();
        let ok = laylark_eval::deliver_config_spilled_to(
            &host,
            &cfg_bytes,
            &resolve,
            spill_cfg.clone(),
            Some(&mut sink_ok),
        )
        .unwrap();
        assert!(ok.outcome.is_ok(), "deliver_config_spilled_to should succeed under tight limit");
    }
    assert_dir_empty(&spill_dir.0);

    // 2. Open eval-config.json through Design::open_config with low spill threshold:
    // both E.5 preflight (doc.validate) and recording succeed, match in-memory, and clean up.
    let b_spill = budget(64 << 20);
    let mut spill_design = Design::open_config(
        &b_spill,
        roomy_cfg.clone(),
        DesignOptions {
            spill: Some(spill_cfg.clone()),
            page_cache_bytes: Some(128 * 1024),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(spill_design.is_sidecar_spilled());

    let b_mem = budget(64 << 20);
    let mut mem_design = Design::open_config(
        &b_mem,
        roomy_cfg.clone(),
        DesignOptions { spill: Some(SpillConfig::disabled()), ..Default::default() },
    )
    .unwrap();
    assert_eq!(req_bytes(&mut mem_design, "/gds"), req_bytes(&mut spill_design, "/gds"));
    assert_eq!(req_json(&mut mem_design, "/inventory"), req_json(&mut spill_design, "/inventory"));
    drop(spill_design);
    assert_dir_empty(&spill_dir.0);

    // 3. Tiny max_disk_bytes fails closed during eval-config preflight with limit:spill_disk
    // and leaves zero orphan files.
    let b_disk = budget(64 << 20);
    let tiny_disk = SpillConfig { max_disk_bytes: 32 * 1024, ..spill_cfg };
    let err = match Design::open_config(
        &b_disk,
        roomy_cfg,
        DesignOptions { spill: Some(tiny_disk), ..Default::default() },
    ) {
        Ok(_) => panic!("expected eval-config open to hit limit:spill_disk"),
        Err(e) => e,
    };
    let failure =
        err.downcast::<laylark_serve::EvaluationFailure>().expect("expected EvaluationFailure");
    match &failure.0 {
        laylark_eval::EvalError::Diagnostic(d) => {
            assert_eq!(d.kind.as_str(), "resource_abort");
            assert_eq!(d.code.as_str(), "limit:spill_disk");
        }
        other => panic!("expected limit:spill_disk diagnostic, got {other:?}"),
    }
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn spill_threshold_boundary_normalizes_inline_vs_spilled_invariants() {
    use laylark_host::{MemHost, RootKind, VPath};
    let spill_dir = TempDir::new("boundary-spill");
    let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="c", tech=T)
def c():
    for i in range(400):
        place(box((i * 10, 0), (i * 10 + 5, 5)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(c())
"#;
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
    host.insert_file(&root.join("main.lyk").unwrap(), src).unwrap();
    let mut cfg = laylark_eval::Config::default();
    cfg.roots.insert("workspace".into(), laylark_eval::MountedRoot::new(root));
    cfg.entry_root = "workspace".into();
    cfg.entry_file = "main.lyk".into();
    let opts = laylark_eval::GenerateOptions::default();

    let mut sink = std::io::sink();
    let baseline = laylark_eval::record_to(&host, &cfg, &opts, &mut sink).unwrap();
    let exact_len = baseline.sidecar_len();
    assert!(exact_len > 1024);

    for delta in [-128i64, -1, 0, 1, 128] {
        let threshold = exact_len.saturating_add_signed(delta);
        let spill = SpillConfig {
            memory_threshold_bytes: threshold,
            max_disk_bytes: 16 << 20,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 64 * 1024,
            dir: Some(spill_dir.0.clone()),
        };
        let mut s = std::io::sink();
        let rec = laylark_eval::record_spilled_to(&host, &cfg, &opts, spill, &mut s).unwrap();
        assert_eq!(rec.is_sidecar_spilled(), rec.sidecar_slice().is_none(), "delta={delta}");
        assert_eq!(rec.is_sidecar_spilled(), rec.sidecar.is_empty(), "delta={delta}");
        assert_eq!(rec.is_sidecar_spilled(), rec.sidecar_disk_bytes() > 0, "delta={delta}");
        assert_eq!(rec.is_sidecar_spilled(), exact_len > threshold, "delta={delta}");
        assert_eq!(rec.read_sidecar_all().unwrap(), baseline.sidecar, "delta={delta}");
        drop(rec);
        assert_dir_empty(&spill_dir.0);
    }
}

fn bench_large_hand_drawn(spill: SpillConfig, label: &str) {
    use std::time::Instant;
    let work = TempDir::new(&format!("bench-work-{label}"));
    let spill_dir = TempDir::new(&format!("bench-spill-{label}"));
    let mut spill = spill;
    if spill.is_enabled() {
        spill.dir = Some(spill_dir.0.clone());
    }
    // 500,000 hand-drawn rectangles (1000 x 500) across two layers.
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="big_grid", tech=T)
def big_grid():
    for r in range(500):
        y = r * 10
        for c in range(1000):
            x = c * 10
            place(box((x, y), (x + 6, y + 6)), layer=M1 if (r + c) % 2 == 0 else M2)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(big_grid())
"#,
    );
    let mut limits = laylark_eval::Limits::default();
    limits.steps = 50_000_000;
    limits.memory_bytes = 1 << 30;
    let opts = DesignOptions {
        limits: Some(limits),
        page_cache_bytes: Some(spill.page_cache_bytes),
        spill: Some(spill),
        ..Default::default()
    };
    let b = budget(1 << 30);
    let t0 = Instant::now();
    let mut design = Design::open(&b, entry, opts).unwrap();
    let open_ms = t0.elapsed().as_millis();
    let spilled = design.is_sidecar_spilled();
    let disk_bytes = design.sidecar_disk_bytes();
    let spill_path = design.sidecar_spill_path().map(Path::to_path_buf);

    let t_q = Instant::now();
    let view = make_viewport(2_000_000, 1_500_000, 4_000);
    let frames = render_viewport_vectors(&mut design, &b, view, Layer(1, 0), 1);
    let query_ms = t_q.elapsed().as_millis();
    let cache_bytes = design.page_cache_bytes();
    assert!(!frames.is_empty());

    println!(
        "BENCH[{label}] rects=500000 open_ms={open_ms} query_ms={query_ms} spilled={spilled} disk_bytes={disk_bytes} page_cache_bytes={cache_bytes} vector_bytes={}",
        frames.len()
    );
    drop(design);
    if let Some(p) = spill_path {
        assert!(!p.exists(), "spill file must be cleaned up on drop");
    }
    assert_dir_empty(&spill_dir.0);
}

#[test]
#[ignore = "scale benchmark; run in --release with -- --ignored --nocapture"]
fn bench_large_hand_drawn_500k_in_memory() {
    bench_large_hand_drawn(SpillConfig::disabled(), "in_memory");
}

#[test]
#[ignore = "scale benchmark; run in --release with -- --ignored --nocapture"]
fn bench_large_hand_drawn_500k_spilled() {
    let cfg = SpillConfig {
        memory_threshold_bytes: 1 << 20,
        max_disk_bytes: 2 << 30,
        chunk_bytes: 16 << 20,
        page_cache_bytes: 4 << 20,
        dir: None,
    };
    bench_large_hand_drawn(cfg, "spilled");
}

#[test]
fn snapshot_meta_and_deferred_artifacts_on_spilled_lyk_and_config_reload() {
    let work = TempDir::new("meta-work");
    let spill_dir = TempDir::new("meta-spill");
    fs::create_dir_all(work.0.join("app")).unwrap();
    work.write(
        "app/main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="unit", tech=T)
def unit(w=4):
    place(box((0, 0), (w, 4)), layer=M1)
@cell(name="top", tech=T)
def top():
    for i in range(400):
        place(unit(4), x=i * 10, y=0)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    );
    let cfg_path = work.write(
        "eval-config.json",
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "app": { "path": "app" } },
  "entry_root": "app",
  "entry_file": "main.lyk",
  "entry_name": "main"
}"#,
    );
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 16 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 256 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let b = budget(128 << 20);
    let mut design = Design::open_config(
        &b,
        cfg_path,
        DesignOptions { spill: Some(spill_cfg), ..Default::default() },
    )
    .unwrap();
    assert!(design.is_sidecar_spilled());

    let Json::Object(load) = Json::parse(&req_json(&mut design, "/load")).unwrap() else {
        panic!("expected /load object");
    };
    assert_eq!(load.get("has_inventory"), Some(&Json::Bool(true)));
    assert_eq!(load.get("deferred_artifacts"), Some(&Json::Bool(true)));
    assert_eq!(load.get("entry_name"), Some(&Json::String("main".into())));
    let Some(Json::Object(meta)) = load.get("meta") else {
        panic!("expected compact meta in /load for spilled design");
    };
    assert!(matches!(meta.get("logical_roots"), Some(Json::Array(roots)) if !roots.is_empty()));
    assert!(meta.contains_key("effective_dbu_um"));
    assert!(meta.contains_key("effective_grid_um"));
    assert!(meta.contains_key("source_inputs"));

    // `/file` reads via SnapshotMeta::sources without touching evidence DOM.
    let Response::Json(file_json) =
        design.request("/file", br#"{"root":"app","file":"main.lyk"}"#).unwrap()
    else {
        panic!("expected /file JSON");
    };
    assert!(file_json.contains("def top():"));

    // Full deferred endpoints remain valid and consistent.
    let manifest_json = req_json(&mut design, "/manifest");
    let evidence_json = req_json(&mut design, "/evidence");
    let report_json = req_json(&mut design, "/report");
    assert!(manifest_json.contains("logical_roots"));
    assert!(evidence_json.contains("effective_dbu_um"));
    assert!(report_json.contains("main"));
    let Json::Object(evidence_obj) = Json::parse(&evidence_json).unwrap() else {
        panic!("expected /evidence object");
    };
    assert_eq!(meta.get("source_inputs"), evidence_obj.get("source_inputs"));
    let Some(Json::Object(src_inputs)) = meta.get("source_inputs") else {
        panic!("expected source_inputs object in /load.meta");
    };
    let Some(Json::Array(srcs)) = src_inputs.get("sources") else {
        panic!("expected sources array in /load.meta.source_inputs");
    };
    assert!(!srcs.is_empty());
    assert!(srcs.iter().all(|row| matches!(
        row,
        Json::Object(m) if matches!(m.get("md5"), Some(Json::String(s)) if s.len() == 32)
    )));

    // Hot reload (`refresh(true)`) preserves clean evaluation, SnapshotMeta, and spill cleanup.
    assert!(design.refresh(true, &mut |_, _| Ok(())).unwrap());
    assert!(design.is_sidecar_spilled());
    let Json::Object(load2) = Json::parse(&req_json(&mut design, "/load")).unwrap() else {
        panic!("expected /load object after reload");
    };
    assert_eq!(load2.get("deferred_artifacts"), Some(&Json::Bool(true)));
    drop(design);
    assert_dir_empty(&spill_dir.0);
}

#[test]
#[ignore = "release .lyk open/reload microbenchmark; run with --release -- --ignored --nocapture"]
fn bench_lyk_config_open_and_reload() {
    use std::time::Instant;
    let work = TempDir::new("bench-lyk-reload");
    fs::create_dir_all(work.0.join("app")).unwrap();
    work.write(
        "app/main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="tile", tech=T)
def tile():
    for r in range(8):
        for c in range(8):
            x = c * 10
            y = r * 10
            place(box((x, y), (x + 6, y + 6)), layer=M1 if (r + c) % 2 == 0 else M2)
@cell(name="bank", tech=T)
def bank():
    for r in range(20):
        for c in range(25):
            place(tile(), x=c * 100, y=r * 100)
@cell(name="chip", tech=T)
def chip():
    for b in range(6):
        place(bank(), x=b * 2600, y=0)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(chip())
"#,
    );
    let cfg_path = work.write(
        "eval-config.json",
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "app": { "path": "app" } },
  "entry_root": "app",
  "entry_file": "main.lyk",
  "entry_name": "main",
  "resource_limits": { "steps": 50000000, "memory_bytes": 536870912 }
}"#,
    );
    let b = budget(512 << 20);
    let mut limits = laylark_eval::Limits::default();
    limits.steps = 50_000_000;
    limits.memory_bytes = 512 << 20;
    let opts = DesignOptions { limits: Some(limits), ..Default::default() };

    let t0 = Instant::now();
    let mut design = Design::open_config(&b, cfg_path, opts).unwrap();
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t_reload = Instant::now();
    assert!(design.refresh(true, &mut |_, _| Ok(())).unwrap());
    let reload_ms = t_reload.elapsed().as_secs_f64() * 1000.0;

    let t_load = Instant::now();
    let load_json = req_json(&mut design, "/load");
    let inv_json = req_json(&mut design, "/inventory");
    let fast_meta_ms = t_load.elapsed().as_secs_f64() * 1000.0;

    let t_heavy = Instant::now();
    let man_json = req_json(&mut design, "/manifest");
    let ev_json = req_json(&mut design, "/evidence");
    let rep_json = req_json(&mut design, "/report");
    let heavy_meta_ms = t_heavy.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "BENCH_LYK_CONFIG open={open_ms:.1}ms reload={reload_ms:.1}ms fast_load_inv={fast_meta_ms:.2}ms (load={}B inv={}B) heavy_artifacts={heavy_meta_ms:.2}ms (manifest={}B evidence={}B report={}B)",
        load_json.len(),
        inv_json.len(),
        man_json.len(),
        ev_json.len(),
        rep_json.len()
    );
}

#[test]
fn single_pass_light_config_with_netlist_map_replay_trace_check_and_envelope() {
    use laylark_record::sidecar::{ExportId, Sidecar};
    use laylark_serve::envelope::{EnvelopeOptions, OfflineFetcher};
    use laylark_serve::sha256_hex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CHECK_CALLS: AtomicUsize = AtomicUsize::new(0);
    CHECK_CALLS.store(0, Ordering::SeqCst);

    let work = TempDir::new("light-netlist-env");
    fs::create_dir_all(work.0.join("app")).unwrap();
    let lyk = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([M1])
@cell(name="TOP", tech=T)
def top():
    for i in range(4):
        place(box((i * 10, 0), (i * 10 + 4, 4)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"nl": "missing.sp"})
def main():
    nl = netlist("nl")
    place(top(), subckt=nl.subckts["TOP"])
"#;
    let sp = ".subckt TOP A B\nR1 A B 1k\n.ends\n";
    work.write("app/main.lyk", lyk);
    work.write("app/top.sp", sp);
    let cfg_text = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "app": { "path": "app" } },
  "entry_root": "app",
  "entry_file": "main.lyk",
  "entry_name": "main",
  "netlist_map": { "nl": { "path": "top.sp", "format": "spice" } }
}"#;
    let cfg_path = work.write("eval-config.json", cfg_text);

    let checker: laylark_serve::OfflineChecker = |input| {
        assert!(!input.evidence.is_empty());
        assert!(!input.gds.is_empty());
        assert!(std::str::from_utf8(input.evidence).unwrap().contains("connectivity_rules"));
        CHECK_CALLS.fetch_add(1, Ordering::SeqCst);
        Ok(r#"{"status":"ok","findings":[]}"#.to_owned())
    };
    let b = budget(128 << 20);
    let mut design = Design::open_config(
        &b,
        cfg_path,
        DesignOptions { checker: Some(checker), ..Default::default() },
    )
    .unwrap();
    assert!(design.verified_inputs().complete_evidence);
    assert!(design.verified_inputs().identity_map);
    assert!(design.verified_inputs().connectivity_rules);

    // 1. /replay and /replay_interval succeed directly on LightRecording before any JSON materialization.
    assert!(req_json(&mut design, "/replay").contains(r#""verified":true"#));
    let record_bytes = req_bytes(&mut design, "/record");
    let slice = record_bytes.as_slice();
    let limit = slice.len() as u64;
    let side = Sidecar::open(&slice, limit).unwrap();
    let index = side.content_index(limit).unwrap().unwrap();
    let stored = side.load_graph(limit).unwrap();
    let ids = stored.identities(limit).unwrap().unwrap();
    let row = ids.rows[&ExportId::Generation(0)];
    let seg = stored.graph().node(row.node).unwrap().segment.unwrap();
    let prov = laylark_record::Hash::of(
        &side.block_bytes(index.provenance[&row.node] as usize, limit).unwrap(),
    );
    let trace_body = format!(
        r#"{{"node":"{}","cold":"{}","start":"0","end":"1","segment":"{seg}","default_provenance":"{prov}"}}"#,
        row.node,
        row.cold.unwrap()
    );
    let Response::Data(trace_bytes) =
        design.request("/replay_interval", trace_body.as_bytes()).unwrap()
    else {
        panic!("expected binary /replay_interval response");
    };
    assert!(!trace_bytes.is_empty());

    // 2. /check and lazy /manifest, /evidence, /report all materialize cleanly and stay consistent.
    let Response::Json(check_json) = design.request("/check", b"").unwrap() else {
        panic!("expected /check JSON");
    };
    assert!(check_json.contains(r#""status":"ok""#));
    assert_eq!(CHECK_CALLS.load(Ordering::SeqCst), 1);
    let manifest_a = req_json(&mut design, "/manifest");
    let evidence_a = req_json(&mut design, "/evidence");
    let report_a = req_json(&mut design, "/report");
    assert_eq!(manifest_a, req_json(&mut design, "/manifest"));
    assert_eq!(evidence_a, req_json(&mut design, "/evidence"));
    assert_eq!(report_a, req_json(&mut design, "/report"));
    assert!(evidence_a.contains("top.sp"));

    // 3. Single-pass WorkspaceEnvelope produces identical GDS, artifacts, and replay.
    let env_json = format!(
        r#"{{
  "schema": "laylark.workspace_envelope",
  "schema_version": "0.1",
  "eval_config": {},
  "directories": {{
    "app": {{
      "files": {{
        "main.lyk": {{ "size": {}, "sha256": "{}", "text": {} }},
        "top.sp": {{ "size": {}, "sha256": "{}", "text": {} }}
      }}
    }}
  }}
}}"#,
        Json::String(cfg_text.into()).encode().unwrap(),
        lyk.len(),
        sha256_hex(lyk.as_bytes()),
        Json::String(lyk.into()).encode().unwrap(),
        sp.len(),
        sha256_hex(sp.as_bytes()),
        Json::String(sp.into()).encode().unwrap(),
    );
    let prepared = laylark_serve::PreparedDesign::open_envelope_with_fetcher(
        env_json.as_bytes(),
        DesignOptions { checker: Some(checker), ..Default::default() },
        EnvelopeOptions::default(),
        &OfflineFetcher,
    )
    .unwrap();
    let b_env = budget(128 << 20);
    let mut env_design = Design::from_prepared(&b_env, prepared);
    assert_eq!(req_bytes(&mut env_design, "/gds"), req_bytes(&mut design, "/gds"));
    assert!(req_json(&mut env_design, "/replay").contains(r#""verified":true"#));
    assert_eq!(req_json(&mut env_design, "/manifest"), manifest_a);
    assert_eq!(req_json(&mut env_design, "/evidence"), evidence_a);
    assert_eq!(req_json(&mut env_design, "/report"), report_a);
}

#[test]
fn spilled_deferred_load_preserves_multi_root_md5s_netlists_and_external_gds() {
    let work = TempDir::new("deferred-meta-parity");
    let spill_dir = TempDir::new("deferred-meta-spill");
    fs::create_dir_all(work.0.join("app")).unwrap();
    fs::create_dir_all(work.0.join("lib_a")).unwrap();
    fs::create_dir_all(work.0.join("lib_b")).unwrap();
    fs::create_dir_all(work.0.join("ext_gds")).unwrap();

    // Create a minimal valid external GDS via Laylark itself.
    let seed_lyk = work.write(
        "seed.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class S(BaseTech):
    dbu = nm
    grid = nm
@cell(name="EXT_CELL", tech=S)
def ext_cell():
    place(box((0, 0), (6, 6)), layer=M1)
@entry(tech=S, dbu=nm, grid=nm)
def main():
    place(ext_cell())
"#,
    );
    let seed_b = budget(64 << 20);
    let mut seed = Design::open(&seed_b, seed_lyk, Default::default()).unwrap();
    let ext_gds_bytes = req_bytes(&mut seed, "/gds");
    fs::write(work.0.join("ext_gds/macro.gds"), &ext_gds_bytes).unwrap();

    // Two distinct logical roots both define `common.lyk` with different contents.
    work.write("lib_a/common.lyk", "from __future__ import laylark_0_2\nW_A = 4\n");
    work.write("lib_b/common.lyk", "from __future__ import laylark_0_2\nW_B = 8\n");
    work.write("app/top.sp", ".subckt TOP A B\nR1 A B 1k\n.ends\n");
    work.write(
        "app/main.lyk",
        r#"from __future__ import laylark_0_2
load("@lib_a/common.lyk", "W_A")
load("@lib_b/common.lyk", "W_B")
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="TOP", tech=T)
def top():
    for r in range(80):
        for c in range(40):
            x = c * 12
            y = r * 12
            place(box((x, y), (x + W_A, y + W_B)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"nl": "missing.sp"})
def main():
    nl = netlist("nl")
    place(top(), subckt=nl.subckts["TOP"])
    place(gds_file("macro.gds", layers={(1, 0): M1}))
"#,
    );
    let cfg_path = work.write(
        "eval-config.json",
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": { "path": "app", "mounts": { "lib_a": "lib_a", "lib_b": "lib_b" } },
    "lib_a": { "path": "lib_a" },
    "lib_b": { "path": "lib_b" }
  },
  "entry_root": "app",
  "entry_file": "main.lyk",
  "entry_name": "main",
  "gds_search_paths": ["ext_gds"],
  "netlist_map": { "nl": { "path": "top.sp", "format": "spice" } }
}"#,
    );
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 16 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 256 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let b = budget(128 << 20);
    let mut design = Design::open_config(
        &b,
        cfg_path,
        DesignOptions { spill: Some(spill_cfg), ..Default::default() },
    )
    .unwrap();
    assert!(design.is_sidecar_spilled());

    let Json::Object(load) = Json::parse(&req_json(&mut design, "/load")).unwrap() else {
        panic!("expected /load object");
    };
    assert_eq!(load.get("deferred_artifacts"), Some(&Json::Bool(true)));
    let Some(Json::Object(meta)) = load.get("meta") else {
        panic!("expected /load.meta");
    };
    let Some(load_source_inputs) = meta.get("source_inputs") else {
        panic!("expected /load.meta.source_inputs");
    };
    let Json::Object(evidence) = Json::parse(&req_json(&mut design, "/evidence")).unwrap() else {
        panic!("expected /evidence object");
    };
    assert_eq!(Some(load_source_inputs), evidence.get("source_inputs"));

    let Json::Object(si) = load_source_inputs else { panic!("expected source_inputs object") };
    let Some(Json::Array(sources)) = si.get("sources") else { panic!("expected sources array") };
    let find_md5 = |root: &str, file: &str| -> String {
        sources
            .iter()
            .find_map(|row| {
                let Json::Object(m) = row else { return None };
                if m.get("root") == Some(&Json::String(root.into()))
                    && m.get("file") == Some(&Json::String(file.into()))
                {
                    match m.get("md5") {
                        Some(Json::String(h)) => Some(h.clone()),
                        _ => None,
                    }
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("missing md5 for {root}/{file}"))
    };
    let md5_a = find_md5("lib_a", "common.lyk");
    let md5_b = find_md5("lib_b", "common.lyk");
    assert_eq!(md5_a.len(), 32);
    assert_eq!(md5_b.len(), 32);
    assert_ne!(md5_a, md5_b, "multi-root same-name files must retain distinct MD5s");
    assert!(
        matches!(si.get("external_gds"), Some(Json::Array(xs)) if !xs.is_empty()),
        "deferred /load.meta.source_inputs must retain external_gds"
    );
    assert!(
        matches!(si.get("netlists"), Some(Json::Array(xs)) if !xs.is_empty()),
        "deferred /load.meta.source_inputs must retain netlists"
    );

    drop(design);
    assert_dir_empty(&spill_dir.0);
}

#[test]
fn loose_spilled_lyk_check_manifest_and_refresh_without_duplicate_sidecar() {
    let work = TempDir::new("loose-spilled-work");
    let spill_dir = TempDir::new("loose-spilled-dir");
    let entry = work.write(
        "main.lyk",
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([M1])
@cell(name="TOP", tech=T)
def top():
    for r in range(100):
        for c in range(60):
            x = c * 10
            y = r * 10
            place(box((x, y), (x + 4, y + 4)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    );
    let checker: laylark_serve::OfflineChecker = |input| {
        assert!(!input.evidence.is_empty());
        assert!(!input.gds.is_empty());
        Ok(r#"{"status":"ok","findings":[]}"#.to_owned())
    };
    let spill_cfg = SpillConfig {
        memory_threshold_bytes: 16 * 1024,
        max_disk_bytes: 32 << 20,
        chunk_bytes: 64 * 1024,
        page_cache_bytes: 256 * 1024,
        dir: Some(spill_dir.0.clone()),
    };
    let b = budget(128 << 20);
    let mut design = Design::open(
        &b,
        entry,
        DesignOptions { spill: Some(spill_cfg), checker: Some(checker), ..Default::default() },
    )
    .unwrap();
    assert!(design.is_sidecar_spilled());

    let Response::Json(check_json) = design.request("/check", b"").unwrap() else {
        panic!("expected /check JSON");
    };
    assert!(check_json.contains(r#""status":"ok""#));
    assert!(req_json(&mut design, "/manifest").contains("logical_roots"));
    assert!(req_json(&mut design, "/evidence").contains("effective_dbu_um"));
    assert!(req_json(&mut design, "/report").contains("main"));

    assert!(design.refresh(true, &mut |_, _| Ok(())).unwrap());
    assert!(design.is_sidecar_spilled());
    let Response::Json(check2) = design.request("/check", b"").unwrap() else {
        panic!("expected /check JSON after refresh");
    };
    assert!(check2.contains(r#""status":"ok""#));

    drop(design);
    assert_dir_empty(&spill_dir.0);
}
