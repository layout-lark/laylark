//! A plain W26 host, independent of the binding's driver and input window.
use super::*;
use laylark_raster::{
    Budget,
    engine::{Engine, Page, Part, Plan, Progress},
};
use laylark_record::{
    Bounds, CompactElement, Hash, Layer, Segment, SegmentBuilder, cache::Admission,
    graph::Placement,
};
use laylark_view::{
    budget::{Class, InputBytes, Usage},
    query::Store,
    session::*,
    traverse::Inventory,
};

pub(super) const LOW: u32 = 16_384;
pub(super) const HIGH: u32 = 1_048_576;
const LAYER: Layer = Layer(3, 1);
const BOX: Bounds = Bounds { min: [0; 2], max: [32; 2] };
pub(super) const OPEN: &str = r#"{"op":"open","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{"connectivity":true,"assertions":true,"check_full":true},"viewport":{"op":"view","device_box":["0","0","32","32"],"credit":"100000","grid":{"center":[{"num":"16","den":1},{"num":"16","den":1}],"dbu_per_pixel":{"num":"1","den":1},"dpr":{"num":"1","den":1},"offset":[0,0],"cross_width":1,"halo":false,"k":1}}}"#;

pub(super) struct Scene {
    pub seg: Segment,
    pub header: Vec<u8>,
    pub page: Vec<u8>,
    pub render: String,
}
pub(super) fn fixture() -> Scene {
    rectangle([3, 3], [29, 29])
}
pub(super) fn rectangle([x, y]: [i32; 2], [u, v]: [i32; 2]) -> Scene {
    let mut page = Vec::new();
    let mut builder = SegmentBuilder::new(|_, data: &[u8]| {
        page.try_reserve_exact(data.len()).unwrap();
        page.extend_from_slice(data);
        Ok(())
    });
    for _ in 0..64 {
        builder
            .push_compact(CompactElement::Boundary {
                layer: LAYER,
                points: &[[x, y], [u, y], [u, v], [x, v], [x, y]],
            })
            .unwrap();
    }
    let seg = builder.finish().unwrap();
    let header = seg.encode_header().unwrap();
    assert_eq!(seg.directory().len(), 1);
    let render = format!(
        r#"{{"op":"render","begin":{{"op":"tx_begin","revision":"1","view":"1","request":"91","tx_id":"83","target":"vectors","kinds":15,"expected":null,"step":1,"covered_box":["0","0","32","32"],"layer":[3,1],"group":0}},"work":"20000000","tile":[32,32],"bitmap":false,"content":"{}","pages":[{{"node":1,"page":0,"offset":["0","0"],"segment_hash":"{}","page_hash":"{}"}}]}}"#,
        seg.hash(),
        seg.hash(),
        Hash::of(&page)
    );
    Scene { seg, header, page, render }
}

struct Host<'a>(Option<&'a Segment>, Option<InputBytes<'a>>);
impl Inventory for Host<'_> {
    fn segment(&self, _: u32, h: Hash) -> Option<&Segment> {
        self.0.filter(|s| s.hash() == h)
    }
    fn has_page(&self, h: Hash) -> bool {
        self.1.is_some() && self.0.is_some_and(|s| s.directory()[0].hash == h)
    }
    fn companion(&self, _: u32, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for Host<'_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        self.has_page(h).then_some(self.1?)
    }
}

pub(super) fn native(s: &Scene, limit: u32, credit: u64) -> Trace {
    let budget =
        Budget::new(Usage { limit: u64::from(limit), ..Default::default() }, None).unwrap();
    let _manifest = budget.reserve(Class::Scratch, request::MANIFEST_BYTES).unwrap();
    let mut header = None;
    let mut pin = None;
    let one = Ratio { num: 1, den: 1 };
    let view = Viewport {
        device_box: BOX,
        credit,
        grid: Grid {
            center: [Ratio { num: 16, den: 1 }; 2],
            dbu_per_pixel: one,
            dpr: one,
            offset: [0; 2],
            cross_width: 1,
            halo: false,
        },
    };
    let mut engine =
        Engine::open(&budget, view, request::OFFER, request::OFFER, Default::default()).unwrap();
    let key = Key { stamp: engine.session().stamp(), request: 91, tx_id: 83 };
    let begin = Begin {
        key,
        expected: None,
        scope: Scope { target: Target::Vectors, step: 1, layer: LAYER, group: 0, covered_box: BOX },
    };
    let page = Page {
        node: 1,
        segment: s.seg.hash(),
        page: 0,
        page_hash: Hash::of(&s.page),
        transform: Default::default(),
        offset: [0; 2],
    };
    let parts = [Part::Page(page)];
    let plan = Plan {
        content: s.seg.hash(),
        parts: &parts,
        work: 20_000_000,
        tile_samples: [32; 2],
        steps: request::STEPS,
        admission: Admission::Cached,
        limits: request::DECODE,
        preview: None,
    };
    let mut run = engine.start(begin, plan).unwrap();
    let mut trace = Trace::default();
    loop {
        let host = Host(
            header.as_ref().map(|_| &s.seg),
            pin.as_ref().map(|p| InputBytes::pinned(p, &s.page).unwrap()),
        );
        match run.advance(key, &host).unwrap() {
            Progress::Ready(output) => {
                let step = if credit == 300 { 4 } else { 1 };
                assert_eq!(output.report.scope.step, step);
                assert_eq!(output.report.scope.target == Target::Vectors, limit == HIGH);
                for m in output.messages() {
                    trace.append(m.to_string().as_bytes(), m.binary().unwrap_or_default());
                }
                return trace;
            }
            Progress::Missing(laylark_view::query::Need::Segment(..)) => {
                header = Some(
                    budget
                        .reserve(
                            Class::Decoded,
                            input::decoded_bytes(s.header.len().try_into().unwrap()),
                        )
                        .unwrap(),
                )
            }
            Progress::Missing(laylark_view::query::Need::Page(..)) => {
                pin = Some(budget.reserve(Class::Pinned, s.page.len() as u64).unwrap())
            }
            Progress::Missing(_) => panic!("unexpected request"),
            _ => {
                header = None;
                pin = None;
            }
        }
    }
}
