#![cfg(not(target_arch = "wasm32"))]
//! Compare complete LLDB plane payloads through the native recording owner.
mod common;
use laylark_raster::{
    Budget, Error, Layer, Quality, Result,
    engine::{Engine, Progress},
};
use laylark_record::Bounds;
use laylark_serve::{Design, Scene};
use laylark_view::{budget::Usage, session::*};
use std::{fs, path::PathBuf};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str, src: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("coverage-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.lyk"), src).unwrap();
        Self(dir.canonicalize().unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(layer: Layer, center: [i64; 2], scale: i64) -> (Viewport, Begin) {
    let ratio = |num| Ratio { num, den: 1 };
    let area = Bounds { min: [0; 2], max: [128; 2] };
    let view = Viewport {
        device_box: area,
        credit: 1 << 20,
        grid: Grid {
            center: center.map(ratio),
            dbu_per_pixel: ratio(scale),
            dpr: ratio(2),
            offset: [0; 2],
            cross_width: 2,
            halo: false,
        },
    };
    let key = Key { stamp: Stamp { revision: 1, view: 1 }, request: 1, tx_id: 1 };
    let begin = Begin {
        key,
        scope: Scope {
            layer,
            covered_box: area,
            group: 0,
            step: 1,
            target: Target::Tiles { plane_mask: ALL_PLANES },
        },
        expected: None,
    };
    (view, begin)
}

fn render<'a>(
    b: &'a Budget<'a>,
    d: &mut Design<'a>,
    layer: Layer,
    center: [i64; 2],
    scale: i64,
) -> Result<(usize, Vec<Vec<u8>>)> {
    let offer = Offer {
        lldb_version: 1,
        vectors: VECTOR_KINDS,
        planes: ALL_PLANES,
        filter_groups: false,
        electrical: Default::default(),
    };
    let (view, begin) = request(layer, center, scale);
    let key = begin.key;
    let mut e = Engine::open(b, view, offer, offer, Default::default())?;
    let (plan, feed) = d.prepare(begin, view)?;
    let n = plan.parts.len();
    let mut run = e.start(begin, plan)?;
    loop {
        match run.advance(key, feed)? {
            Progress::Pending => (),
            Progress::Missing(need) => feed.supply(need)?,
            Progress::Retry(report) => panic!("unexpected retry: {:?}", report.reason),
            Progress::Ready(p) => {
                assert_eq!(p.quality, Quality::Exact);
                assert_eq!(p.report.scope, begin.scope);
                return Ok((n, p.batch.frames().iter().map(|f| f.bytes().to_vec()).collect()));
            }
        }
    }
}

const DESIGN: &str = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
A=layer(1,0)
@cell(name="leaf",tech=T)
def leaf():
    place(box((1,1),(4,3)),layer=A)
    place(text((1,1),"T"),layer=A)
@cell(name="mid",tech=T)
def mid():
    place(leaf(), x=2,y=3,angle=90,reflect=True,cols=2,rows=2,col_step=(6,0),row_step=(0,7))
@cell(name="top",tech=T)
def top():
    place(mid(),x=23,y=2,orient="R90")
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;

#[test]
fn planning_reserves_the_graph_and_charges_filtered_rows() -> Result<()> {
    use laylark_view::budget::Class;
    let src=DESIGN.replace("    place(text((1,1),\"T\"),layer=A)\n","")
        .replace("    place(leaf(), x=2,y=3,angle=90,reflect=True,cols=2,rows=2,col_step=(6,0),row_step=(0,7))",
            "    v=leaf()\n    for j in range(1024):\n        place(v,x=j*5,flatten=True)");
    let (view, begin) = request(Layer(99, 0), [0, 0], 1000);
    for (members, limit, reduce) in [(1, 32768, true), (1, 1 << 28, false), (32767, 1 << 28, true)]
    {
        let array =
            format!("place(mid(),angle=90,cols={members},rows=1,col_step=(2,0),row_step=(0,1))");
        let dir =
            Fixture::new("budget", &src.replace(r#"place(mid(),x=23,y=2,orient="R90")"#, &array));
        let b = Budget::new(Usage { limit, ..Default::default() }, None)?;
        let mut d = Design::new(&b, dir.0.join("main.lyk")).unwrap();
        if reduce {
            assert!(matches!(d.prepare(begin, view), Err(Error::Reduce)));
        } else {
            d.prepare(begin, view)?;
        }
        assert_eq!(b.charged(Class::Scratch), 0);
        if limit == 32768 {
            assert_eq!(b.charged(Class::Decoded), 0);
        }
    }
    Ok(())
}

#[test]
fn nested_mirrored_aref_matches_flattened_planes() -> Result<()> {
    let b = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None)?;
    let draw = |source: &str| {
        let dir = Fixture::new("nested", source);
        let mut d = Design::new(&b, dir.0.join("main.lyk")).unwrap();
        render(&b, &mut d, Layer(1, 0), [14000, 9000], 200)
    };
    // R90 maps the parent-space column pitch to +Y, row pitch to -X.
    // R90 * (R90 * mirrorX) flips X, preserving Y.
    let flat = DESIGN.replace(
        r#"place(mid(),x=23,y=2,orient="R90")"#,
        r#"for x in [20,13]:
        for y in [4,10]:
            place(box((x-4,y+1),(x-1,y+3)),layer=A)
            place(text((x-1,y+1),"T"),layer=A)"#,
    );
    let (n, actual) = draw(DESIGN)?;
    let (_, expected) = draw(&flat)?;
    assert!(n >= 4 && !expected.is_empty());
    assert_eq!(actual, expected);
    for unsupported in ["angle=45", "mag=2"] {
        assert!(matches!(
            draw(&DESIGN.replace(r#"orient="R90""#, unsupported)),
            Err(Error::Reduce)
        ));
    }
    Ok(())
}

#[test]
fn sky130_device_arrays_exceed_old_manifest_limit() -> Result<()> {
    // Reuse the shipped 4 x 2 NMOS array and its real SKY130 technology.
    let dir = Fixture::new(
        "sky",
        r#"from __future__ import laylark_0_2
load("@cells/sky130.lyk","Sky130")
load("@cells/array.lyk","ARRAY")
@cell(name="bank",tech=Sky130)
def bank():
    unit=ARRAY()
    for i in range(40):
        place(unit,x=i*30,orient="R90" if i%2 else "MX")
@entry(tech=Sky130,dbu=Sky130.dbu,grid=Sky130.grid)
def main():
    place(bank())
"#,
    );
    let library = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../site/src/cases/lib")
        .canonicalize()
        .unwrap();
    let path = laylark_serve::ArgumentJson::String(library.to_str().unwrap().into()).encode()?;
    let config = format!(
        r#"{{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"app","entry_file":"main.lyk","roots":{{"app":{{"path":".","mounts":{{"cells":"cells"}}}},"cells":{{"path":{path}}}}}}}"#
    );
    let b = Budget::new(Usage { limit: 1 << 29, ..Default::default() }, None)?;
    let mut d =
        Design::open_document(&b, dir.0.clone(), config.into_bytes(), Default::default()).unwrap();
    let (wide, frames) = render(&b, &mut d, Layer(68, 20), [600000, 0], 10000)?;
    let (detail, zoom) = render(&b, &mut d, Layer(68, 20), [0, 0], 100)?;
    eprintln!("SKY130 met1: {wide} full-view occurrences, {detail} zoomed");
    assert!(wide > 256 && !frames.is_empty());
    assert!(detail > 0 && detail < wide && !zoom.is_empty());
    Ok(())
}

#[test]
fn virtual_flatten_matches_physical_rendering_pick_exact_and_source() -> Result<()> {
    let flat_src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    place(box((1, 1), (4, 3)), layer=M1)
    place(text((2, 2), "KEEP"), layer=M1)
    place(box((11, 1), (14, 3)), layer=M1)
    place(text((12, 2), "KEEP"), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let vf_src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="donor", tech=T)
def donor():
    place(pin("P", layer=M1, shape=box((1, 1), (4, 3)), label_pos=(2, 2)))
    place(text((2, 2), "KEEP"), layer=M1)
@cell(name="top", tech=T)
def top():
    d = donor()
    place(d, x=0, flatten=True)
    place(d, x=10, flatten=True)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let b = Budget::new(Usage { limit: 1 << 28, ..Default::default() }, None)?;
    let dir_flat = Fixture::new("vf-flat", flat_src);
    let dir_vf = Fixture::new("vf-virt", vf_src);
    let mut d_flat = Design::new(&b, dir_flat.0.join("main.lyk")).unwrap();
    let mut d_vf = Design::new(&b, dir_vf.0.join("main.lyk")).unwrap();

    // 1. Full & cropped bitmap planes must be 100% byte-identical (pin label "P" filtered out!).
    for (center, scale) in [([8000, 2000], 200), ([12000, 2000], 50)] {
        let (_, expected) = render(&b, &mut d_flat, Layer(1, 0), center, scale)?;
        let (_, actual) = render(&b, &mut d_vf, Layer(1, 0), center, scale)?;
        assert!(!expected.is_empty());
        assert_eq!(actual, expected);
    }

    let open_srv = |srv: &laylark_serve::Server| {
        common::exchange(srv);
        let one = Ratio { num: 1, den: 1 };
        let vp = Viewport {
            device_box: Bounds { min: [0, 0], max: [32, 32] },
            credit: 1 << 20,
            grid: Grid {
                center: [one, one],
                dbu_per_pixel: one,
                dpr: one,
                offset: [0, 0],
                cross_width: 1,
                halo: false,
            },
        };
        let mut viewport = String::new();
        vp.write_json(&mut viewport).unwrap();
        let open = format!(
            r#"{{"op":"open","request":"31","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"viewport":{viewport}}}"#
        );
        common::post(srv, "control", 2, &open, 200);
    };

    // 2. Full end-to-end server check: /inventory, pick at depth=0, exact, source, search!
    let entry_vf = dir_vf.0.join("main.lyk");
    let srv_vf = laylark_serve::Server::start(
        laylark_serve::Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Design::new(b, entry_vf).unwrap()),
    )
    .unwrap();
    open_srv(&srv_vf);
    let inv = String::from_utf8(common::post(&srv_vf, "inventory", 2, "", 200)).unwrap();
    assert!(inv.contains("\"virtualFlattens\""), "missing virtualFlattens in {inv}");
    assert!(inv.contains("\"refs\":[]"), "donor leaked into top.refs: {inv}");

    let ask = |id: u64, fields: &str| {
        let body = format!(
            r#"{{"revision":"1","view":"1","group":0,"request":"{id}",{fields}}}"#
        );
        String::from_utf8(common::post(&srv_vf, "control", 2, &body, 200)).unwrap()
    };

    // 3. Pick at max_depth=0 inside the second flattened copy (x=11..14, y=1..3 -> DBU 12000, 2000)
    // must hit top (node=1, NOT donor), with empty path, kind="el", and ordinal="2" (NOT kind="inst"!).
    let pick_json = ask(
        1,
        r#""op":"pick","root":1,"window":["11500","1500","12500","2500"],"layers":[[1,0]],"mode":"through","limit":10,"max_depth":0,"path_scratch":"1048576""#,
    );
    assert!(pick_json.contains(r#""kind":"el""#), "unexpected pick: {pick_json}");
    assert!(!pick_json.contains(r#""kind":"inst""#), "depth=0 folded virtual flatten: {pick_json}");
    assert!(pick_json.contains(r#""path":[]"#), "virtual flatten pushed Hit.path: {pick_json}");
    assert!(pick_json.contains(r#""ordinal":"2""#), "wrong ordinal: {pick_json}");

    // 4. Exact query on (node=1, ordinal="2") returns parent-local transformed bounds (11000..14000, 1000..3000).
    let exact_json = ask(2, r#""op":"exact","node":1,"ordinal":"2""#);
    assert!(
        exact_json.contains("11000") && exact_json.contains("14000"),
        "untransformed exact: {exact_json}"
    );

    // 5. Forward source query on (node=1, ordinal="2") traces through flatten to donor's pin line!
    let src_json = ask(3, r#""op":"source","tier":"default","node":1,"ordinal":"2""#);
    assert!(src_json.contains(r#""kind":"flatten""#), "missing flatten step: {src_json}");
    assert!(src_json.contains(r#""line":11"#), "missing donor pin line: {src_json}");

    // 6. Reverse search on donor's pin line (line 11) finds elements in top!
    let rev_json = ask(
        4,
        r#""op":"search","tier":"default","file":"workspace/main.lyk","lines":[11,12],"offset":"0","limit":20"#,
    );
    assert!(rev_json.contains(r#""status":"hit""#), "missing reverse match: {rev_json}");
    assert!(rev_json.contains(r#""kind":"elements""#), "missing elements match: {rev_json}");
    Ok(())
}

#[test]
fn review_2b_m5_exact_and_s2_serve_inventory_parity() -> Result<()> {
    let make_src = |force_physical: bool| {
        let neg_line = if force_physical {
            // Overlaps donor's rotated bbox [5,-23,17,7] to force physical fallback without cutting any M1 shape.
            "    place(box((10, -2), (11, -1)), layer=M1.neg)\n"
        } else {
            ""
        };
        format!(
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
M_PIN = layer(9, 0)
M_TRIAL = layer(8, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text((900, 900), p.name), layer=M_PIN)
@cell(name="trial_only", tech=T)
def trial_only():
    place(box((0, 0), (1, 1)), layer=M_TRIAL)
@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (2, 1)), layer=M1)
@cell(name="inner", tech=T)
def inner():
    place(box((0, 0), (1, 1)), layer=M1)
    place(leaf(), x=1, y=2, reflect=True)
@cell(name="donor", tech=T)
def donor():
    # Uncut box vs polygon rectangle (CW winding) vs raw boundary_rec with props vs AREF + nested SREF.
    place(box((0, 0), (4, 2)), layer=M1)
    place(polygon([(0, 0), (0, 2), (4, 2), (4, 0)]), x=10, y=0, layer=M1)
    place(boundary_rec([(0, 0), (3, 0), (3, 2), (0, 2), (0, 0)], elflags=1, plex=7), x=15, y=0, layer=M2)
    place(leaf(), x=20, y=0, cols=2, rows=1, col_step=(5, 0), row_step=(0, 5), angle=90)
    place(inner(), x=30, y=0, angle=90, flatten=True)
    # Pin label on far-away M_PIN layer (stripped on flatten -> must NOT appear in top layers or bbox!).
    place(pin("P", layer=M1, shape=box((0, 10), (2, 12)), label_pos=(1, 11)))
@cell(name="top", tech=T)
def top():
    _ = trial_only()
{neg_line}    place(donor(), x=5, y=7, angle=270, flatten=True)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#
        )
    };
    let dir_v = Fixture::new("m5-virt", &make_src(false));
    let dir_p = Fixture::new("m5-phys", &make_src(true));
    let open_srv = |srv: &laylark_serve::Server| {
        common::exchange(srv);
        let one = Ratio { num: 1, den: 1 };
        let vp = Viewport {
            device_box: Bounds { min: [0, 0], max: [64, 64] },
            credit: 1 << 20,
            grid: Grid {
                center: [Ratio { num: 0, den: 1 }, Ratio { num: 0, den: 1 }],
                dbu_per_pixel: one,
                dpr: one,
                offset: [0, 0],
                cross_width: 1,
                halo: false,
            },
        };
        let mut viewport = String::new();
        vp.write_json(&mut viewport).unwrap();
        let open = format!(
            r#"{{"op":"open","request":"31","lldb_version":1,"vectors":15,"planes":511,"filter_groups":true,"electrical":{{"connectivity":false,"assertions":false,"check_full":false}},"viewport":{viewport}}}"#
        );
        common::post(srv, "control", 2, &open, 200);
    };
    let entry_v = dir_v.0.join("main.lyk");
    let entry_p = dir_p.0.join("main.lyk");
    let srv_v = laylark_serve::Server::start(
        laylark_serve::Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Design::new(b, entry_v).unwrap()),
    )
    .unwrap();
    let srv_p = laylark_serve::Server::start(
        laylark_serve::Config::default(),
        [1; 32],
        || Ok([2; 32]),
        move |b| Box::new(Design::new(b, entry_p).unwrap()),
    )
    .unwrap();
    open_srv(&srv_v);
    open_srv(&srv_p);

    // S2: serve /inventory must filter unplaced trial_only layer (8,0) and stripped pin-only layer (9,0),
    // and top bbox must NOT be inflated by the stripped far-away pin label at (900, 900)!
    let inv_v = String::from_utf8(common::post(&srv_v, "inventory", 2, "", 200)).unwrap();
    assert!(inv_v.contains("\"virtualFlattens\""), "M5: expected virtualFlattens fast path in {inv_v}");
    assert!(!inv_v.contains("[8,0]"), "S2: trial-only layer [8,0] leaked into serve inventory: {inv_v}");
    assert!(!inv_v.contains("[9,0]"), "S2: stripped pin-label layer [9,0] leaked into serve inventory: {inv_v}");
    // Top's bbox/ownBbox must match physical flatten and NOT be inflated by donor's stripped far-away pin label at (900, 900)!
    assert!(
        inv_v.contains(r#""name":"top""#)
            && inv_v.contains(r#""bbox":[5000,-23000,17000,7000],"ownBbox":[5000,-23000,17000,7000]"#),
        "S2: top bbox inflated or mismatched in serve inventory: {inv_v}"
    );

    let inv_p = String::from_utf8(common::post(&srv_p, "inventory", 2, "", 200)).unwrap();
    assert!(!inv_p.contains("\"virtualFlattens\""), "M5: physical baseline unexpectedly used virtualFlattens: {inv_p}");

    // M5: every element's exact() payload in top (node 1) must match physical flatten 100%!
    for ord in 0..7u64 {
        let body = format!(
            r#"{{"revision":"1","view":"1","group":0,"request":"{}","op":"exact","node":1,"ordinal":"{ord}"}}"#,
            100 + ord
        );
        let jv = String::from_utf8(common::post(&srv_v, "control", 2, &body, 200)).unwrap();
        let jp = String::from_utf8(common::post(&srv_p, "control", 2, &body, 200)).unwrap();
        let ev = jv.split(r#""element":"#).nth(1).unwrap();
        let ep = jp.split(r#""element":"#).nth(1).unwrap();
        assert_eq!(ev, ep, "M5: exact(node=1, ordinal={ord}) mismatch between virtual and physical flatten");
    }
    Ok(())
}
