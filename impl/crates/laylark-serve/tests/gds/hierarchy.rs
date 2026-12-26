//! The same 100 million virtual rectangles through W15 and raw GDS.
use super::*;
use laylark_record::cache::Admission;
use laylark_serve::{Design, DesignOptions};

const HEAD: &str = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
A=layer(1,0)
"#;
const NESTED: &str = r#"@cell(name="leaf",tech=T)
def leaf():
    place(box((0,0),(0.01,0.01)),layer=A)
@cell(name="mid",tech=T)
def mid():
    place(leaf(),cols=100,rows=100,col_step=(1,0),row_step=(0,1))
@cell(name="top",tech=T)
def top():
    place(mid(),cols=100,rows=100,col_step=(100,0),row_step=(0,100))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
fn frame(
    scene: &mut dyn Scene,
    b: &Budget<'_>,
    v: Viewport,
    target: Target,
    bitmap: bool,
    local: bool,
) -> usize {
    let mut e = Engine::open(b, v, OFFER, OFFER, Default::default()).unwrap();
    let request = begin(target, 1, 1);
    let (plan, feed) = scene.prepare(request, v).unwrap();
    assert_eq!(plan.steps.is_empty(), local);
    if target == Target::Vectors {
        assert_eq!(plan.admission == Admission::Bitmap, bitmap, "{} parts", plan.parts.len());
    }
    let count = plan.parts.len();
    let mut run = e.start(request, plan).unwrap();
    loop {
        match run.advance(request.key, feed).unwrap() {
            Progress::Pending => {}
            Progress::Missing(n) => feed.supply(n).unwrap(),
            Progress::Ready(p) => {
                assert_eq!(matches!(p.report.scope.target, Target::Tiles { .. }), bitmap);
                assert!(!p.batch.frames().is_empty());
                return count;
            }
            Progress::Retry(r) => panic!("unexpected retry {:?}", r.reason),
        }
    }
}

fn nested(scene: &mut dyn Scene, b: &Budget<'_>, label: &str) {
    let mut full = view();
    full.grid.center = [Ratio { num: 5_000_000, den: 1 }; 2];
    full.grid.dbu_per_pixel.num = 80_000;
    let t = Instant::now();
    assert_eq!(frame(scene, b, full, Target::Vectors, false, true), 1);
    let fit = t.elapsed();
    let t = Instant::now();
    assert_eq!(frame(scene, b, view(), TILES, true, false), 1);
    let detail = t.elapsed();
    let Json::Object(j) = Json::parse(&json(scene, "/inventory")).unwrap() else { panic!() };
    let Json::Array(roots) = &j["roots"] else { panic!() };
    let root = roots[0].encode().unwrap();
    let Json::Array(nodes) = &j["structs"] else { panic!() };
    assert_eq!(nodes.len(), 3);
    let leaf = nodes
        .iter()
        .find_map(|n| {
            let Json::Object(n) = n else { return None };
            if n["refCount"] == Json::Number("0".into()) {
                Some(n["node"].encode().unwrap())
            } else {
                None
            }
        })
        .unwrap();
    let mut e = Engine::open(b, view(), OFFER, OFFER, Default::default()).unwrap();
    let mut ask_scene = |id, fields: &str, expected: &str| {
        let q = Json::parse(&ask(id, 1, fields)).unwrap();
        let t = Instant::now();
        let r =
            run_query(&mut e, b, control::ticket(&q).unwrap(), &q, scene.query_source()).unwrap();
        assert!(r.contains(expected), "{r}");
        t.elapsed()
    };
    let pick =
        ask_scene(1, &PICK.replace(r#""root":2"#, &format!(r#""root":{root}"#)), r#""kind":"el""#);
    let exact = ask_scene(
        2,
        &EXACT.replace(r#""node":1"#, &format!(r#""node":{leaf}"#)),
        r#""area":"100""#,
    );
    eprintln!("{label}: fit={fit:?} local tiles={detail:?} pick={pick:?} exact={exact:?}");
}

#[test]
fn nested_lyk() {
    let f = File::named("nested-lyk", "main.lyk", format!("{HEAD}{NESTED}").as_bytes());
    let b = budget();
    let t = Instant::now();
    let mut d = Design::new(&b, f.0.clone()).unwrap();
    eprintln!("nested LYK open={:?}", t.elapsed());
    assert!(!json(&mut d, "/load").contains("has_inventory"));
    nested(&mut d, &b, "nested LYK");
}

#[test]
fn nested_gds() {
    let array = |name: &[u8], span: i32| {
        [
            rec(11, 0, &[]),
            rec(18, 6, name),
            rec(19, 2, &[0, 100, 0, 100]),
            xy(&[0, 0, span, 0, 0, span]),
            rec(17, 0, &[]),
        ]
        .concat()
    };
    let g = library([
        cell(b"TOP0", array(b"MID0", 10_000_000)),
        cell(b"MID0", array(b"LEAF", 100_000)),
        cell(b"LEAF", polygons(1)),
    ]);
    assert!(g.len() < 1024);
    let f = File::new("nested-raw", &g);
    let b = budget();
    let t = Instant::now();
    let mut d = GdsDesign::open(&b, f.0.clone()).unwrap();
    eprintln!("nested GDS {} bytes open={:?}", g.len(), t.elapsed());
    nested(&mut d, &b, "nested GDS");
}

#[test]
fn flat_lyk() {
    let src = r#"@cell(name="top",tech=T)
def top():
    for i in range(66000):
        place(box((0,0),(0.01,0.01)),x=i*0.02,layer=A)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
    let file = File::named("flat-lyk", "main.lyk", format!("{HEAD}{src}").as_bytes());
    let b = budget();
    let opts = DesignOptions {
        limits: Some(laylark_eval::Limits {
            steps: 20_000_000,
            memory_bytes: 1 << 30,
            ..Default::default()
        }),
        ..Default::default()
    };
    let start = Instant::now();
    let mut d = Design::open(&b, file.0.clone(), opts).unwrap();
    let open = start.elapsed();
    let Response::Data(gds) = d.request("/gds", b"").unwrap() else { panic!() };
    let bytes = gds.len();
    let mut full = view();
    full.grid.center = [Ratio { num: 660000, den: 1 }, Ratio { num: 0, den: 1 }];
    full.grid.dbu_per_pixel.num = 11000;
    let t = Instant::now();
    let pages = frame(&mut d, &b, full, Target::Vectors, true, false);
    let fit = t.elapsed();
    let t = Instant::now();
    let detail = frame(&mut d, &b, view(), Target::Vectors, false, false);
    assert!(detail < pages);
    eprintln!(
        "flat LYK {bytes} B open={open:?} fit {pages} pages={fit:?} zoom {detail} pages={:?}",
        t.elapsed()
    );
}

#[test]
fn large_generated_inventory_omits_bulk_text() {
    // Repeated labels make a >16 MiB physical library without requiring
    // hundreds of thousands of evaluator calls.
    let src = format!(
        r#"{HEAD}@cell(name="top",tech=T)
def top():
    label="{}"
    for i in range(280):
        place(text((i,0),label),layer=A)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
        "x".repeat(60000)
    );
    let f = File::named("large-inventory", "main.lyk", src.as_bytes());
    let b = budget();
    let mut d = Design::new(&b, f.0.clone()).unwrap();
    let Response::Data(bytes) = d.request("/gds", b"").unwrap() else { panic!() };
    let len = bytes.len();
    assert!(len > 16 << 20);
    let Json::Object(fields) = Json::parse(&json(&mut d, "/load")).unwrap() else { panic!() };
    assert_eq!(fields["has_inventory"], Json::Bool(true));
    assert_eq!(fields["gds_bytes"], Json::Number(len.to_string()));
    let inventory = json(&mut d, "/inventory");
    assert!(inventory.contains("[0,279]") && inventory.len() < 2048);
}

#[test]
fn medium_lyk_prefetch_and_rotated_fallback() {
    for (label, angle, local) in [("medium", 0, false), ("rotated", 45, true)] {
        let src = format!(
            r#"{HEAD}@cell(name="leaf",tech=T)
def leaf():
    place(box((0,0),(1,1)),layer=A)
@cell(name="top",tech=T)
def top():
    u=leaf()
    for i in range(320):
        place(u,x=i*2,angle={angle})
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#
        );
        let f = File::named(label, "main.lyk", src.as_bytes());
        let b = budget();
        let mut d = Design::new(&b, f.0.clone()).unwrap();
        assert_eq!(
            frame(&mut d, &b, view(), Target::Vectors, false, local),
            if local { 1 } else { 320 }
        );
    }
}
