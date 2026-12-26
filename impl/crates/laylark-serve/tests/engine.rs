#![cfg(not(target_arch = "wasm32"))]
//! W26 pressure ladder over an actual loopback socket, with lazy segment/page delivery.
mod common;
#[path = "common/pick.rs"]
mod pick;
#[path = "common/queries.rs"]
mod queries;

#[test]
fn retained_queries() {
    use std::fs;
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let dir = Temp(std::env::temp_dir().join(format!("laylark-query-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let entry = dir.0.join("main.lyk");
    for ending in ["\r", "\r\n", "\n"] {
        fs::write(&entry, queries::dense(ending)).unwrap();
        let file = entry.clone();
        let server = Server::start(
            Config::default(),
            [1; 32],
            || Ok([2; 32]),
            move |b| Box::new(laylark_serve::Design::new(b, file).unwrap()),
        )
        .unwrap();
        open(&server, Config::default().memory);
        queries::regressions(1, &post(&server, "record", 2, "", 200), |body, status| {
            String::from_utf8_lossy(&post(&server, "control", 2, body, status)).into_owned()
        });
    }
    fs::write(&entry, queries::DESIGN).unwrap();
    let file = entry.clone();
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::new(b, file).unwrap()),
    )
    .unwrap();
    let read = r#"{"root":"workspace","file":"main.lyk"}"#;
    post(&s, "file", 2, read, 403);
    open(&s, Config::default().memory);
    post(&s, "file", 2, "{", 400);
    post(&s, "file", 2, read, 200);
    let ask = |body: &str, status| String::from_utf8(post(&s, "control", 2, body, status)).unwrap();
    queries::check(1, ask);
    // A display begin cannot reuse an accepted query ID, even with a
    // fresh transaction ID. Reject before preparing any display pages.
    post(&s, "control", 2, &intent(1, 1, 1), 409);
    fs::write(dir.0.join("a.gds"), post(&s, "gds", 2, "", 200)).unwrap();
    fs::write(entry, queries::IMPORT).unwrap();
    let r = ask(r#"{"op":"invalidate"}"#, 200);
    let Json::Object(j) = Json::parse(&r).unwrap() else { panic!() };
    let Json::String(revision) = &j["revision"] else { panic!() };
    queries::external(revision.parse().unwrap(), ask);
}
use common::*;
use laylark_raster::{Budget, Error, Quality, Result, engine::*};
use laylark_record::{
    Bounds, CompactElement, Hash, Layer, Segment, SegmentBuilder,
    cache::Admission,
    display::{Capabilities, DisplayBlock, Payload},
    graph::Placement,
    sidecar::Json,
};
use laylark_serve::{Config, Feed, Scene, Server};
use laylark_view::{
    budget::{Class, InputBytes, Lease, Usage},
    query::{Need, Store},
    session::*,
    traverse::Inventory,
    vector::Limits,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const OFFER: Offer = Offer {
    lldb_version: 1,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    filter_groups: true,
    electrical: Capabilities { connectivity: false, assertions: false, check_full: false },
};
const AREA: Bounds = Bounds { min: [0, 0], max: [32, 32] };
const LAYER: Layer = Layer(3, 1);
fn view() -> Viewport {
    let one = Ratio { num: 1, den: 1 };
    Viewport {
        device_box: AREA,
        credit: 200_000,
        grid: Grid {
            center: [Ratio { num: 16, den: 1 }; 2],
            dbu_per_pixel: one,
            dpr: one,
            offset: [0, 0],
            cross_width: 1,
            halo: false,
        },
    }
}

struct Data<'a> {
    seg: Segment,
    bytes: Vec<u8>,
    blob: Option<Vec<u8>>,
    pin: Lease<'a>,
    loaded: usize,
    fail_blob: bool,
    calls: Arc<AtomicUsize>,
}
impl Inventory for Data<'_> {
    fn segment(&self, _: u32, _: Hash) -> Option<&Segment> {
        (self.loaded >= 1).then_some(&self.seg)
    }
    fn has_page(&self, _: Hash) -> bool {
        self.loaded >= 2
    }
    fn companion(&self, _: u32, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for Data<'_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        if !self.has_page(h) {
            return None;
        }
        if h == self.seg.directory()[0].hash {
            return InputBytes::pinned(&self.pin, &self.bytes).ok();
        }
        if self.loaded < 3 {
            return None;
        }
        InputBytes::pinned(&self.pin, self.blob.as_ref()?).ok()
    }
}
impl Feed for Data<'_> {
    fn supply(&mut self, need: Need) -> Result<()> {
        if self.fail_blob && matches!(need, Need::Blob(_)) {
            return Err(Error::Backpressure);
        }
        match (self.loaded, need) {
            (0, Need::Segment(1, Some(h))) => assert_eq!(h, self.seg.hash()),
            (1, Need::Page(1, 0, h)) => assert_eq!(h, self.seg.directory()[0].hash),
            (2, Need::Blob(h)) => assert_eq!(h, Hash::of(self.blob.as_ref().unwrap())),
            _ => return Err(Error::Stale),
        }
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.loaded += 1;
        Ok(())
    }
}
struct Fixture<'a> {
    data: Data<'a>,
    parts: [Part<'static>; 1],
}
fn fixture<'a>(b: &'a Budget<'a>, calls: Arc<AtomicUsize>) -> Fixture<'a> {
    make_fixture(b, calls, None)
}
fn make_fixture<'a>(
    b: &'a Budget<'a>,
    calls: Arc<AtomicUsize>,
    blob: Option<Vec<u8>>,
) -> Fixture<'a> {
    let mut bytes = vec![];
    let mut builder = SegmentBuilder::new(|_, page: &[u8]| {
        if page.len() <= 256 * 1024 {
            bytes.extend_from_slice(page);
        }
        Ok(())
    });
    if let Some(raw) = &blob {
        builder.push_gds_element(raw).unwrap();
    } else {
        for _ in 0..8 {
            builder
                .push_compact(CompactElement::Boundary {
                    layer: LAYER,
                    points: &[[3, 3], [29, 3], [29, 29], [3, 29], [3, 3]],
                })
                .unwrap();
        }
    }
    let seg = builder.finish().unwrap();
    let pin =
        b.reserve(Class::Pinned, (bytes.len() + blob.as_ref().map_or(0, Vec::len)) as u64).unwrap();
    let page = Page {
        node: 1,
        segment: seg.hash(),
        page_hash: seg.directory()[0].hash,
        page: 0,
        transform: Orientation::default(),
        offset: [0, 0],
    };
    Fixture {
        data: Data { seg, bytes, blob, pin, loaded: 0, fail_blob: false, calls },
        parts: [Part::Page(page)],
    }
}
impl Scene for Fixture<'_> {
    fn prepare(&mut self, _: Begin, _: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)> {
        Ok((
            Plan {
                parts: &self.parts,
                content: Hash::of(b"revision policy 1"),
                tile_samples: [32, 32],
                steps: &[1, 2, 4, 8],
                admission: Admission::Cached,
                work: 20_000_000,
                limits: Limits {
                    frame_bytes: 96,
                    path_scratch: 8192,
                    unit_scale: true,
                    work: 100_000,
                },
                preview: None,
            },
            &mut self.data,
        ))
    }
}

fn expect_packet(mut bytes: &[u8], publication: &Publication<'_>) {
    for msg in publication.messages() {
        let lengths = std::array::from_fn::<_, 2, _>(|i| {
            u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()) as usize
        });
        bytes = &bytes[8..];
        for (n, expected) in
            lengths.into_iter().zip([msg.to_string().as_bytes(), msg.binary().unwrap_or_default()])
        {
            assert_eq!(&bytes[..n], expected);
            assert!(bytes[n..n.next_multiple_of(8)].iter().all(|b| *b == 0));
            bytes = &bytes[n.next_multiple_of(8)..];
        }
    }
    assert!(bytes.is_empty());
}

fn open(server: &Server, limit: u64) -> String {
    exchange(server);
    let mut viewport = String::new();
    view().write_json(&mut viewport).unwrap();
    let open = format!(
        r#"{{"op":"open","request":"31","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"viewport":{viewport}}}"#
    );
    for invalid in ["0", "031", "18446744073709551616"] {
        post(server, "control", 2, &open.replace("\"31\"", &format!("\"{invalid}\"")), 400);
    }
    let response = post(server, "control", 2, &open, 200);
    check_reply(&response, 31, 1, limit);
    viewport.replacen(r#""op":"view""#, r#""op":"view","request":"34""#, 1)
}

fn check_reply(bytes: &[u8], request: u64, view: u64, limit: u64) {
    let expected = format!(
        r#"{{"op":"reply","request":"{request}","revision":"1","view":"{view}","limit":"{limit}","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}}}}"#
    );
    assert_eq!(
        Json::parse(std::str::from_utf8(bytes).unwrap()).unwrap(),
        Json::parse(&expected).unwrap()
    );
}

#[test]
fn full_pressure_ladder() {
    let mut seen = [false; 4];
    for limit in [40_000, 2600, 1600, 1350, 1260, 1200, 1100, 900, 400] {
        let calls = Arc::new(AtomicUsize::new(0));
        let requests = calls.clone();
        let server = Server::start(
            Config { memory: limit, ..Default::default() },
            [1; 32],
            || Ok([2; 32]),
            move |b| Box::new(fixture(b, requests)),
        )
        .unwrap();
        let viewport = open(&server, limit);
        let budget = Budget::new(Usage { limit, ..Default::default() }, None).unwrap();
        let mut host = fixture(&budget, Arc::default());
        let mut e = Engine::open(&budget, view(), OFFER, OFFER, Default::default()).unwrap();
        let begin = Begin {
            key: Key { stamp: e.session().stamp(), request: 32, tx_id: 1 },
            expected: None,
            scope: Scope {
                target: Target::Vectors,
                group: 0,
                layer: LAYER,
                step: 1,
                covered_box: AREA,
            },
        };
        let request = Message::Begin(begin, Quality::Exact).to_string();
        let actual = post(&server, "control", 2, &request, 200);
        let (plan, store) = host.prepare(begin, view()).unwrap();
        let mut run = e.start(begin, plan).unwrap();
        loop {
            match run.advance(begin.key, store) {
                Ok(Progress::Pending | Progress::Retry(_)) => {}
                Ok(Progress::Missing(n)) => store.supply(n).unwrap(),
                Ok(Progress::Ready(p)) => {
                    let scope = p.report.scope;
                    let level = if scope.target == Target::Vectors {
                        0
                    } else if scope.step == 1 {
                        1
                    } else {
                        2
                    };
                    seen[level] = true;
                    assert!(!p.batch.frames().is_empty());
                    for frame in p.batch.frames() {
                        let payload =
                            DisplayBlock::decode(frame.bytes(), u64::MAX).unwrap().payload;
                        assert!(matches!(
                            (level, payload),
                            (0, Payload::Vectors { .. }) | (1..=2, Payload::Tile { .. })
                        ));
                    }
                    expect_packet(&actual, &p);
                    assert_eq!(calls.load(Ordering::Relaxed), 2);
                    break;
                }
                Err(Error::Reduce) => {
                    seen[3] = true;
                    assert_eq!(
                        Json::parse(std::str::from_utf8(&actual).unwrap()).unwrap(),
                        Json::parse(&format!(
                            r#"{{"op":"reply","request":"32","revision":"1","view":"1","key":{},"error":"Reduce"}}"#,
                            begin.key
                        ))
                        .unwrap()
                    );
                    break;
                }
                Err(e) => panic!("{e:?}"),
            }
        }
        check_reply(&post(&server, "control", 2, &viewport, 200), 34, 2, limit);
        post(&server, "control", 2, &request, 409);
    }
    assert_eq!(seen, [true; 4]);
}

fn intent(view: u64, request: u64, tx_id: u64) -> String {
    let key = Key { stamp: Stamp { revision: 1, view }, request, tx_id };
    let scope =
        Scope { target: Target::Vectors, group: 0, layer: LAYER, step: 1, covered_box: AREA };
    Message::Begin(Begin { key, expected: None, scope }, Quality::Exact).to_string()
}

#[test]
fn external_blob_requires_fresh_ids() {
    exercise_blob(false);
}
#[test]
fn failed_blob_supply_also_consumes_both_ids() {
    exercise_blob(true);
}
fn exercise_blob(fail: bool) {
    // One BOUNDARY with five large properties forces W25 external storage.
    let mut raw = vec![0, 4, 8, 0, 0, 6, 13, 2, 0, 3, 0, 6, 14, 2, 0, 1, 0, 44, 16, 3];
    for n in [3i32, 3, 29, 3, 29, 29, 3, 29, 3, 3] {
        raw.extend(n.to_be_bytes());
    }
    for id in 1..=5 {
        raw.extend([0, 6, 0x2b, 2, 0, id, 0xea, 0x64, 0x2c, 6]);
        raw.extend(std::iter::repeat_n(b'v', 60_000));
    }
    raw.extend([0, 4, 0x11, 0]);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let server = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| {
            let mut f = make_fixture(b, seen, Some(raw));
            f.data.fail_blob = fail;
            Box::new(f)
        },
    )
    .unwrap();
    open(&server, Config::default().memory);
    let first = intent(1, 32, 1);
    if fail {
        post(&server, "control", 2, &first, 503);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        post(&server, "control", 2, &first, 409);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        return;
    }
    let reply = post(&server, "control", 2, &first, 200);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert_eq!(Json::parse(std::str::from_utf8(&reply).unwrap()).unwrap(),Json::parse(r#"{"op":"reply","request":"32","revision":"1","view":"1","key":{"revision":"1","view":"1","request":"32","tx_id":"1"},"error":"RetryWithNewKey"}"#).unwrap());
    post(&server, "control", 2, &first, 409);
    let packet = post(&server, "control", 2, &intent(1, 33, 2), 200);
    let mut bytes = packet.as_slice();
    let mut frames = 0;
    while !bytes.is_empty() {
        let json = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let binary = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        bytes = &bytes[8 + json.next_multiple_of(8)..];
        if binary > 0 {
            DisplayBlock::decode(&bytes[..binary], u64::MAX).unwrap();
            frames += 1;
        }
        bytes = &bytes[binary.next_multiple_of(8)..];
    }
    assert!(frames > 0);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn stale_ids_never_prepare_again() {
    struct Once<'a>(Fixture<'a>, Arc<AtomicUsize>);
    impl Scene for Once<'_> {
        fn prepare(&mut self, begin: Begin, v: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)> {
            if self.1.fetch_add(1, Ordering::Relaxed) > 0 {
                return Err(Error::Reduce);
            }
            self.0.prepare(begin, v)
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Once(fixture(b, Arc::default()), seen)),
    )
    .unwrap();
    let viewport = open(&s, Config::default().memory);
    post(&s, "control", 2, &intent(1, 32, 1), 200);
    for (request, tx) in [(32, 1), (33, 1), (32, 2)] {
        post(&s, "control", 2, &intent(1, request, tx), 409);
    }
    post(&s, "control", 2, &viewport.replace("\"34\"", "\"034\""), 400);
    check_reply(&post(&s, "control", 2, &viewport, 200), 34, 2, Config::default().memory);
    post(&s, "control", 2, &intent(2, 35, 1), 409);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    post(&s, "control", 2, &intent(2, 35, 2), 200);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[test]
fn reduction_before_start_does_not_consume_ids() {
    struct Retry<'a>(Fixture<'a>, bool);
    impl Scene for Retry<'_> {
        fn prepare(&mut self, b: Begin, v: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)> {
            if !std::mem::replace(&mut self.1, true) {
                return Err(Error::Reduce);
            }
            self.0.prepare(b, v)
        }
    }
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        |b| Box::new(Retry(fixture(b, Arc::default()), false)),
    )
    .unwrap();
    open(&s, Config::default().memory);
    let msg = intent(1, 32, 1);
    assert!(String::from_utf8(post(&s, "control", 2, &msg, 200)).unwrap().contains("Reduce"));
    assert!(post(&s, "control", 2, &msg, 200).windows(4).any(|b| b == b"LLDB"));
    post(&s, "control", 2, &msg, 409);
}

#[test]
fn live_design_replay_render_watch_and_save() {
    use laylark_record::{
        prov::{CompleteProvenance, RerunIdentity},
        sidecar::Sidecar,
    };
    use std::{
        fs,
        path::PathBuf,
        time::{Duration, Instant},
    };
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!("laylark-design-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Temp(path);
    // The physical extension is deliberately invalid as a logical entry.
    let file = dir.0.join(if cfg!(windows) { "main.LYK" } else { "main.lyk" });
    let src = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="TOP",tech=T)
def top():
    place(box((3,3),(29,29)),layer=layer(3,1))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
    fs::write(&file, src).unwrap();
    let entry = if cfg!(windows) { dir.0.join("MAIN.lyk") } else { file.clone() };
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::new(b, entry).unwrap()),
    )
    .unwrap();
    open(&s, Config::default().memory);
    let bytes = post(&s, "record", 2, "", 200);
    let limit = bytes.len() as u64;
    let data = bytes.as_slice();
    let side = Sidecar::open(&data, limit).unwrap();
    let graph = side.load_graph(limit).unwrap();
    let node = graph.graph().roots()[0];
    let cold = graph.graph().root_generation(0).unwrap();
    let index = side.content_index(limit).unwrap().unwrap();
    let segment = graph.graph().node(node).unwrap().segment.unwrap();
    let default_provenance =
        Hash::of(&side.block_bytes(index.provenance[&node] as usize, limit).unwrap());
    let query = format!(
        r#"{{"node":"{node}","cold":"{cold}","start":"0","end":"1","segment":"{segment}","default_provenance":"{default_provenance}"}}"#
    );
    let trace = post(&s, "replay_interval", 2, &query, 200);
    CompleteProvenance::decode(&trace, node, 0..1, RerunIdentity { segment, default_provenance })
        .unwrap();
    for digest in [segment, default_provenance] {
        post(&s, "replay_interval", 2, &query.replace(&digest.to_string(), &"0".repeat(64)), 409);
    }
    let packet = post(&s, "control", 2, &intent(1, 32, 1), 200);
    assert!(packet.windows(4).any(|b| b == b"LLDB"), "{:?}", String::from_utf8_lossy(&packet));
    let changed = src.replace("29,29", "25,25");
    fs::write(&file, &changed).unwrap();
    let save = |base: &str, text: &str| {
        format!(
            r#"{{"base":"{}","text":{}}}"#,
            Hash::of(base.as_bytes()),
            Json::String(text.into()).encode().unwrap()
        )
    };
    post(&s, "save", 2, &save(src, src), 409);
    assert_eq!(fs::read_to_string(&file).unwrap(), changed);
    let wait = |desired: &str| {
        let start = Instant::now();
        while post(&s, "source", 2, "", 200) != desired.as_bytes() {
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait(&changed);
    let updated = post(&s, "record", 2, "", 200);
    let new_limit = updated.len() as u64;
    let updated = updated.as_slice();
    let side = Sidecar::open(&updated, new_limit).unwrap();
    let current = side.load_graph(new_limit).unwrap();
    let hash = current.graph().node(node).unwrap().segment.unwrap();
    assert_ne!(segment, hash);
    let status = post(&s, "status", 2, "", 200);
    let Json::Object(fields) = Json::parse(std::str::from_utf8(&status).unwrap()).unwrap() else {
        panic!()
    };
    let expected = format!(
        r#"{{"op":"invalidate","revision":"2","view":"1","electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"changes":[{{"node":{node},"segment_hash":"{hash}"}}]}}"#
    );
    assert_eq!(fields["invalidation"], Json::parse(&expected).unwrap());
    post(&s, "control", 2, &intent(1, 33, 2), 409);
    post(&s, "save", 2, &save(&changed, src), 200);
    wait(src);
    let invalid = "from __future__ import laylark_0_2\ninvalid !!!";
    let second = Hash::of(invalid.as_bytes());
    let reply = post(&s, "save", 2, &save(src, invalid), 200);
    assert!(String::from_utf8(reply).unwrap().contains(&second.to_string()));
    let start = Instant::now();
    while !String::from_utf8(post(&s, "status", 2, "", 200)).unwrap().contains(r#""stale":true"#) {
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(50));
    }
    post(&s, "replay", 2, "", 200);
    post(&s, "save", 2, &save(src, src), 409);
    assert_eq!(fs::read_to_string(&file).unwrap(), invalid);
    assert_eq!(post(&s, "source", 2, "", 200), src.as_bytes());
    let status = String::from_utf8(post(&s, "status", 2, "", 200)).unwrap();
    assert!(status.contains(&format!(r#""base":"{second}""#)));
    assert!(status.contains(&format!(r#""recorded_base":"{}""#, Hash::of(src.as_bytes()))));
    for field in [
        r#""diagnostics":[{"#,
        r#""code":"E"#,
        r#""message":"#,
        r#""root":"workspace""#,
        r#""line":2"#,
        r#""col":"#,
    ] {
        assert!(status.contains(field), "{status}");
    }
    let fix = save(invalid, &changed);
    post(&s, "save", 2, &fix, 200);
    wait(&changed);
    assert!(
        String::from_utf8(post(&s, "status", 2, "", 200)).unwrap().contains(r#""diagnostics":[]"#)
    );
    let fresh = intent(1, 34, 3).replace(r#""revision":"1""#, r#""revision":"4""#);
    let packet = post(&s, "control", 2, &fresh, 200);
    assert!(packet.windows(4).any(|b| b == b"LLDB"));
    // A failed reload after an external edit does not grant a new save base.
    fs::write(&file, invalid).unwrap();
    let start = Instant::now();
    while !String::from_utf8(post(&s, "status", 2, "", 200)).unwrap().contains(r#""stale":true"#) {
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(50));
    }
    post(&s, "replay", 2, "", 200);
    post(&s, "save", 2, &save(&changed, src), 409);
    post(&s, "save", 2, &save(invalid, src), 409);
    assert_eq!(fs::read_to_string(file).unwrap(), invalid);
}

#[test]
fn page_sized_external_element_survives_new_key() {
    use laylark_host::{MemHost, RootKind, VPath};
    use std::fs;
    let src = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="TOP",tech=T)
def top():
    place(box((3,3),(29,29)),layer=layer(3,1))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
    let mut host = MemHost::new();
    let main = VPath::new(host.add_root(RootKind::Workspace, ""), "main.lyk").unwrap();
    host.insert_file(&main, src).unwrap();
    let mut gds =
        laylark_eval::generate(&host, &laylark_eval::Config::new(main), &Default::default())
            .unwrap()
            .gds;
    let begin = gds.windows(4).position(|x| x == [0, 4, 8, 0]).unwrap();
    let end = gds.windows(4).position(|x| x == [0, 4, 17, 0]).unwrap();
    let mut props = Vec::new();
    for id in 1..=5 {
        let size = if id < 5 { 60000 } else { 262144 - (end + 4 - begin) - props.len() - 10 };
        props.extend([0, 6, 0x2b, 2, 0, id]);
        props.extend(u16::try_from(size + 4).unwrap().to_be_bytes());
        props.extend([0x2c, 6]);
        props.extend(std::iter::repeat_n(b'x', size));
    }
    assert_eq!(end + 4 - begin + props.len(), 262144);
    gds.splice(end..end, props);
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!("laylark-blob-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Temp(path);
    fs::write(dir.0.join("a.gds"), gds).unwrap();
    let entry = dir.0.join("main.lyk");
    fs::write(
        &entry,
        src.replace(
            "box((3,3),(29,29)),layer=layer(3,1)",
            r#"gds_file("a.gds",prefix="M_",layers={(3,1):layer(3,1)})"#,
        ),
    )
    .unwrap();
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::new(b, entry).unwrap()),
    )
    .unwrap();
    open(&s, Config::default().memory);
    let first = post(&s, "control", 2, &intent(1, 32, 1), 200);
    assert!(String::from_utf8(first).unwrap().contains("RetryWithNewKey"));
    let next = post(&s, "control", 2, &intent(1, 33, 2), 200);
    assert!(next.windows(4).any(|x| x == b"LLDB"), "{:?}", String::from_utf8_lossy(&next));
}

#[test]
fn authenticated_watch_batches_are_atomic_and_never_expose_grants() {
    use std::fs;
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let marker = format!("laylark-private-host-{}", std::process::id());
    let dir = Temp(std::env::temp_dir().join(&marker));
    fs::create_dir(&dir.0).unwrap();
    for sub in ["app", "pdk", "other"] {
        fs::create_dir(dir.0.join(sub)).unwrap();
    }
    let main = r#"from __future__ import laylark_0_2
load("@tech/defs.lyk","T")
@cell(name="TOP",tech=T)
def top():
    place(box((3,3),(29,29)),layer=layer(3,1))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
    fs::write(dir.0.join("app/main.lyk"), main).unwrap();
    let tech = "from __future__ import laylark_0_2\nclass T(BaseTech):\n    dbu=nm\n    grid=nm\n";
    let loaded = dir.0.join("pdk/defs.lyk");
    fs::write(&loaded, tech).unwrap();
    fs::write(dir.0.join("other/defs.lyk"), tech).unwrap();
    let file = dir.0.join("eval-config.json");
    let absolute = Json::String(dir.0.join("pdk").to_str().unwrap().into()).encode().unwrap();
    let config = r#"{
        "schema":"laylark.eval_config","schema_version":"0.2",
        "roots":{"app":{"path":"app","mounts":{"tech":"pdk"}},"pdk":{"path":ABS},
                 "alias":{"path":"pdk"},"other":{"path":"other"}},
        "entry_root":"app","entry_file":"main.lyk"
    }"#
    .replace("ABS", &absolute);
    fs::write(&file, config).unwrap();
    let s = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::open_config(b, file, Default::default()).unwrap()),
    )
    .unwrap();
    let view = open(&s, Config::default().memory);
    post(&s, "control", 2, &view, 200);
    for route in ["load", "manifest", "evidence", "report", "record", "status", "gds", "source"] {
        let data = post(&s, route, 2, "", 200);
        assert!(!String::from_utf8_lossy(&data).contains(&marker), "{route}");
    }
    post(&s, "check", 2, "", 503);
    let batch = |rows: &str| format!(r#"{{"op":"invalidate","revision":"1","files":[{rows}]}}"#);
    let hit = r#"{"root":"alias","file":"defs.lyk"}"#;
    let miss = r#"{"root":"other","file":"defs.lyk"}"#;
    for bad in ["", r#"{"root":"unknown","file":"x.lyk"}"#, r#"{"root":"app","file":"../x.lyk"}"#] {
        let files = if bad.is_empty() { String::new() } else { format!("{hit},{bad}") };
        assert_eq!(post(&s, "control", 2, &batch(&files), 400), br#"{"error":"request rejected"}"#);
    }
    assert_eq!(
        post(&s, "control", 2, &batch(miss), 200),
        br#"{"op":"reply","revision":"1","view":"2"}"#
    );
    let both = batch(&format!("{miss},{hit},{hit}"));
    assert_eq!(
        post(&s, "control", 2, &both, 200),
        br#"{"op":"invalidate","revision":"2","view":"2","electrical":{"connectivity":false,"assertions":false,"check_full":false},"changes":[]}"#
    );
    post(&s, "control", 2, &both, 409);
    let all = r#"{"op":"invalidate"}"#;
    assert_eq!(
        post(&s, "control", 2, all, 200),
        br#"{"op":"invalidate","revision":"3","view":"2","electrical":{"connectivity":false,"assertions":false,"check_full":false},"changes":[]}"#
    );
    fs::write(loaded, tech.replace("laylark_0_2", "laylark_0_1")).unwrap();
    assert_eq!(post(&s, "control", 2, all, 503), br#"{"error":"request rejected"}"#);
    post(&s, "replay", 2, "", 200);
    let status = String::from_utf8(post(&s, "status", 2, "", 200)).unwrap();
    assert!(status.contains(r#""stale":true"#) && status.contains(r#""generation":"3""#));
    assert_eq!(
        post(&s, "control", 2, &batch(miss).replace("\"1\"", "\"3\""), 200),
        br#"{"op":"reply","revision":"3","view":"2"}"#
    );
}

#[cfg(windows)]
#[test]
fn deletion_notification_uses_the_previous_junction_target_immediately() {
    use std::{fs, path::PathBuf, process::Command};
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir(self.0.join("via"));
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!("laylark-watch-junction-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Temp(path);
    fs::create_dir(dir.0.join("real")).unwrap();
    let result = Command::new("powershell.exe")
        .args(["-NoProfile","-NonInteractive","-Command",
               "New-Item -ErrorAction Stop -ItemType Junction -Path via -Target (Resolve-Path real).Path"])
        .current_dir(&dir.0).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let target = dir.0.join("real/size.lyk");
    fs::write(&target, "from __future__ import laylark_0_2\nsize=10\n").unwrap();
    let file = dir.0.join("main.lyk");
    fs::write(
        &file,
        r#"from __future__ import laylark_0_2
load("via/size.lyk","size")
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="TOP",tech=T)
def top():
    place(box((0,0),(size,2)),layer=layer(1,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    let server = Server::start(
        Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(laylark_serve::Design::new(b, file).unwrap()),
    )
    .unwrap();
    let view = open(&server, Config::default().memory);
    post(&server, "control", 2, &view, 200);
    fs::remove_file(target).unwrap();
    let notice = r#"{"op":"invalidate","revision":"1","files":[{"root":"workspace","file":"real/size.lyk"}]}"#;
    // A missed alias would incorrectly return a successful no-op reply.
    assert_eq!(post(&server, "control", 2, notice, 503), br#"{"error":"request rejected"}"#);
    let status = String::from_utf8(post(&server, "status", 2, "", 200)).unwrap();
    assert!(status.contains(r#""stale":true"#) && status.contains(r#""generation":"1""#));
    post(&server, "replay", 2, "", 200);
}
