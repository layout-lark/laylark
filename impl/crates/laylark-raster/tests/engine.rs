use laylark_raster::{Budget, Error, Quality, Result, Zoom, engine::*};
use laylark_record::{
    Bounds, CompactElement, Hash, Layer, Segment, SegmentBuilder,
    cache::Admission,
    display::{Capabilities, DisplayBlock, Payload},
    graph::Placement,
    sidecar::Json,
};
use laylark_view::{
    budget::{Class, InputBytes, Usage},
    query::{Need, Store},
    session::*,
    traverse::{Inventory, Visit},
    vector::Limits,
};
use std::fmt::Write;

#[path = "engine/contours.rs"]
mod contours;
#[path = "engine/orientation.rs"]
mod orientation;
#[path = "engine/pressure.rs"]
mod pressure;
#[path = "engine/reuse.rs"]
mod reuse;
#[path = "engine/review.rs"]
mod review;

const LAYER: Layer = Layer(3, 1);
const AREA: Bounds = Bounds { min: [0, 0], max: [32, 32] };
const TILES: Target = Target::Tiles { plane_mask: BASE_PLANES };
const PAGE: Target = Target::Page { node: 1, page: 0, kinds: VECTOR_KINDS };
const OFFER: Offer = Offer {
    lldb_version: 1,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    filter_groups: true,
    electrical: Capabilities { connectivity: false, assertions: false, check_full: false },
};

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
fn view_json(v: Viewport) -> Json {
    let mut s = String::new();
    s.try_reserve(1024).unwrap();
    v.write_json(&mut s).unwrap();
    Json::parse(&s).unwrap()
}
fn budget(limit: u64) -> Budget<'static> {
    Budget::new(Usage { limit, ..Default::default() }, None).unwrap()
}
fn open<'a>(b: &'a Budget<'a>) -> Engine<'a> {
    let offer=Json::parse(r#"{"op":"open","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{"connectivity":false,"assertions":false,"check_full":false}}"#).unwrap();
    Engine::open_json(b, &view_json(view()), OFFER, &offer, Default::default()).unwrap()
}
fn begin(e: &Engine<'_>, id: u64, target: Target) -> Begin {
    Begin {
        key: Key { stamp: e.session().stamp(), request: id, tx_id: id },
        expected: None,
        scope: Scope { target, group: 0, layer: LAYER, step: 1, covered_box: AREA },
    }
}
fn plan<'s>(parts: &'s [Part<'s>]) -> Plan<'s> {
    Plan {
        parts,
        content: Hash::of(b"revision policy 1"),
        tile_samples: [32, 32],
        steps: &[1, 2, 4, 8],
        admission: Admission::Cached,
        work: 20_000_000,
        limits: Limits { frame_bytes: 96, path_scratch: 8192, unit_scale: true, work: 100_000 },
        preview: None,
    }
}
fn seal(n: u32, polygon: bool) -> (Segment, Vec<u8>) {
    let mut bytes = Vec::new();
    let mut b = SegmentBuilder::new(|_, page: &[u8]| {
        bytes.try_reserve(page.len()).unwrap();
        bytes.extend_from_slice(page);
        Ok(())
    });
    let rect = [[3, 3], [29, 3], [29, 29], [3, 29], [3, 3]];
    let triangle = [[1, 1], [25, 3], [7, 28], [1, 1]];
    for _ in 0..n {
        b.push_compact(CompactElement::Boundary {
            layer: LAYER,
            points: if polygon { &triangle } else { &rect },
        })
        .unwrap();
    }
    let seg = b.finish().unwrap();
    assert_eq!(seg.directory().len(), 1);
    (seg, bytes)
}
#[derive(Default)]
struct Data<'a> {
    segment: Option<&'a Segment>,
    bytes: Option<InputBytes<'a>>,
}
impl Inventory for Data<'_> {
    fn segment(&self, _: u32, _: Hash) -> Option<&Segment> {
        self.segment
    }
    fn has_page(&self, _: Hash) -> bool {
        self.bytes.is_some()
    }
    fn companion(&self, _: u32, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for Data<'_> {
    fn bytes(&self, _: Hash) -> Option<InputBytes<'_>> {
        self.bytes
    }
}
fn page(s: &Segment) -> Page {
    Page::from_visit(
        &Visit::Page { node: 1, page: 0, hash: s.directory()[0].hash },
        s.hash(),
        [0, 0],
    )
    .unwrap()
}
fn finish<'a>(mut r: Run<'_, '_, 'a>, data: &dyn Store) -> Result<Publication<'a>> {
    let key = r.report().key;
    loop {
        match r.advance(key, data)? {
            Progress::Ready(p) => return Ok(p),
            Progress::Missing(n) => return Err(Error::Need(n)),
            _ => (),
        }
    }
}

#[test]
fn page_recovery_vector_projection_and_wire_replay() -> std::io::Result<()> {
    let b = budget(200_000);
    let mut e = open(&b);
    let (s, bytes) = seal(1, true);
    let pin = b.reserve(Class::Pinned, bytes.len() as u64).unwrap();
    let mut d = Data::default();
    let parts = [Part::Page(page(&s))];
    let req = begin(&e, 1, PAGE);
    let json = Json::parse(&Message::Begin(req, Quality::Exact).to_string()).unwrap();
    let mut r = e.start_json(&json, plan(&parts)).unwrap();
    assert!(matches!(r.advance(req.key, &d), Ok(Progress::Pending)));
    assert!(matches!(r.advance(req.key, &d), Ok(Progress::Missing(Need::Segment(1, _)))));
    d.segment = Some(&s);
    assert!(matches!(r.advance(req.key, &d), Ok(Progress::Missing(Need::Page(1, 0, _)))));
    d.bytes = Some(InputBytes::pinned(&pin, &bytes).unwrap());
    let local = finish(r, &d).unwrap();
    assert_eq!(local.batch.frames().len(), 4);
    let vectors = [Part::Vectors(page(&s), &local.batch)];
    let mut policy = plan(&vectors);
    policy.tile_samples = [16, 16];
    let output = finish(e.start(begin(&e, 2, TILES), policy).unwrap(), &d).unwrap();
    assert_eq!(output.stats.tiles, 4);
    let mut direct = plan(&parts);
    direct.tile_samples = [16, 16];
    direct.content = Hash::of(b"different snapshot");
    let via_page = finish(e.start(begin(&e, 3, TILES), direct).unwrap(), &d).unwrap();
    assert_eq!(via_page.stats.hits, 0);
    assert_eq!(output.batch.frames().len(), via_page.batch.frames().len());
    for (a, b) in output.batch.frames().iter().zip(via_page.batch.frames()) {
        assert_eq!(a.bytes(), b.bytes());
    }
    let mut receiver = open(&b);
    let mut trace = Vec::new();
    trace.try_reserve(64000).unwrap();
    let mut committed = false;
    for m in output.messages() {
        let text = m.to_string();
        let json = Json::parse(&text).unwrap();
        trace.extend_from_slice(text.as_bytes());
        if matches!(m, Message::Report(_)) {
            continue;
        }
        let pin = b.reserve(Class::Pinned, m.binary().map_or(0, |v| v.len() as u64)).unwrap();
        let input = m.binary().map(|v| {
            trace.extend_from_slice(v);
            InputBytes::pinned(&pin, v).unwrap()
        });
        if let Event::Received(batch) = receiver.control(&json, input).unwrap() {
            assert_eq!(batch.frames().len(), output.batch.frames().len());
            committed = true;
        }
    }
    assert!(committed);
    laylark_testkit::record_equal!("engine/sequence.bin", &trace)
}
