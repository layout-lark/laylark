#![cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
mod common;
#[path = "gds/hierarchy.rs"]
mod hierarchy_cases;
#[path = "gds/parallel.rs"]
mod parallel_cases;
use laylark_raster::{
    Budget, Layer, Quality,
    engine::{Engine, Message, Part, Progress},
};
use laylark_record::{
    Bounds,
    graph::Extent,
    sidecar::{BlockKind, Json, Sidecar},
};
use laylark_serve::{Config, GdsDesign, Response, Scene, Server, run_query};
use laylark_view::{
    budget::Usage,
    session::{control, *},
};
use std::{fs, path::PathBuf, time::Instant};

struct File(PathBuf);
impl File {
    fn new(label: &str, bytes: &[u8]) -> Self {
        Self::named(label, "direct.gds", bytes)
    }
    fn named(label: &str, name: &str, bytes: &[u8]) -> Self {
        let dir = std::env::temp_dir().join(format!("laylark-gds-{label}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        Self(path)
    }
}
impl Drop for File {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
        fs::remove_dir(self.0.parent().unwrap()).unwrap();
    }
}

fn rec(code: u8, kind: u8, p: &[u8]) -> Vec<u8> {
    [&u16::try_from(4 + p.len()).unwrap().to_be_bytes()[..], &[code, kind], p].concat()
}
fn library(cells: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut g = [
        rec(0, 2, &600u16.to_be_bytes()),
        rec(1, 2, &[0; 24]),
        rec(2, 6, b"LL"),
        rec(
            3,
            5,
            &[
                0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
                0x5a, 0x53,
            ],
        ),
    ]
    .concat();
    for cell in cells {
        g.extend(cell);
    }
    g.extend(rec(4, 0, &[]));
    g
}
fn cell(name: &[u8], elements: Vec<u8>) -> Vec<u8> {
    [rec(5, 2, &[0; 24]), rec(6, 6, name), elements, rec(7, 0, &[])].concat()
}
fn xy(points: &[i32]) -> Vec<u8> {
    rec(16, 3, &points.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<_>>())
}
fn polygons(count: i32) -> Vec<u8> {
    let mut bytes = vec![];
    for i in 0..count {
        let x = i % 400 * 20;
        let y = i / 400 * 20;
        bytes.extend([0, 4, 8, 0, 0, 6, 13, 2, 0, 1, 0, 6, 14, 2, 0, 0, 0, 44, 16, 3]);
        for v in [x, y, x + 10, y, x + 10, y + 10, x, y + 10, x, y] {
            bytes.extend(v.to_be_bytes());
        }
        bytes.extend([0, 4, 17, 0]);
    }
    bytes
}
fn reference(n: u16, extra: Vec<u8>) -> Vec<u8> {
    let mut bytes =
        [rec(if n == 0 { 10 } else { 11 }, 0, &[]), rec(18, 6, b"LEAF"), extra].concat();
    if n == 0 {
        bytes.extend(xy(&[4, 4]));
    } else {
        let span = i32::from(n) * 10000;
        bytes.extend(rec(19, 2, &n.to_be_bytes().repeat(2)));
        bytes.extend(xy(&[4, 4, 4 + span, 4, 4, 4 + span]));
    }
    bytes.extend(rec(17, 0, &[]));
    bytes
}
fn hierarchy(count: i32, n: u16, extra: Vec<u8>) -> Vec<u8> {
    library([cell(b"TOP\0", reference(n, extra)), cell(b"LEAF", polygons(count))])
}
fn budget() -> Budget<'static> {
    Budget::new(Usage { limit: 4 << 30, ..Default::default() }, None).unwrap()
}
fn json(scene: &mut dyn Scene, path: &str) -> String {
    let Response::Json(s) = scene.request(path, &[]).unwrap() else { panic!() };
    Json::parse(&s).unwrap();
    s
}

#[test]
fn library_metadata_errors_and_refresh() {
    let b = budget();
    let f = File::new("metadata", &library([cell(b"AA", vec![]), cell(b"\xffB", vec![])]));
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let m = json(&mut d, "/manifest");
    assert!(m.contains(r#""hex":"ff42""#) && m.contains(r#""utf8":"AA""#));
    let evidence = json(&mut d, "/evidence");
    assert_eq!(evidence.matches(r#"{"num":"1","den":"1000"}"#).count(), 2, "{evidence}");
    let bytes = d.query_sidecar().unwrap();
    let side = Sidecar::open(&bytes, u64::MAX).unwrap();
    let idx = side.content_index(u64::MAX).unwrap().unwrap();
    assert!(idx.structures.values().all(|s| s.pages.is_empty()));
    let stored = side.load_graph(u64::MAX).unwrap();
    assert_eq!(stored.graph().roots(), [1, 2]);
    stored.identities(u64::MAX).unwrap().unwrap().validate(stored.graph()).unwrap();
    assert!(!d.refresh(false, &mut |_, _| panic!()).unwrap());
    for (input, msg) in [
        (library([]), "no structures"),
        (library([cell(b"LEAF", reference(0, vec![]))]), "cycle"),
        (library([cell(b"OK", vec![]), cell(b"LEAF", reference(0, vec![]))]), "cycle"),
        (library([cell(b"XX", reference(0, vec![]))]), "absent"),
    ] {
        fs::write(&f.0, input).unwrap();
        assert!(d.refresh(true, &mut |_, _| panic!()).is_err());
        let status = json(&mut d, "/status");
        assert!(status.contains(msg) && status.contains(r#""stale":true"#), "{status}");
        assert_eq!(json(&mut d, "/manifest"), m);
    }
    fs::write(&f.0, hierarchy(1, 0, vec![])).unwrap();
    assert!(d.refresh(false, &mut |_, _| Err(laylark_raster::Error::Capacity)).is_err());
    assert_eq!(json(&mut d, "/manifest"), m);
    assert!(d.poll());
    assert!(!d.poll());
    assert!(json(&mut d, "/status").contains(r#""generation":"2""#));
    assert!(json(&mut d, "/manifest").contains(r#""gen_id":"gen:1""#));
    assert!(d.refresh(true, &mut |_, _| Ok(())).unwrap());
}

#[test]
fn watch_uses_metadata_and_force_bypasses_it() {
    let b = budget();
    let g = hierarchy(1, 0, vec![]);
    let file = File::new("watch", &g);
    let mut d = GdsDesign::new(&b, file.0.clone()).unwrap();
    let modified = fs::metadata(&file.0).unwrap().modified().unwrap();
    fs::write(&file.0, vec![0; g.len()]).unwrap();
    fs::File::options().write(true).open(&file.0).unwrap().set_modified(modified).unwrap();
    assert!(!d.refresh(false, &mut |_, _| panic!()).unwrap());
    assert!(d.refresh(true, &mut |_, _| panic!()).is_err());
    let Response::Data(bytes) = d.request("/gds", &[]).unwrap() else { panic!() };
    assert_eq!(bytes.as_ref(), g);
}

#[test]
fn companion_and_external_blob_ranges() {
    let mut leaf = polygons(1);
    leaf.truncate(leaf.len() - 4);
    for i in 1..=5 {
        leaf.extend(rec(43, 2, &[0, i]));
        leaf.extend(rec(44, 6, &[b'X'; 60000]));
    }
    leaf.extend(rec(17, 0, &[]));
    let g = library([cell(b"LEAF", leaf), cell(b"TOP\0", reference(0, vec![]).repeat(40000))]);
    let f = File::new("spill", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let bytes = d.query_sidecar().unwrap();
    let side = Sidecar::open(&bytes, u64::MAX).unwrap();
    assert!(side.blocks().iter().any(|b| b.is(BlockKind::CompanionIndex)));
    let index = side.content_index(u64::MAX).unwrap().unwrap();
    assert!(index.packed.values().all(|b| b.length < 262144));
    let leaf = index.load_segment(&side, index.structures[&1].segment, u64::MAX).unwrap();
    assert!(!index.packed.contains_key(&leaf.directory()[0].hash));
    let stored = side.load_graph(u64::MAX).unwrap();
    let top = &index.structures[&2];
    let seg = index.load_segment(&side, top.segment, u64::MAX).unwrap();
    assert!(top.pages.len() > 1);
    for (i, r) in top.pages.iter().enumerate() {
        let entry = &seg.directory()[i];
        assert_eq!(r.end - r.start, entry.element_count * 28);
        let edges =
            stored.placements(2, u32::try_from(i).unwrap(), &seg, u64::MAX).unwrap().unwrap();
        assert_eq!(edges.len() as u64, entry.element_count);
        assert_eq!(edges[0].extent, Extent::Known(Bounds { min: [4, 4], max: [14, 14] }));
    }
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let j = Json::parse(&ask(1, 1, EXACT)).unwrap();
    let r = run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(
        r.contains(r#""status":"ok""#)
            && r.contains(r#""raw":null"#)
            && r.contains(r#""area":"100""#),
        "{r}"
    );
}

const OFFER: Offer = Offer {
    lldb_version: 1,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    filter_groups: true,
    electrical: laylark_record::display::Capabilities {
        connectivity: false,
        assertions: false,
        check_full: false,
    },
};
fn view() -> Viewport {
    let one = Ratio { num: 1, den: 1 };
    Viewport {
        device_box: Bounds { min: [0; 2], max: [128; 2] },
        credit: 256 << 20,
        grid: Grid {
            center: [Ratio { num: 64, den: 1 }; 2],
            dbu_per_pixel: one,
            dpr: one,
            offset: [0; 2],
            cross_width: 1,
            halo: false,
        },
    }
}
const TILES: Target = Target::Tiles { plane_mask: ALL_PLANES };
fn begin(target: Target, id: u64, view_id: u64) -> Begin {
    Begin {
        key: Key { stamp: Stamp { revision: 1, view: view_id }, request: id, tx_id: id },
        expected: None,
        scope: Scope {
            target,
            layer: Layer(1, 0),
            group: 0,
            step: 1,
            covered_box: view().device_box,
        },
    }
}
fn render(d: &mut dyn Scene, e: &mut Engine<'_>, target: Target, id: u64) -> usize {
    let begin = begin(target, id, 1);
    let (plan, feed) = d.prepare(begin, view()).unwrap();
    if target == Target::Vectors && plan.steps.is_empty() {
        assert!(plan.steps.is_empty());
        for part in plan.parts {
            let Part::Page(page) = part else { panic!() };
            assert_eq!(page.offset, [0; 2]);
            assert_eq!(page.transform, Default::default());
        }
    } else {
        assert_eq!(plan.steps, [1, 2, 4, 8, 16]);
    }
    let len = plan.parts.len();
    let mut run = e.start(begin, plan).unwrap();
    loop {
        match run.advance(begin.key, feed).unwrap() {
            Progress::Pending => {}
            Progress::Ready(p) => {
                assert_eq!(p.report.scope, begin.scope);
                assert!(!p.batch.frames().is_empty());
                return len;
            }
            Progress::Missing(n) => feed.supply(n).unwrap(),
            _ => panic!("unexpected retry"),
        }
    }
}

#[test]
fn local_vectors_for_general_transforms_and_large_arrays() {
    for (n, extra) in [
        (200, vec![]),
        (0, [rec(26, 1, &[0, 0]), rec(28, 5, &[0x42, 0x2d, 0, 0, 0, 0, 0, 0])].concat()),
        (0, [rec(26, 1, &[0, 0]), rec(27, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0])].concat()),
        (0, rec(26, 1, &[0, 6])),
    ] {
        let f = File::new("local", &hierarchy(1, n, extra));
        let b = budget();
        let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
        let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
        assert_eq!(render(&mut d, &mut e, Target::Vectors, 1), 1);
        if n == 200 {
            assert_eq!(render(&mut d, &mut e, TILES, 2), 1);
        }
    }
}

#[test]
fn world_parts_and_fractional_pitch() {
    let b = budget();
    let mut g = hierarchy(1, 2, vec![]);
    let f = File::new("pitch", &g);
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut full = view();
    full.grid.dbu_per_pixel.num = 200;
    let (plan, _) = d.prepare(begin(Target::Vectors, 1, 1), full).unwrap();
    assert_eq!(plan.parts.len(), 4);
    assert!(!plan.steps.is_empty());
    let offsets: Vec<_> = plan
        .parts
        .iter()
        .map(|p| match p {
            Part::Page(p) => p.offset,
            _ => panic!(),
        })
        .collect();
    assert!(offsets.contains(&[10004, 10004]));
    let end = g.windows(4).position(|w| w == 20004i32.to_be_bytes()).unwrap();
    g[end + 3] += 1;
    fs::write(&f.0, g).unwrap();
    d.invalidate().unwrap();
    let (plan, _) = d.prepare(begin(Target::Vectors, 2, 1), view()).unwrap();
    assert!(plan.steps.is_empty());
    assert_eq!(plan.parts.len(), 1);
}

const PICK: &str = r#""op":"pick","root":2,"window":["6","6","6","6"],"layers":[[1,0]],"mode":"through","limit":4,"max_depth":8,"path_scratch":"1048576""#;
const EXACT: &str = r#""op":"exact","node":1,"ordinal":"0""#;
fn ask(id: u64, view: u64, fields: &str) -> String {
    format!(r#"{{"revision":"1","view":"{view}","request":"{id}","group":0,{fields}}}"#)
}

#[test]
fn direct_server() {
    let g = hierarchy(1, 0, vec![]);
    let f = File::new("server", &g);
    let server = Server::gds(Config::default(), f.0.clone(), [1; 32]).unwrap();
    let reply = common::post(&server, "exchange", 1, "", 200);
    let Json::Object(j) = Json::parse(std::str::from_utf8(&reply).unwrap()).unwrap() else {
        panic!()
    };
    let Json::String(key) = &j["key"] else { panic!() };
    let call = |method: &str, path: &str, body: &str, status| {
        let host = server.addr();
        common::call(
            &server,
            &format!(
                "{method} /{path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nAuthorization: Bearer {key}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
            status,
        )
    };
    for (path, field) in [
        ("load", "has_inventory"),
        ("inventory", "ownBbox"),
        ("manifest", "external_gds"),
        ("evidence", "effective_grid_um"),
        ("report", "completed"),
        ("status", "recorded_base"),
    ] {
        let reply = call("GET", path, "", 200);
        assert_eq!(reply, call("POST", path, "", 200));
        let text = std::str::from_utf8(&reply).unwrap();
        Json::parse(text).unwrap();
        assert!(text.contains(field));
    }
    assert_eq!(call("GET", "gds", "", 200), g);
    assert!(call("GET", "record", "", 200).starts_with(b"LLRC"));
    for path in ["save", "entry"] {
        call("POST", path, "{}", 403);
    }
    for path in ["check", "source", "file", "replay", "replay_interval"] {
        call("POST", path, "{}", 404);
    }
    let mut v = String::new();
    view().write_json(&mut v).unwrap();
    let control = |body: &str| call("POST", "control", body, 200);
    control(&format!(
        r#"{{"op":"open","request":"1","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"viewport":{v}}}"#
    ));
    control(&v.replacen(r#""op":"view""#, r#""op":"view","request":"2""#, 1));
    for (id, target) in [(3, Target::Vectors), (4, TILES)] {
        let packet = control(&Message::Begin(begin(target, id, 2), Quality::Exact).to_string());
        assert!(packet.windows(4).any(|s| s == b"LLDB"), "{:?}", String::from_utf8_lossy(&packet));
    }
    for (id, fields, expected) in [
        (5, PICK, r#""kind":"el""#),
        (6, EXACT, r#""status":"ok""#),
        (7, r#""op":"source","tier":"default","node":1,"ordinal":"0""#, "unavailable"),
        (
            8,
            r#""op":"search","tier":"resident","file":"workspace/main.lyk","lines":[1,2],"limit":10,"offset":"0""#,
            "unavailable",
        ),
    ] {
        let reply = String::from_utf8(control(&ask(id, 2, fields))).unwrap();
        assert!(reply.contains(expected), "{reply}");
    }
}

#[test]
fn stress_large_gds() {
    let g = hierarchy(165000, 100, vec![]);
    assert!(g.len() >= 10 * 1024 * 1024);
    let file = File::new("stress", &g);
    let b = budget();
    let start = Instant::now();
    let mut d = GdsDesign::new(&b, file.0.clone()).unwrap();
    let load = start.elapsed();
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let start = Instant::now();
    let pages = render(&mut d, &mut e, Target::Vectors, 1);
    let vectors = start.elapsed();
    let start = Instant::now();
    let tiles = render(&mut d, &mut e, TILES, 2);
    let bitmap = start.elapsed();
    assert_eq!((pages, tiles), (1, 1));
    let size = d.query_sidecar().unwrap().len();
    assert!(size < g.len() / 100);
    let mut time = |id, fields, expected: &str| {
        let json = Json::parse(&ask(id, 1, fields)).unwrap();
        let ticket = control::ticket(&json).unwrap();
        let start = Instant::now();
        let reply = run_query(&mut e, &b, ticket, &json, d.query_source()).unwrap();
        let elapsed = start.elapsed();
        assert!(reply.contains(expected), "{reply}");
        elapsed
    };
    let pick = time(3, PICK, r#""kind":"el""#);
    let exact = time(4, EXACT, r#""status":"ok""#);
    eprintln!(
        "165000 polygons, 100x100 AREF, GDS={} B, LLRC={} B, load={load:?}, vectors ({pages} pages)={vectors:?}, bitmap ({tiles} pages)={bitmap:?}, pick={pick:?}, exact={exact:?}",
        g.len(),
        size
    );
}

#[test]
fn automatic_bitmap_at_fit_then_vectors_on_zoom() {
    let mut g = hierarchy(1, 200, vec![]);
    let from = xy(&[0, 0, 10, 0, 10, 10, 0, 10, 0, 0]);
    let to = xy(&[0, 0, 5000, 0, 5000, 5000, 0, 5000, 0, 0]);
    let pos = g.windows(from.len()).position(|s| s == from).unwrap();
    g[pos..pos + to.len()].copy_from_slice(&to);
    let file = File::new("auto", &g);
    let b = budget();
    let mut d = GdsDesign::open(&b, file.0.clone()).unwrap();
    let mut full = view();
    full.grid.dbu_per_pixel.num = 16_000;
    full.grid.center = [Ratio { num: 995_004, den: 1 }; 2];
    let mut engine = Engine::open(&b, full, OFFER, OFFER, Default::default()).unwrap();
    let begin = begin(Target::Vectors, 1, 1);
    let (plan, feed) = d.prepare(begin, full).unwrap();
    assert_eq!(plan.admission, laylark_record::cache::Admission::Bitmap);
    assert_eq!(plan.parts.len(), 40000);
    let mut run = engine.start(begin, plan).unwrap();
    loop {
        match run.advance(begin.key, feed).unwrap() {
            Progress::Pending => {}
            Progress::Missing(n) => feed.supply(n).unwrap(),
            Progress::Ready(p) => {
                assert!(matches!(p.report.scope.target, Target::Tiles { .. }));
                assert!(!p.batch.frames().is_empty());
                break;
            }
            _ => panic!("unexpected retry"),
        }
    }
    drop(run);
    let (plan, _) = d.prepare(begin, view()).unwrap();
    assert_eq!(plan.admission, laylark_record::cache::Admission::Cached);
    assert_eq!(plan.parts.len(), 1);
}

fn node_refs(scene: &mut dyn Scene, node: u32, offset: usize, limit: usize) -> Vec<Json> {
    let body = format!(r#"{{"node":{node},"offset":{offset},"limit":{limit}}}"#);
    let Response::Json(s) = scene.request("/node_refs", body.as_bytes()).unwrap() else { panic!() };
    let Json::Object(mut m) = Json::parse(&s).unwrap() else { panic!() };
    assert_eq!(m["node"], Json::Number(node.to_string()));
    assert_eq!(m["offset"], Json::Number(offset.to_string()));
    let Json::Array(rows) = m.remove("refs").unwrap() else { panic!() };
    rows
}

#[test]
fn inventory_v2_round_trips_every_reference_against_paginated_wire() {
    use laylark_gds::real8::Real8;
    use laylark_num::Num;

    let mut refs = Vec::new();
    for flags in [0u16, 2, 0x8000, 0x8002] {
        for angle in [0, 90, 180, 270] {
            let extra = [
                rec(26, 1, &flags.to_be_bytes()),
                rec(27, 5, &Real8::encode_exact(&Num::ONE).unwrap().bytes()),
                rec(28, 5, &Real8::encode_exact(&Num::from(angle)).unwrap().bytes()),
            ]
            .concat();
            refs.extend(reference(0, extra));
        }
    }
    refs.extend(reference(2, vec![]));
    refs.extend(reference(
        0,
        [rec(26, 1, &[0, 0]), rec(27, 5, &[0x41, 0x18, 0, 0, 0, 0, 0, 0])].concat(),
    ));
    refs.extend(reference(
        0,
        [rec(26, 1, &[0, 0]), rec(28, 5, &[0x42, 0x2d, 0, 0, 0, 0, 0, 0])].concat(),
    ));
    refs.extend(sref_to(b"LEAF", -21, 37).repeat(8192 - 19));
    let b = budget();
    for count in [8192, 8193] {
        if count > 8192 {
            refs.extend(reference(0, vec![]));
        }
        let f = File::new(
            "compact",
            &library([cell(b"LEAF", polygons(1)), cell(b"TOP0", refs.clone())]),
        );
        let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
        let Json::Object(mut inv) = Json::parse(&json(&mut d, "/inventory")).unwrap() else {
            panic!()
        };
        let Json::Array(mut cells) = inv.remove("structs").unwrap() else { panic!() };
        let Json::Object(mut top) = cells.pop().unwrap() else { panic!() };
        let Json::Array(mut decoded) = top.remove("refs").unwrap() else { panic!() };
        if count == 8192 {
            assert!(!inv.contains_key("inventoryVersion") && !top.contains_key("srefs"));
            assert_eq!(decoded.len(), count);
            continue;
        }
        assert_eq!(inv["inventoryVersion"], Json::Number("2".into()));
        assert_eq!(decoded.len(), 3);
        let Json::Array(flat) = top.remove("srefs").unwrap() else { panic!() };
        assert_eq!(flat.len(), (count - 3) * 5);
        for row in flat.chunks_exact(5) {
            let [ord, child, bits, x, y] = std::array::from_fn(|i| {
                let Json::Number(n) = &row[i] else { panic!() };
                n.parse::<i64>().unwrap()
            });
            let flags = ((bits & 4) << 13) | ((bits & 8) >> 2);
            let angle = (bits & 3) * 90;
            decoded.push(Json::parse(&format!(r#"{{"ordinal":"{ord}","s":{child},"strans":{flags},"origin":[{x},{y}],"mag":1,"magExact":"1","angle":{angle},"angleExact":"{angle}"}}"#)).unwrap());
        }
        decoded.sort_by_key(|row| {
            let Json::Object(row) = row else { panic!() };
            let Json::String(n) = &row["ordinal"] else { panic!() };
            n.parse::<u64>().unwrap()
        });
        for (i, expected) in decoded.chunks(500).enumerate() {
            assert_eq!(node_refs(&mut d, 2, i * 500, 999), expected);
        }
        assert!(node_refs(&mut d, 2, count, 1).is_empty());
        assert!(matches!(
            d.request("/node_refs", br#"{"node":2,"offset":0,"limit":1,"revision":"2"}"#),
            Err(409)
        ));
        assert!(matches!(
            d.request("/node_refs", br#"{"node":2,"offset":-1,"limit":1}"#),
            Err(400)
        ));
    }
}

#[test]
fn disk_references_are_resolved_for_zoom_and_pick() {
    let mut refs = reference(0, vec![]).repeat(50001);
    for (i, chunk) in refs.chunks_exact_mut(28).enumerate() {
        chunk[16..20].copy_from_slice(&(4 + i32::try_from(i).unwrap() * 1024).to_be_bytes());
    }
    let f = File::new("disk", &library([cell(b"LEAF", polygons(1)), cell(b"TOP0", refs)]));
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let summary = json(&mut d, "/inventory");
    assert!(summary.contains(r#""refsOnDisk":true,"refCount":50001,"refs":[]"#), "{summary}");
    assert!(!summary.contains("elements"));
    assert!(!summary.contains("inventoryVersion"));
    let page = node_refs(&mut d, 2, 1023, 3);
    assert_eq!(page.len(), 3);
    for (row, i) in page.iter().zip(1023..1026) {
        let Json::Object(row) = row else { panic!() };
        assert_eq!(row["ordinal"], Json::String(i.to_string()));
        assert_eq!(
            row["origin"],
            Json::Array(vec![Json::Number((4 + i * 1024).to_string()), Json::Number("4".into())])
        );
    }
    assert_eq!(node_refs(&mut d, 2, 50000, 500).len(), 1);
    assert!(node_refs(&mut d, 2, 50001, 500).is_empty());
    let (plan, _) = d.prepare(begin(Target::Vectors, 1, 1), view()).unwrap();
    assert_eq!(plan.parts.len(), 1);
    assert_eq!(plan.admission, laylark_record::cache::Admission::Bitmap);
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let j = Json::parse(&ask(1, 1, PICK)).unwrap();
    let r = run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(r.contains(r#""kind":"el""#), "{r}");
    let mut absent = begin(Target::Vectors, 2, 1);
    absent.scope.layer = Layer(2, 0);
    assert!(d.prepare(absent, view()).unwrap().0.parts.is_empty());
}

#[test]
fn inventory_exact_and_fractional_fields() {
    let extra = [
        rec(26, 1, &[0, 0]),
        rec(27, 5, &[0x41, 0x18, 0, 0, 0, 0, 0, 0]),
        rec(28, 5, &[0x42, 0x2d, 0, 0, 0, 0, 0, 0]),
    ]
    .concat();
    let file = File::new("inventory", &hierarchy(1, 3, extra));
    let b = budget();
    let mut d = GdsDesign::new(&b, file.0.clone()).unwrap();
    let s = json(&mut d, "/inventory");
    for field in [
        r#""mag":1.5,"magExact":null"#,
        r#""angle":45,"angleExact":"45""#,
        r#""cols":3,"rows":3,"arefPoints""#,
        r#""ranges":[[0,0]]"#,
        r#""physical":{"0":["1,0"]}"#,
    ] {
        assert!(s.contains(field), "{s}");
    }
}

fn poly_on(layer: u16, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<u8> {
    [
        rec(8, 0, &[]),
        rec(13, 2, &layer.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        xy(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
        rec(17, 0, &[]),
    ]
    .concat()
}

fn sref_to(name: &[u8], x: i32, y: i32) -> Vec<u8> {
    [rec(10, 0, &[]), rec(18, 6, name), xy(&[x, y]), rec(17, 0, &[])].concat()
}

fn pick_req(req: u64, root: u32, window: [i64; 4], layer: [u16; 2]) -> String {
    format!(
        r#"{{"op":"pick","revision":"1","view":"1","request":"{req}","group":0,"root":{root},"window":["{}","{}","{}","{}"],"layers":[[{},{}]],"mode":"through","limit":8,"max_depth":16,"path_scratch":"1048576"}}"#,
        window[0], window[1], window[2], window[3], layer[0], layer[1]
    )
}

#[test]
fn prepare_pick_clears_stale_selected_across_windows() {
    // BIG0 has 50,001 disk-backed SREFs of LEAF (layer 1/0) at x = 4 + i*1024.
    // TOP0 places BIG0 at (0, 0) and a separate non-disk cell MARK (layer 2/0) at (500000, 500000).
    let mut refs = reference(0, vec![]).repeat(50001);
    for (i, chunk) in refs.chunks_exact_mut(28).enumerate() {
        chunk[16..20].copy_from_slice(&(4 + i32::try_from(i).unwrap() * 1024).to_be_bytes());
    }
    let g = library([
        cell(b"LEAF", polygons(1)),
        cell(b"MARK", poly_on(2, 0, 0, 100, 100)),
        cell(b"BIG0", refs),
        cell(b"TOP0", [sref_to(b"BIG0", 0, 0), sref_to(b"MARK", 500_000, 500_000)].concat()),
    ]);
    let f = File::new("stale-pick", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut d, "/inventory");
    assert!(inv.contains(r#""refsOnDisk":true"#), "{inv}");
    let root = {
        let parsed = Json::parse(&inv).unwrap();
        let Json::Object(fields) = parsed else { panic!() };
        let Json::Array(roots) = &fields["roots"] else { panic!() };
        let Json::Number(n) = &roots[0] else { panic!() };
        n.parse::<u32>().unwrap()
    };

    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let mut do_pick = |req: u64, win: [i64; 4], layer: [u16; 2]| {
        let raw = pick_req(req, root, win, layer);
        let j = Json::parse(&raw).unwrap();
        run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap()
    };

    // 1) Pick in disk-backed window around (4, 4) on layer 1/0 -> populates self.selected.
    let r1 = do_pick(1, [4, 4, 14, 14], [1, 0]);
    assert!(r1.contains(r#""kind":"el""#), "first disk pick must hit: {r1}");

    // 2) Pick on layer 2/0 (not in any disk chunk -> early return in prepare_pick) at (500000, 500000).
    // Before P1 #1 fix, stale self.selected lacked MARK and returned 0 hits!
    let r2 = do_pick(2, [500_000, 500_000, 500_100, 500_100], [2, 0]);
    assert!(r2.contains(r#""kind":"el""#), "non-disk layer pick after disk pick must hit: {r2}");

    // 3) Pick in a second, far-away disk window (i = 40000 -> x = 4 + 40000*1024 = 40_960_004).
    let far_x = 4 + 40_000 * 1024;
    let r3 = do_pick(3, [far_x, 4, far_x + 10, 14], [1, 0]);
    assert!(r3.contains(r#""kind":"el""#), "second disjoint disk window pick must hit: {r3}");

    // 4) Pick an empty region on layer 1/0 (select returns None -> early return), then re-pick layer 2/0.
    let r4 = do_pick(4, [-50_000, -50_000, -49_900, -49_900], [1, 0]);
    assert!(r4.contains(r#""hits":[]"#), "empty region must have no hits: {r4}");
    let r5 = do_pick(5, [500_000, 500_000, 500_100, 500_100], [2, 0]);
    assert!(
        r5.contains(r#""kind":"el""#),
        "layer 2/0 pick after empty disk pick must still hit: {r5}"
    );
}

#[test]
fn target_page_loads_offset_subcell_in_both_gds_and_lyk_designs() {
    use laylark_serve::{Design, DesignOptions};

    let run_page_tx = |scene: &mut dyn Scene,
                       engine: &mut Engine<'_>,
                       node: u32,
                       page: u32,
                       req: u64,
                       layer: Layer| {
        let mut bg = begin(Target::Page { node, page, kinds: VECTOR_KINDS }, req, req);
        bg.scope.layer = layer;
        let (plan, feed) = scene.prepare(bg, view()).unwrap();
        assert_eq!(plan.parts.len(), 1);
        assert_eq!(plan.admission, laylark_record::cache::Admission::Cached);
        let mut run = engine.start(bg, plan).unwrap();
        loop {
            match run.advance(bg.key, feed).unwrap() {
                Progress::Pending => {}
                Progress::Missing(n) => feed.supply(n).unwrap(),
                Progress::Ready(p) => {
                    assert_eq!(
                        p.report.scope.target,
                        Target::Page { node, page, kinds: VECTOR_KINDS }
                    );
                    assert!(
                        !p.batch.frames().is_empty(),
                        "Target::Page must deliver local vector frames"
                    );
                    break;
                }
                _ => panic!("unexpected retry"),
            }
        }
    };

    // Part 1: GdsDesign with SUB placed far away at (500_000, 500_000) while viewport sits at local [0..100].
    let g = library([
        cell(b"SUB0", poly_on(1, 0, 0, 100, 100)),
        cell(b"TOP0", sref_to(b"SUB0", 500_000, 500_000)),
    ]);
    let f = File::new("offset-page-gds", &g);
    let b = budget();
    let mut gds_design = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut gds_design, "/inventory");
    let sub_node = {
        let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
        let Json::Array(structs) = &fields["structs"] else { panic!() };
        structs
            .iter()
            .find_map(|s| {
                let Json::Object(m) = s else { return None };
                if matches!(m.get("name"), Some(Json::String(n)) if n == "SUB0")
                    && let Some(Json::Number(id)) = m.get("node")
                {
                    return id.parse::<u32>().ok();
                }
                None
            })
            .expect("SUB0 node id")
    };
    // Confirm world-clipped Target::Vectors at local origin misses the offset subcell,
    // whereas Target::Page delivers its exact local page!
    let (clipped, _) = gds_design.prepare(begin(Target::Vectors, 1, 1), view()).unwrap();
    assert!(clipped.parts.is_empty(), "world-clipped vectors at origin should miss offset subcell");
    let mut engine = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    run_page_tx(&mut gds_design, &mut engine, sub_node, 0, 1, Layer(1, 0));

    // Reject invalid page / node / kinds cleanly.
    assert!(
        gds_design
            .prepare(
                begin(Target::Page { node: sub_node, page: 99, kinds: VECTOR_KINDS }, 2, 2),
                view()
            )
            .is_err()
    );
    assert!(
        gds_design
            .prepare(begin(Target::Page { node: 9999, page: 0, kinds: VECTOR_KINDS }, 2, 2), view())
            .is_err()
    );
    assert!(
        gds_design
            .prepare(begin(Target::Page { node: sub_node, page: 0, kinds: 1 }, 2, 2), view())
            .is_err()
    );

    // Part 2: Design (.lyk) with @cell sub placed at (500_000, 500_000) while viewport sits at local [0..100].
    let lyk_src = "\
from __future__ import laylark_0_2
M1 = layer(1, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name=\"sub\", tech=T)
def sub():
    place(box((0, 0), (100, 100)), layer=M1)

@cell(name=\"top\", tech=T)
def top():
    place(sub(), x=500000, y=500000)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
";
    let lyk_file = File::named("offset-page-lyk", "main.lyk", lyk_src.as_bytes());
    let mut lyk_design = Design::open(&b, lyk_file.0.clone(), DesignOptions::default()).unwrap();
    let lyk_inv = json(&mut lyk_design, "/inventory");
    let lyk_sub_node = {
        let Json::Object(fields) = Json::parse(&lyk_inv).unwrap() else { panic!() };
        let Json::Array(structs) = &fields["structs"] else { panic!() };
        structs
            .iter()
            .find_map(|s| {
                let Json::Object(m) = s else { return None };
                if matches!(m.get("name"), Some(Json::String(n)) if n == "sub")
                    && let Some(Json::Number(id)) = m.get("node")
                {
                    return id.parse::<u32>().ok();
                }
                None
            })
            .expect("sub node id in .lyk inventory")
    };
    let mut lyk_engine = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    run_page_tx(&mut lyk_design, &mut lyk_engine, lyk_sub_node, 0, 1, Layer(1, 0));
}

#[test]
fn offscreen_disk_root_does_not_pollute_scaled_root_vectors_or_pick() {
    let mut scaled_ref = rec(10, 0, &[]);
    scaled_ref.extend(rec(18, 6, b"LEAF"));
    scaled_ref.extend(rec(26, 1, &[0, 0]));
    // 2.0x magnification in GDS REAL8.
    scaled_ref.extend(rec(27, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]));
    scaled_ref.extend(xy(&[0, 0]));
    scaled_ref.extend(rec(17, 0, &[]));

    // 50,001 SREFs placed far off-screen at x = 10_000_000+ so BIG_ROOT spills to disk chunks.
    let mut offscreen_refs = Vec::with_capacity(50_001 * 28);
    for i in 0..50_001i32 {
        offscreen_refs.extend(sref_to(b"LEAF", 10_000_000 + i * 20, 0));
    }

    let g = library([
        cell(b"LEAF", poly_on(1, 0, 4, 14, 14)),
        cell(b"SCALED", scaled_ref),
        cell(b"BIG_OFFSCREEN0", offscreen_refs),
    ]);
    let f = File::new("offscreen-disk-isolation", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut d, "/inventory");
    assert!(inv.contains(r#""refsOnDisk":true"#), "{inv}");
    let scaled_node = {
        let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
        let Json::Array(structs) = &fields["structs"] else { panic!() };
        structs
            .iter()
            .find_map(|s| {
                let Json::Object(m) = s else { return None };
                if matches!(m.get("name"), Some(Json::String(n)) if n == "SCALED")
                    && let Some(Json::Number(id)) = m.get("node")
                {
                    return id.parse::<u32>().ok();
                }
                None
            })
            .expect("SCALED node id")
    };

    // Viewport at origin [0..128]: BIG_OFFSCREEN is off-screen, so SCALED falls back to local vectors cleanly.
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let parts = render(&mut d, &mut e, Target::Vectors, 1);
    assert!(parts >= 1, "local vector fallback must deliver LEAF page");

    // Pick on SCALED root at scaled polygon [8..28] must succeed without touching BIG_OFFSCREEN's disk chunks.
    let raw = pick_req(2, scaled_node, [8, 8, 28, 28], [1, 0]);
    let j = Json::parse(&raw).unwrap();
    let reply = run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(
        reply.contains(r#""stage":"exact""#) && reply.contains(r#""kind":"el""#),
        "pick on SCALED root must hit cleanly: {reply}"
    );
}

#[test]
fn multi_external_blobs_on_single_page_render_without_retry_exhaustion() {
    let make_large_boundary = |idx: u8| {
        let x = i32::from(idx) * 20;
        let mut el = poly_on(1, 0, x, x + 10, 10);
        el.truncate(el.len() - 4); // strip ENDEL
        for prop in 1..=5u8 {
            el.extend(rec(43, 2, &[0, prop]));
            el.extend(rec(44, 6, &vec![b'A' + idx; 60_000]));
        }
        el.extend(rec(17, 0, &[]));
        el
    };
    let mut elements = Vec::new();
    for i in 0..4u8 {
        elements.extend(make_large_boundary(i));
    }
    let g = library([cell(b"BLOBS0", elements)]);
    let f = File::new("multi-blobs", &g);

    let post_control = |srv: &Server, body: &str| common::post(srv, "control", 2, body, 200);
    let mut v = String::new();
    view().write_json(&mut v).unwrap();
    let open_req = format!(
        r#"{{"op":"open","request":"1","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"viewport":{v}}}"#
    );

    // 1) GdsDesign via full Server HTTP control: succeeds on the VERY FIRST tx_begin (0 RetryWithNewKey!).
    let path = f.0.clone();
    let server = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(GdsDesign::new(b, path.clone()).unwrap()),
    )
    .unwrap();
    common::post(&server, "exchange", 1, "", 200);
    post_control(&server, &open_req);
    let first = post_control(
        &server,
        &Message::Begin(begin(Target::Vectors, 2, 1), Quality::Exact).to_string(),
    );
    assert!(
        first.windows(4).any(|w| w == b"LLDB"),
        "GdsDesign multi-blob page should render on first tx_begin: {:?}",
        String::from_utf8_lossy(&first)
    );

    // 2) Design (.lyk) importing the 4-blob GDS: succeeds after at most 1 RetryWithNewKey (not 4!).
    let dir = std::env::temp_dir().join(format!("laylark-multi-blob-lyk-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("blobs.gds"), &g).unwrap();
    let main_lyk = dir.join("main.lyk");
    fs::write(
        &main_lyk,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="TOP", tech=T)
def top():
    place(gds_file("blobs.gds", prefix="B_", layers={(1, 0): layer(1, 0)}))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    let entry_path = main_lyk.clone();
    let lyk_server = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::new(b, entry_path.clone()).unwrap()),
    )
    .unwrap();
    common::post(&lyk_server, "exchange", 1, "", 200);
    post_control(&lyk_server, &open_req);
    let r1 = post_control(
        &lyk_server,
        &Message::Begin(begin(Target::Vectors, 2, 1), Quality::Exact).to_string(),
    );
    assert!(
        String::from_utf8_lossy(&r1).contains("RetryWithNewKey"),
        "first Design tx_begin triggers single RetryWithNewKey"
    );
    let r2 = post_control(
        &lyk_server,
        &Message::Begin(begin(Target::Vectors, 3, 1), Quality::Exact).to_string(),
    );
    assert!(
        r2.windows(4).any(|w| w == b"LLDB"),
        "second Design tx_begin must deliver LLDB with all 4 blobs preloaded: {:?}",
        String::from_utf8_lossy(&r2)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn absolute_strans_preserves_bbox_and_bitmap_coverage() {
    // STRANS = 6 (abs_angle | abs_mag), unit mag, 0 deg angle.
    let g = hierarchy(1, 0, rec(26, 1, &[0, 6]));
    let f = File::new("abs-strans", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut d, "/inventory");
    assert!(inv.contains(r#""nonD4":0"#), "D4 abs STRANS must not count as nonD4: {inv}");
    let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
    let Json::Array(structs) = &fields["structs"] else { panic!() };
    let top = structs
        .iter()
        .find(|s| matches!(s, Json::Object(m) if matches!(m.get("name"), Some(Json::String(n)) if n == "TOP")))
        .expect("TOP struct");
    let Json::Object(top_m) = top else { panic!() };
    assert!(
        matches!(top_m.get("bbox"), Some(Json::Array(arr)) if arr.len() == 4),
        "TOP with abs STRANS must retain a known conservative bbox: {inv}"
    );
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    assert_eq!(render(&mut d, &mut e, Target::Vectors, 1), 1);
    assert_eq!(render(&mut d, &mut e, TILES, 2), 1);
}

#[test]
fn generated_design_inventory_preserves_place_seq_and_origins_digest() {
    use laylark_serve::{Design, DesignOptions};

    let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (10, 10)), layer=M1)

@cell(name="top", tech=T)
def top():
    place(leaf(), x=0, y=0)
    place(leaf(), x=20, y=0)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let f = File::named("inv-prov", "main.lyk", src.as_bytes());
    let b = budget();
    let mut d = Design::open(&b, f.0.clone(), DesignOptions::default()).unwrap();
    let inv = json(&mut d, "/inventory");
    assert!(inv.contains(r#""place_seq":""#), "compact /inventory must keep place_seq: {inv}");
    assert!(
        inv.contains(r#""originsDigest":""#),
        "compact /inventory must emit originsDigest for Replay: {inv}"
    );
    let refs = node_refs(&mut d, 1, 0, 2);
    assert!(refs.iter().any(|r| matches!(r, Json::Object(m) if m.contains_key("place_seq"))));
    // Verify originsDigest equals BLAKE3 of the sidecar DefaultProvenance block bytes.
    let Response::Data(sidecar_bytes) = d.request("/record", &[]).unwrap() else { panic!() };
    let slice = sidecar_bytes.as_ref();
    let side = Sidecar::open(&slice, slice.len() as u64).unwrap();
    let index = side.content_index(slice.len() as u64).unwrap().unwrap();
    let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
    let Json::Array(structs) = &fields["structs"] else { panic!() };
    let mut checked = 0usize;
    for s in structs {
        let Json::Object(m) = s else { continue };
        let Some(Json::Number(node_s)) = m.get("node") else { continue };
        let node: u32 = node_s.parse().unwrap();
        if let Some(&block) = index.provenance.get(&node) {
            let expected =
                laylark_record::Hash::of(&side.block_bytes(block as usize, u64::MAX).unwrap())
                    .to_string();
            assert_eq!(m.get("originsDigest"), Some(&Json::String(expected)));
            checked += 1;
        }
    }
    assert!(checked > 0, "must verify at least one originsDigest");
}

#[test]
fn pick_with_more_than_256_layers_succeeds() {
    let mut elems = Vec::new();
    for layer in 1..=260u16 {
        elems.extend(poly_on(layer, 0, 0, 20, 20));
    }
    let g = library([cell(b"MANY_LAYERS0", elems)]);
    let f = File::new("260-layers", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let layers_json: String =
        (1..=260u16).map(|l| format!("[{l},0]")).collect::<Vec<_>>().join(",");
    let req = format!(
        r#"{{"op":"pick","revision":"1","view":"1","request":"1","group":0,"root":1,"window":["5","5","15","15"],"layers":[{layers_json}],"mode":"through","limit":64,"max_depth":8,"path_scratch":"65536"}}"#
    );
    let j = Json::parse(&req).unwrap();
    let reply = run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(
        reply.contains(r#""stage":"exact""#) && reply.contains(r#""kind":"el""#),
        "260-layer pick must succeed: {reply}"
    );
}

#[test]
fn pick_with_dedup_layers_returns_all_overlapping_layers_without_truncation() {
    let mut elems = Vec::new();
    for i in 0..90i32 {
        elems.extend(poly_on(1, 0, 0, 10 + i, 10));
    }
    for layer in 2..=12u16 {
        elems.extend(poly_on(layer, 0, 0, 500, 500));
    }
    let g = library([cell(b"DENSE_STACK2", elems)]);
    let f = File::new("dense-stack-dedup", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let layers_json: String =
        (1..=13u16).map(|l| format!("[{l},0]")).collect::<Vec<_>>().join(",");
    let req = format!(
        r#"{{"op":"pick","revision":"1","view":"1","request":"1","group":0,"root":1,"window":["5","5","5","5"],"layers":[{layers_json}],"mode":"through","limit":64,"max_depth":8,"path_scratch":"65536","dedup_layers":true}}"#
    );
    let j = Json::parse(&req).unwrap();
    let reply = run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(reply.contains(r#""stage":"exact""#), "unexpected reply: {reply}");
    assert!(reply.contains(r#""truncated":false"#), "must not truncate: {reply}");
    for layer in 1..=12u16 {
        assert!(
            reply.contains(&format!(r#""layers":[[{layer},0]]"#)),
            "missing layer {layer}/0 in dedup reply: {reply}"
        );
    }
    assert!(!reply.contains(r#""layers":[[13,0]]"#), "absent layer 13/0 must not appear: {reply}");
}

#[test]
fn six_thousand_independent_roots_open_in_linear_time() {
    let cells: Vec<Vec<u8>> =
        (0..6000u32).map(|i| cell(format!("C{i:05}").as_bytes(), vec![])).collect();
    let g = library(cells);
    let f = File::new("6000-roots", &g);
    let b = budget();
    let t0 = Instant::now();
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let elapsed = t0.elapsed();
    let limit_secs = if cfg!(debug_assertions) { 30.0 } else { 3.0 };
    assert!(
        elapsed.as_secs_f64() < limit_secs,
        "6,000 roots took too long ({elapsed:?} >= {limit_secs}s)"
    );
    let bytes = d.query_sidecar().unwrap();
    let side = Sidecar::open(&bytes, u64::MAX).unwrap();
    let stored = side.load_graph(u64::MAX).unwrap();
    assert_eq!(stored.graph().roots().len(), 6000);
}

#[test]
fn non_utf8_structure_names_remain_distinct_in_inventory() {
    let g = library([cell(b"\xffX", vec![]), cell(b"\xfeX", vec![])]);
    let f = File::new("non-utf8-names", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut d, "/inventory");
    let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
    let Json::Array(structs) = &fields["structs"] else { panic!() };
    assert_eq!(structs.len(), 2);
    let mut names = Vec::new();
    let mut hexes = Vec::new();
    for s in structs {
        let Json::Object(m) = s else { panic!() };
        let Some(Json::String(name)) = m.get("name") else { panic!() };
        let Some(Json::String(hex)) = m.get("nameHex") else { panic!("missing nameHex: {inv}") };
        names.push(name.clone());
        hexes.push(hex.clone());
    }
    assert_ne!(names[0], names[1], "non-UTF-8 display names must remain distinct: {names:?}");
    assert!(
        hexes.contains(&"ff58".to_string()) && hexes.contains(&"fe58".to_string()),
        "{hexes:?}"
    );
}

#[test]
fn exact_near_32kib_raw_boundary_falls_back_without_overflow() {
    // Build a BOUNDARY whose total raw size is 32,574 bytes (just below MAX_REPLY/2 = 32,768),
    // so hex-encoding + JSON envelope would exceed MAX_REPLY = 65,536 without checkpoint rollback.
    let mut boundary = poly_on(1, 0, 0, 10, 10);
    boundary.truncate(boundary.len() - 4); // strip ENDEL
    let target_len = 32_574usize;
    let remaining = target_len - boundary.len() - 4 - 6 - 4; // ENDEL(4) + PROPATTR(6) + PROPVALUE hdr(4)
    boundary.extend(rec(43, 2, &[0, 1]));
    boundary.extend(rec(44, 6, &vec![b'P'; remaining]));
    boundary.extend(rec(17, 0, &[]));
    assert_eq!(boundary.len(), target_len);

    let g = library([cell(b"NEAR32K0", boundary)]);
    let f = File::new("near-32k-exact", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let j = Json::parse(&ask(1, 1, EXACT)).unwrap();
    let reply = run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(
        reply.contains(r#""status":"ok""#)
            && reply.contains(r#""raw":null"#)
            && reply.contains(r#""raw_bytes":32574"#)
            && reply.contains(r#""area":"100""#),
        "near-32 KiB raw exact reply must fall back cleanly instead of Reduce: {reply}"
    );
}

#[test]
fn nested_offscreen_disk_branch_does_not_block_vectors_or_pick() {
    let make_scaled_ref = |target: &[u8], x: i32, y: i32| {
        let mut r = rec(10, 0, &[]);
        r.extend(rec(18, 6, target));
        r.extend(rec(26, 1, &[0, 0]));
        r.extend(rec(27, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0])); // 2.0x
        r.extend(xy(&[x, y]));
        r.extend(rec(17, 0, &[]));
        r
    };
    let mut big_refs = Vec::with_capacity(50_001 * 28);
    for i in 0..50_001i32 {
        big_refs.extend(sref_to(b"LEAF", 10_000_000 + i * 20, 0));
    }

    // Case A: ROOT -> MID0 -> {visible 2x LEAF @ origin, offscreen BIG0 @ x >= 10_000_000}
    let mut mid_elems = make_scaled_ref(b"LEAF", 0, 0);
    mid_elems.extend(sref_to(b"BIG0", 0, 0));
    let g_a = library([
        cell(b"LEAF", poly_on(1, 0, 4, 14, 14)),
        cell(b"BIG0", big_refs.clone()),
        cell(b"MID0", mid_elems),
        cell(b"ROOT", sref_to(b"MID0", 0, 0)),
    ]);
    let f_a = File::new("nested-offscreen-disk-a", &g_a);
    let b = budget();
    let mut d_a = GdsDesign::new(&b, f_a.0.clone()).unwrap();
    let inv_a = json(&mut d_a, "/inventory");
    assert!(inv_a.contains(r#""diskLayers":["1,0"]"#), "BIG0 must emit diskLayers: {inv_a}");
    let root_a = {
        let Json::Object(fields) = Json::parse(&inv_a).unwrap() else { panic!() };
        let Json::Array(roots) = &fields["roots"] else { panic!() };
        let Json::Number(n) = &roots[0] else { panic!() };
        n.parse::<u32>().unwrap()
    };
    let mut e_a = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    assert!(
        render(&mut d_a, &mut e_a, Target::Vectors, 1) >= 1,
        "ROOT -> MID0 -> (2x LEAF, offscreen BIG0) must render local vectors"
    );
    let raw_a = pick_req(2, root_a, [8, 8, 28, 28], [1, 0]);
    let j_a = Json::parse(&raw_a).unwrap();
    let reply_a =
        run_query(&mut e_a, &b, control::ticket(&j_a).unwrap(), &j_a, d_a.query_source()).unwrap();
    assert!(
        reply_a.contains(r#""stage":"exact""#) && reply_a.contains(r#""kind":"el""#),
        "pick on visible 2x LEAF with nested offscreen BIG0 must succeed: {reply_a}"
    );

    // Case B: ROOT -> 2x MID0 -> {visible LEAF @ origin, offscreen BIG0 @ x >= 10_000_000}
    let mut mid_b_elems = sref_to(b"LEAF", 0, 0);
    mid_b_elems.extend(sref_to(b"BIG0", 0, 0));
    let g_b = library([
        cell(b"LEAF", poly_on(1, 0, 4, 14, 14)),
        cell(b"BIG0", big_refs.clone()),
        cell(b"MID0", mid_b_elems),
        cell(b"ROOT", make_scaled_ref(b"MID0", 0, 0)),
    ]);
    let f_b = File::new("nested-offscreen-disk-b", &g_b);
    let mut d_b = GdsDesign::new(&b, f_b.0.clone()).unwrap();
    let inv_b = json(&mut d_b, "/inventory");
    let root_b = {
        let Json::Object(fields) = Json::parse(&inv_b).unwrap() else { panic!() };
        let Json::Array(roots) = &fields["roots"] else { panic!() };
        let Json::Number(n) = &roots[0] else { panic!() };
        n.parse::<u32>().unwrap()
    };
    let mut e_b = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    assert!(
        render(&mut d_b, &mut e_b, Target::Vectors, 1) >= 1,
        "ROOT -> 2x MID0 -> (visible LEAF, offscreen BIG0) must render local vectors"
    );
    let raw_b = pick_req(2, root_b, [8, 8, 28, 28], [1, 0]);
    let j_b = Json::parse(&raw_b).unwrap();
    let reply_b =
        run_query(&mut e_b, &b, control::ticket(&j_b).unwrap(), &j_b, d_b.query_source()).unwrap();
    assert!(
        reply_b.contains(r#""stage":"exact""#) && reply_b.contains(r#""kind":"el""#),
        "pick on ROOT -> 2x MID0 -> visible LEAF must prune offscreen BIG0: {reply_b}"
    );

    // Case C: Overlapping window hitting BOTH 2x LEAF and on-screen disk chunk in BIG0!
    let mut overlap_big = Vec::with_capacity(50_001 * 28);
    for i in 0..50_001i32 {
        // Place last ref right at origin (4, 4) so it lands in a disk chunk overlapping 2x LEAF.
        let x = if i == 50_000 { 4 } else { 10_000_000 + i * 20 };
        overlap_big.extend(sref_to(b"LEAF", x, 4));
    }
    let mut mid_c_elems = make_scaled_ref(b"LEAF", 0, 0);
    mid_c_elems.extend(sref_to(b"BIG0", 0, 0));
    let g_c = library([
        cell(b"LEAF", poly_on(1, 0, 4, 14, 14)),
        cell(b"BIG0", overlap_big),
        cell(b"MID0", mid_c_elems),
        cell(b"ROOT", sref_to(b"MID0", 0, 0)),
    ]);
    let f_c = File::new("nested-overlap-disk-c", &g_c);
    let mut d_c = GdsDesign::new(&b, f_c.0.clone()).unwrap();
    let inv_c = json(&mut d_c, "/inventory");
    let root_c = {
        let Json::Object(fields) = Json::parse(&inv_c).unwrap() else { panic!() };
        let Json::Array(roots) = &fields["roots"] else { panic!() };
        let Json::Number(n) = &roots[0] else { panic!() };
        n.parse::<u32>().unwrap()
    };
    let mut e_c = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    // Point (12, 12) lies inside BOTH 2x LEAF ([8..28]x[8..28]) and disk LEAF ([8..18]x[8..18]).
    let raw_c = pick_req(2, root_c, [12, 12, 12, 12], [1, 0]);
    let j_c = Json::parse(&raw_c).unwrap();
    let reply_c =
        run_query(&mut e_c, &b, control::ticket(&j_c).unwrap(), &j_c, d_c.query_source()).unwrap();
    let Json::Object(parsed_c) = Json::parse(&reply_c).unwrap() else { panic!() };
    let Json::Array(hits_c) = &parsed_c["hits"] else { panic!("{reply_c}") };
    assert_eq!(
        hits_c.len(),
        2,
        "overlapping pick hitting both 2x LEAF and disk BIG0 must return BOTH hits: {reply_c}"
    );
}

#[test]
fn design_33_multi_page_external_blobs_render_in_one_retry() {
    let make_large_boundary = |idx: u16| {
        let x = i32::from(idx) * 20;
        let mut el = poly_on(1, 0, x, x + 10, 10);
        el.truncate(el.len() - 4);
        for prop in 1..=5u8 {
            el.extend(rec(43, 2, &[0, prop]));
            el.extend(rec(44, 6, &vec![b'A' + (idx % 26) as u8; 60_000]));
        }
        el.extend(rec(17, 0, &[]));
        el
    };
    let mut cells = Vec::new();
    let mut top_refs = Vec::new();
    for i in 0..33u16 {
        let name = format!("B{i:03}");
        cells.push(cell(name.as_bytes(), make_large_boundary(i)));
        top_refs.extend(sref_to(name.as_bytes(), 0, 0));
    }
    cells.push(cell(b"ALL330", top_refs));
    let g = library(cells);

    let dir = std::env::temp_dir().join(format!("laylark-33-blobs-lyk-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("blobs33.gds"), &g).unwrap();
    let main_lyk = dir.join("main.lyk");
    fs::write(
        &main_lyk,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="TOP", tech=T)
def top():
    place(gds_file("blobs33.gds", prefix="B_", layers={(1, 0): layer(1, 0)}))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    let entry_path = main_lyk.clone();
    let srv = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::new(b, entry_path.clone()).unwrap()),
    )
    .unwrap();
    let post_control = |body: &str| common::post(&srv, "control", 2, body, 200);
    let mut v = String::new();
    view().write_json(&mut v).unwrap();
    let open_req = format!(
        r#"{{"op":"open","request":"1","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"viewport":{v}}}"#
    );
    common::post(&srv, "exchange", 1, "", 200);
    post_control(&open_req);
    let r1 =
        post_control(&Message::Begin(begin(Target::Vectors, 2, 1), Quality::Exact).to_string());
    assert!(
        String::from_utf8_lossy(&r1).contains("RetryWithNewKey"),
        "first Design tx_begin must return single RetryWithNewKey"
    );
    let r2 =
        post_control(&Message::Begin(begin(Target::Vectors, 3, 1), Quality::Exact).to_string());
    assert!(
        r2.windows(4).any(|w| w == b"LLDB"),
        "second Design tx_begin must deliver LLDB with all 33 cross-page blobs preloaded: {:?}",
        String::from_utf8_lossy(&r2)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tight_budget_exact_ignores_unrelated_page_external_blobs_on_first_call() {
    let mut elements = poly_on(1, 0, 0, 10, 10);
    for i in 0..12u8 {
        let mut el = poly_on(2, 0, 0, 10, 10);
        el.truncate(el.len() - 4);
        for prop in 1..=5u8 {
            el.extend(rec(43, 2, &[0, prop]));
            el.extend(rec(44, 6, &vec![b'A' + i; 60_000]));
        }
        el.extend(rec(17, 0, &[]));
        elements.extend(el);
    }
    let g = library([cell(b"TIGHT0", elements)]);
    let f = File::new("tight-budget-exact", &g);
    // 2 MiB budget: 12 x 300 KB external blobs on layer 2/0 cannot all fit, but the
    // 1/0 rectangle on the same page MUST succeed on the VERY FIRST exact query.
    let tight = Budget::new(Usage { limit: 2 << 20, ..Default::default() }, None).unwrap();
    let mut d = GdsDesign::new(&tight, f.0.clone()).unwrap();
    let mut e = Engine::open(&tight, view(), OFFER, OFFER, Default::default()).unwrap();
    let j = Json::parse(&ask(1, 1, EXACT)).unwrap();
    let reply =
        run_query(&mut e, &tight, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
    assert!(
        reply.contains(r#""status":"ok""#) && reply.contains(r#""area":"100""#),
        "first exact query on 1/0 rect must succeed under 2 MiB budget despite 12 x 300KB 2/0 blobs: {reply}"
    );
}

#[test]
fn deep_70_layer_abs_strans_preserves_tight_bbox_and_bitmap() {
    let mut cells = vec![cell(b"LEAF", poly_on(1, 0, 0, 10, 10))];
    let mut prev = b"LEAF".to_vec();
    for i in 0..70u32 {
        let name = format!("N{i:03}");
        let mut r = rec(10, 0, &[]);
        r.extend(rec(18, 6, &prev));
        r.extend(rec(26, 1, &[0, 6])); // flags = 6 (abs_angle | abs_mag)
        r.extend(xy(&[0, 0]));
        r.extend(rec(17, 0, &[]));
        cells.push(cell(name.as_bytes(), r));
        prev = name.into_bytes();
    }
    let g = library(cells);
    let f = File::new("deep-70-abs-strans", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut d, "/inventory");
    let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
    let Json::Array(roots) = &fields["roots"] else { panic!() };
    let Json::Number(root_s) = &roots[0] else { panic!() };
    let Json::Array(structs) = &fields["structs"] else { panic!() };
    let root_obj = structs
        .iter()
        .find(|s| matches!(s, Json::Object(m) if m.get("node") == Some(&Json::Number(root_s.clone()))))
        .expect("root struct");
    let Json::Object(root_m) = root_obj else { panic!() };
    assert_eq!(
        root_m.get("bbox"),
        Some(&Json::Array(vec![
            Json::Number("-10".into()),
            Json::Number("-10".into()),
            Json::Number("10".into()),
            Json::Number("10".into()),
        ])),
        "70-layer flags=6 chain must keep tight L_inf bbox [-10,-10,10,10]: {inv}"
    );

    // Bitmap coverage at zoom steps 2, 8, 16, 32 must all succeed without Reduce.
    for (idx, zoom) in [2u32, 8, 16, 32].into_iter().enumerate() {
        let mut zv = view();
        zv.grid.center = [Ratio { num: 5, den: 1 }, Ratio { num: 5, den: 1 }];
        zv.grid.dbu_per_pixel = Ratio { num: 1, den: zoom };
        let mut ev = Engine::open(&b, zv, OFFER, OFFER, Default::default()).unwrap();
        let bgn = begin(TILES, (idx + 1) as u64, 1);
        let (plan, feed) = d.prepare(bgn, zv).unwrap();
        assert_eq!(plan.parts.len(), 1, "expected 1 part at zoom {zoom}");
        let mut run = ev.start(bgn, plan).unwrap();
        loop {
            match run.advance(bgn.key, feed).unwrap() {
                Progress::Pending => {}
                Progress::Ready(p) => {
                    assert!(
                        !p.batch.frames().is_empty(),
                        "expected non-empty tiles at zoom {zoom}"
                    );
                    break;
                }
                Progress::Missing(n) => feed.supply(n).unwrap(),
                _ => panic!("unexpected retry at zoom {zoom}"),
            }
        }
    }
}

#[test]
fn inventory_emits_page_bounds_for_large_cells_and_layer_runs_for_generated_lyk() {
    use laylark_serve::{Design, DesignOptions};

    // 1) >16 pages GDS leaf emits pageBounds array matching directory length.
    // Pack 36 inline ~240 KiB elements (~8.6 MiB -> >16 x 512 KiB pages) quickly.
    let prop_val = vec![b'P'; 60_000];
    let mut big_elems = Vec::with_capacity(36 * 245_000);
    for i in 0..36i32 {
        let x = i * 100;
        let mut el = poly_on(1, 0, x, x + 50, 50);
        el.truncate(el.len() - 4);
        for p in 1..=4u8 {
            el.extend(rec(43, 2, &[0, p]));
            el.extend(rec(44, 6, &prop_val));
        }
        el.extend(rec(17, 0, &[]));
        big_elems.extend(el);
    }
    let g = library([cell(b"PAGED0", big_elems)]);
    let f = File::new("paged-bounds", &g);
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let inv = json(&mut d, "/inventory");
    let Json::Object(fields) = Json::parse(&inv).unwrap() else { panic!() };
    let Json::Array(structs) = &fields["structs"] else { panic!() };
    let Json::Object(s0) = &structs[0] else { panic!() };
    let Json::Number(pages_n) = &s0["pages"] else { panic!() };
    let page_count: usize = pages_n.parse().unwrap();
    assert!(page_count > 16, "expected >16 pages, got {page_count}");
    let Some(Json::Array(pb)) = s0.get("pageBounds") else {
        panic!("expected pageBounds on >16-page struct: {inv}");
    };
    assert_eq!(pb.len(), page_count);
    assert!(matches!(pb[0], Json::Array(ref arr) if arr.len() == 4));

    // 2) Generated .lyk emits exact RLE layerRuns distinguishing mixed layers on the same page.
    let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="mixed", tech=T)
def mixed():
    place(box((0, 0), (10, 10)), layer=M1)
    place(box((20, 0), (30, 10)), layer=M1)
    place(box((40, 0), (50, 10)), layer=M2)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(mixed())
"#;
    let lf = File::named("inv-layer-runs", "main.lyk", src.as_bytes());
    let mut ld = Design::open(&b, lf.0.clone(), DesignOptions::default()).unwrap();
    let linv = json(&mut ld, "/inventory");
    assert!(
        linv.contains(r#""layerRuns":"#),
        "generated .lyk /inventory must emit layerRuns: {linv}"
    );
    let Json::Object(lfields) = Json::parse(&linv).unwrap() else { panic!() };
    let Json::Array(lstructs) = &lfields["structs"] else { panic!() };
    let mixed = lstructs
        .iter()
        .find(|s| matches!(s, Json::Object(m) if matches!(m.get("name"), Some(Json::String(n)) if n == "mixed")))
        .expect("mixed struct");
    let Json::Object(mm) = mixed else { panic!() };
    let Some(Json::Array(runs)) = mm.get("layerRuns") else { panic!("{linv}") };
    assert_eq!(
        runs.len(),
        2,
        "two M1 shapes then one M2 shape should compress to 2 RLE runs: {linv}"
    );
}

#[test]
fn exact_reports_shape_and_raw_path_kind() {
    let mut shapes = polygons(1);
    for property in [false, true] {
        shapes.extend(
            [
                rec(9, 0, &[]),
                rec(13, 2, &[0, 1]),
                rec(14, 2, &[0, 0]),
                rec(15, 3, &4i32.to_be_bytes()),
                xy(&[0, 0, 5, 0, 5, 8]),
            ]
            .concat(),
        );
        if property {
            shapes.extend([rec(43, 2, &[0, 1]), rec(44, 6, b"OK")].concat());
        }
        shapes.extend(rec(17, 0, &[]));
    }
    let file = File::new("geometry", &library([cell(b"AA", shapes)]));
    let b = budget();
    let mut d = GdsDesign::new(&b, file.0.clone()).unwrap();
    let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    for (i, kind) in
        [r#""kind":"rectangle""#, r#""kind":"path""#, r#""rawKind":"path""#].into_iter().enumerate()
    {
        let j = Json::parse(&ask(
            1 + i as u64,
            1,
            &format!(r#""op":"exact","node":1,"ordinal":"{i}""#),
        ))
        .unwrap();
        let reply =
            run_query(&mut e, &b, control::ticket(&j).unwrap(), &j, d.query_source()).unwrap();
        assert!(reply.contains(kind), "{reply}");
        if i > 0 {
            assert!(reply.contains(r#""width":4"#));
        }
    }
}
