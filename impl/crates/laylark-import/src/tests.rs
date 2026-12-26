use super::*;
use laylark_diag::{RootId, VPath};
use laylark_syntax::{ParseOptions, Source, parse_v2 as parse};
use laylark_testkit::record_equal;
use std::sync::Arc;

#[derive(Default)]
struct Gds(Vec<u8>);
impl Gds {
    fn rec(&mut self, k: K, v: &[u8]) {
        let n = v.len().next_multiple_of(2);
        self.0.extend(u16::try_from(n + 4).unwrap().to_be_bytes());
        self.0.extend([k as u8, k.data_type() as u8]);
        self.0.extend(v);
        if n > v.len() {
            self.0.push(0)
        }
    }
    fn num(&mut self, k: K, n: u16) {
        self.rec(k, &n.to_be_bytes());
    }
    fn xy(&mut self, v: &[i32]) {
        self.rec(K::Xy, &v.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<_>>());
    }
    fn start(legacy: bool) -> Self {
        Self::headers(legacy, None)
    }
    fn headers(legacy: bool, bad_slot: Option<K>) -> Self {
        let mut b = Self::default();
        b.num(K::Header, 600);
        b.rec(K::BeginLibrary, &[0; 24]);
        if legacy {
            b.num(K::LibraryDirectorySize, 2);
            b.rec(K::SrfName, b"raw");
            b.rec(K::LibrarySecurity, &[0; 6]);
        }
        b.rec(K::LibraryName, b"T\0est");
        for (k, n) in [(K::ReferenceLibraries, 88), (K::Fonts, 176)] {
            let mut payload = [0; 176];
            if bad_slot == Some(k) {
                payload[44..47].copy_from_slice(b"A\0B");
            }
            b.rec(k, &payload[..n]);
        }
        b.rec(K::AttributeTable, b"a\0ttrs");
        b.num(K::Generations, 4);
        if legacy {
            b.num(K::Format, 1);
            b.rec(K::Mask, b"TEST");
            b.rec(K::EndMasks, &[]);
        }
        b.rec(
            K::Units,
            &laylark_gds::units::Units::from_dbu_um(&Num::ratio(1, 1000).unwrap()).unwrap().bytes(),
        );
        b
    }
    fn cell(&mut self, name: &[u8]) {
        self.rec(K::BeginStructure, &[0; 24]);
        self.rec(K::StructureName, name);
    }
    fn end(&mut self) {
        self.rec(K::EndStructure, &[]);
    }
    fn finish(mut self) -> Vec<u8> {
        self.rec(K::EndLibrary, &[]);
        self.0
    }
    fn child(&mut self, name: &[u8], array: bool) {
        self.reference(name, array, 1010);
    }
    fn reference(&mut self, name: &[u8], array: bool, end: i32) {
        self.rec(if array { K::ARef } else { K::SRef }, &[]);
        if array {
            self.rec(K::Plex, &0i32.to_be_bytes());
        }
        self.rec(K::ReferenceName, name);
        if array {
            self.num(K::Transform, 0x8000);
            self.rec(K::ColumnsRows, &[0, 3, 0, 2]);
            self.xy(&[10, 10, end, 10, 10, 2010]);
        } else {
            self.xy(&[50, -50]);
        }
        self.rec(K::EndElement, &[]);
    }
    fn shape(&mut self, k: K, marked: bool) {
        self.rec(k, &[]);
        if marked {
            self.num(K::ElementFlags, 1);
            self.rec(K::Plex, &0i32.to_be_bytes());
        }
        self.num(K::Layer, 907);
        self.num(
            match k {
                K::Box => K::BoxType,
                K::Text => K::TextType,
                K::Node => K::NodeType,
                _ => K::DataType,
            },
            3,
        );
        match k {
            K::Path => {
                self.num(K::PathType, 4);
                self.rec(K::Width, &(if marked { -4i32 } else { 4 }).to_be_bytes());
                self.rec(K::BeginExtension, &3i32.to_be_bytes());
                self.rec(K::EndExtension, &(-2i32).to_be_bytes());
                self.xy(&[0, 0, 100, 0]);
            }
            K::Text => {
                if marked {
                    self.num(K::Presentation, 5);
                    self.num(K::Transform, 6);
                    self.rec(K::Magnification, &[0x40, 0x80, 0, 0, 0, 0, 0, 1]);
                    self.rec(K::Angle, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]);
                }
                self.xy(&[100, 0]);
                self.rec(K::String, if marked { b"\xff\"" } else { b"label" });
            }
            K::Node => self.xy(&[1, 2]),
            _ => self.xy(&[0, 0, 100, 0, 100, 100, 0, 100, 0, 0]),
        }
        if marked {
            for id in [8, 3] {
                self.num(K::PropertyAttribute, id);
                self.rec(K::PropertyValue, b"\xffp");
            }
        }
        self.rec(K::EndElement, &[]);
    }
}

fn fixture() -> Vec<u8> {
    diamond(true)
}
fn diamond(fractional: bool) -> Vec<u8> {
    let mut b = Gds::start(false);
    b.cell(b"TOP");
    b.child(b"A", false);
    b.child(b"B", false);
    b.end();
    for n in [b"A", b"B"] {
        b.cell(n);
        b.child(b"LEAF", false);
        b.reference(b"LEAF", true, if fractional { 1010 } else { 1009 });
        b.end();
    }
    b.cell(b"LEAF");
    for k in [K::Boundary, K::Path, K::Text] {
        b.shape(k, false);
        b.shape(k, true);
    }
    b.shape(K::Box, false);
    b.shape(K::Node, false);
    b.end();
    b.finish()
}

fn check_source(path: &str, body: &str) {
    assert!(body.starts_with("from __future__ import laylark_0_2\n"));
    assert!(!body.contains("use(") && !body.contains("package(") && !body.contains('\r'));
    for line in body.lines().filter(|line| line.contains("load(")) {
        assert!(line.starts_with("load(\"./") || line.starts_with("load(\"@"), "{line}");
        assert!(line.ends_with(')') && !line.contains(';'));
    }
    let src = Source::new(VPath::new(RootId(0), path).unwrap(), Arc::from(body.as_bytes()));
    let parsed = parse(src, &ParseOptions::default());
    assert!(parsed.diagnostic.is_none(), "{:?}\n{body}", parsed.diagnostic);
}

fn package(input: &[u8], o: &Options<'_>) -> (Summary, BTreeMap<String, String>) {
    let mut files = BTreeMap::new();
    let summary = import_gds(input, o, |path, body| {
        if path.ends_with(".lyk") {
            check_source(path, body);
        }
        assert!(files.insert(path.to_string(), body.to_string()).is_none());
        Ok(())
    })
    .unwrap();
    (summary, files)
}

#[test]
fn levels() {
    let input = fixture();
    for level in [Level::L0, Level::L1] {
        let mut o = Options { level, ..Default::default() };
        o.layer_names.insert((907, 3), "Wire".into());
        let (s, files) = package(&input, &o);
        assert_eq!(files, package(&input, &o).1);
        assert_eq!(s.elements, 14);
        assert!(files["layers.lyk"].contains("Layer_Wire"));
        assert!(files["import-manifest.json"].contains("CONFIDENTIAL"));
        let output = files.values().cloned().collect::<String>();
        if level == Level::L1 {
            assert!(s.warnings.iter().any(|s| s.contains("E8-1")));
            assert_eq!(files["cell_1.lyk"].matches("Cell_3()").count(), 1);
            assert!(files["cell_1.lyk"].contains("1 / 3"));
            for name in [
                "polygon(",
                "boundary_rec(",
                "path(",
                "path_rec(",
                "text(",
                "text_rec(",
                "box_rec(",
                "node_rec(",
                "elflags=1",
                "plex=0",
                "props=",
            ] {
                assert!(files["cell_3.lyk"].contains(name), "{name}: {}", files["cell_3.lyk"]);
            }
            assert_eq!(files["cell_3.lyk"].matches("plex=").count(), 3);
            record_equal!("import/l1", output.as_bytes()).unwrap();
        } else {
            assert_eq!(s.referenced, 4);
            assert!(files["main.lyk"].contains("gds_file("));
            record_equal!("import/l0", output.as_bytes()).unwrap();
        }
    }
}
#[test]
fn oversized_xy_references_the_entire_subtree() {
    let mut b = Gds::start(false);
    b.cell(b"Top");
    b.child(b"Wide", false);
    b.end();
    b.cell(b"Wide");
    b.child(b"Leaf", false);
    let xy: Vec<_> = (0..8100i32).flat_map(|i| [-i, -1]).collect();
    for _ in 0..36 {
        b.rec(K::Path, &[]);
        b.num(K::Layer, 907);
        b.num(K::DataType, 3);
        b.xy(&xy);
        b.rec(K::EndElement, &[]);
    }
    b.end();
    b.cell(b"Leaf");
    b.end();
    let (s, files) = package(&b.finish(), &Options::default());
    assert_eq!(s.referenced, 2);
    assert!(s.warnings.iter().any(|w| w.contains("I-09")));
    assert!(files["cell_0.lyk"].contains("gds_file("));
    let manifest = &files["import-manifest.json"];
    assert!(manifest.contains("syntax_limit") && manifest.contains("closure"));
    assert!(!files.contains_key("cell_1.lyk") && !files.contains_key("cell_2.lyk"));
    record_equal!("import/syntax-limit", manifest.as_bytes()).unwrap();
}

#[test]
fn embedded_slot_nul_is_not_padding() {
    for kind in [K::ReferenceLibraries, K::Fonts] {
        let mut b = Gds::headers(false, Some(kind));
        b.cell(b"Top");
        b.end();
        let input = b.finish();
        for level in [Level::L0, Level::L1] {
            let o = Options { level, ..Default::default() };
            assert!(matches!(import_gds(&input,&o,|_,_|panic!("premature output")),
                Err(Error::UnsupportedHeader(k)) if k==kind));
        }
    }
}

#[test]
fn graph_and_legacy() {
    let mut b = Gds::start(true);
    b.cell(b"ROOT");
    b.child(b"bad.name", false);
    b.end();
    b.cell(b"bad.name");
    b.child(b"Leaf", false);
    b.end();
    b.cell(b"Leaf");
    b.num(K::StructureClass, 0);
    b.end();
    let (s, files) = package(&b.finish(), &Options::default());
    assert_eq!((s.referenced, s.legacy_headers), (2, 6));
    assert!(files["cell_0.lyk"].contains("gds_file("));
    assert!(files["import-manifest.json"].contains("STRCLASS"));
    let o = Options { reference_threshold: 2, ..Default::default() };
    let (s, files) = package(&fixture(), &o);
    assert_eq!(s.referenced, 1);
    assert!(files["import-manifest.json"].contains("threshold"));
    let invalid = |bytes: &[u8]| import_gds(bytes, &o, |_, _| panic!("premature output"));
    assert!(matches!(invalid(&Gds::start(false).finish()), Err(Error::NoRoot)));
    let mut b = Gds::start(false);
    b.cell(b"X");
    b.child(b"X", false);
    b.end();
    assert!(matches!(invalid(&b.finish()), Err(Error::NoRoot)));
    let mut b = Gds::start(false);
    b.cell(b"X");
    b.child(b"Y", false);
    b.end();
    assert!(matches!(invalid(&b.finish()), Err(Error::MissingTarget)));
}

#[test]
fn streaming_growth() {
    let mut sizes = Vec::new();
    for n in [8, 16] {
        let mut b = Gds::start(false);
        for i in 0..n {
            b.cell(format!("S{i}").as_bytes());
            for _ in 0..32 {
                b.shape(K::Node, false);
            }
            b.end();
        }
        let mut size = 0;
        let s = import_gds(&b.finish(), &Options::default(), |_, body| {
            size += body.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(s.peak_cell_elements, 32);
        assert_eq!(s.elements, n * 32);
        sizes.push(size);
    }
    assert!(sizes[1] * 10 <= sizes[0] * 22);
}

#[test]
fn limits_and_closure() {
    let input = fixture();
    let mut o = Options { reference_fractional_arrays: true, ..Default::default() };
    let (s, files) = package(&input, &o);
    assert_eq!(s.referenced, 3);
    assert_eq!(s.peak_cell_elements, 2);
    assert!(files["import-manifest.json"].contains("fractional_pitch"));
    assert!(files["import-manifest.json"].contains("closure"));
    assert!(!s.warnings.iter().any(|s| s.contains("E8-1")));
    assert!(matches!(import_gds(&input, &o, |_, _| Err(Error::Sink)), Err(Error::Sink)));
    o.read.max_reference_depth = 1;
    assert!(matches!(import_gds(&input, &o, |_, _| panic!()), Err(Error::Limit)));
    o.read.max_bytes = 1;
    assert!(matches!(
        import_gds(&input, &o, |_, _| panic!()),
        Err(Error::Gds(GdsError::Limit { .. }))
    ));
    let mut o = Options::default();
    o.build.nodes = 1;
    assert!(matches!(import_gds(&input, &o, |_, _| panic!()), Err(Error::Limit)));
    o.build = BuildLimits::default();
    o.print.max_bytes = 1;
    assert!(matches!(import_gds(&input, &o, |_, _| panic!()), Err(Error::Limit)));
    let mut b = Gds::start(false);
    b.cell(b"A");
    b.end();
    b.cell(b"B");
    b.child(b"B", false);
    b.end();
    assert!(matches!(
        import_gds(&b.finish(), &Options::default(), |_, _| panic!()),
        Err(Error::Cycle)
    ));
}

#[test]
fn roots_and_binary_names() {
    let mut b = Gds::start(false);
    b.cell(b"A");
    b.end();
    b.cell(b"B");
    b.end();
    let (_, files) = package(&b.finish(), &Options::default());
    assert_eq!(files["main.lyk"].matches("place(").count(), 2);
    let mut b = Gds::start(false);
    b.cell(b"\xff");
    b.end();
    let (_, files) = package(&b.finish(), &Options::default());
    assert!(files["main.lyk"].contains("gds_file("));
    assert!(!files["main.lyk"].contains("root="));
    assert!(!files.contains_key("layers.lyk"));
    assert!(files["import-manifest.json"].contains("bytes_hex"));
}

fn l2_fixture() -> Vec<u8> {
    let mut b = Gds::start(false);
    b.cell(b"TOP");
    for i in 0..3 {
        b.rec(K::SRef, &[]);
        b.rec(K::ReferenceName, b"CHILD");
        b.num(K::Transform, 0);
        b.rec(K::Angle, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]);
        b.xy(&[10 + i * 200, -20 * i]);
        b.rec(K::EndElement, &[]);
    }
    b.reference(b"CHILD", true, 1009);
    b.end();
    b.cell(b"CHILD");
    for x in [0, 100, 200, 300] {
        b.rec(K::Boundary, &[]);
        b.num(K::Layer, 907);
        b.num(K::DataType, 3);
        b.xy(&[x, 0, x, 0, x + 5, 0, x + 10, 0, x + 10, 20, x, 20, x, 0]);
        b.num(K::PropertyAttribute, 7);
        b.rec(K::PropertyValue, if x == 300 { b"b" } else { b"a" });
        b.rec(K::EndElement, &[]);
    }
    for xy in [&[0, 0, 1, 0, 2, 0, 0, 0][..], &[0, 0, 5, 5, 0, 5, 5, 0, 0, 0]] {
        b.rec(K::Boundary, &[]);
        b.num(K::Layer, 907);
        b.num(K::DataType, 3);
        b.xy(xy);
        b.rec(K::EndElement, &[]);
    }
    b.shape(K::Boundary, true);
    b.shape(K::Path, false);
    b.rec(K::Text, &[]);
    b.num(K::Layer, 907);
    b.num(K::TextType, 3);
    b.xy(&[0, 0]);
    b.rec(K::String, b"note");
    b.num(K::PropertyAttribute, 8);
    b.rec(K::PropertyValue, b"p");
    b.rec(K::EndElement, &[]);
    b.end();
    b.finish()
}

fn clean() -> Options<'static> {
    Options {
        level: Level::L2,
        technology: Some(Technology {
            module: "./private.lyk",
            interface: "WireTech",
            implementation: "Demo",
        }),
        layer_names: [((907, 3), "wire".into())].into(),
        forbid_raw_layers: true,
        ..Default::default()
    }
}

#[test]
fn validate_technology_before_scanning() {
    let reject = |o: &Options<'_>| {
        assert!(
            matches!(
                import_gds(&[], o, |_, _| panic!("premature output")),
                Err(Error::InvalidOption)
            ),
            "{o:?}"
        );
    };
    for name in ["bad-name", "class", "9Impl", " _Hidden", "_Hidden", "None"] {
        let mut o = clean();
        o.technology.as_mut().unwrap().implementation = name;
        reject(&o);
        let mut o = clean();
        o.technology.as_mut().unwrap().interface = name;
        reject(&o);
        let mut o = clean();
        o.layer_names.insert((999, 1), name.into());
        reject(&o);
    }
    for path in [
        "./MAIN.lyk",
        "LaYeRs.lyk",
        "./CELL_0.lyk",
        "./cells/../main.lyk",
        "./tech.lyk",
        "../lib.lyk",
        "C:/bad.lyk",
        ".git/a.lyk",
        "@pdk/.git/tech.lyk",
        "@pdk/../tech.lyk",
        "@bad slot/tech.lyk",
        "@pdk/a//tech.lyk",
        "@pdk/C:/a.lyk",
        "@-slot/tech.lyk",
        "/x.lyk",
        "@pdk/tech",
    ] {
        let mut o = clean();
        o.technology.as_mut().unwrap().module = path;
        reject(&o);
    }
    for level in [Level::L0, Level::L1, Level::L2] {
        let mut o = Options { level, reference_threshold: 0, ..clean() };
        for name in [
            "class",
            "dbu",
            "grid",
            "layer_map",
            "connectivity",
            "tool_config",
            "render_pin",
            "BaseTech",
        ] {
            o.layer_names.insert((907, 3), name.into());
            reject(&o);
        }
    }
    assert_eq!(raw_name("L65535_3"), Some((65535, 3)));
    assert_eq!(raw_name("L65536_3"), None);
}

#[test]
fn literal_categories() {
    use laylark_syntax::{Expr, Stmt};
    let mut m = ModuleBuilder::new_v2(BuildLimits::default());
    for (key, integral) in [("count", true), ("dimension", false)] {
        let a = m.syntax();
        let one = Num::from(1);
        let value = if integral { a.int(&one) } else { a.num(&one) }.unwrap();
        let name = a.name(key).unwrap();
        let assign = a.assign(a.target(name).unwrap(), value).unwrap();
        m.push(assign).unwrap();
    }
    let (body, _) = render(m, &Options::default()).unwrap();
    let parsed = parse(
        Source::new(VPath::new(RootId(0), "n.lyk").unwrap(), Arc::from(body.as_bytes())),
        &ParseOptions::default(),
    );
    let ast = parsed.ast.unwrap();
    let cst = parsed.cst.unwrap();
    for (index, integer) in [(1, true), (2, false)] {
        let Stmt::Assign(_, value) = ast.statement(ast.body()[index]).kind else { panic!() };
        let Expr::Number(literal) = ast.expression(value).kind else { panic!() };
        assert_eq!(literal.is_int_literal(&cst), integer);
        assert_eq!(literal.value(&cst, 128).unwrap(), Num::from(1));
    }
}

#[test]
fn partial_mapping_and_multiple_raw_files() {
    let mut b = Gds::start(false);
    for name in [b"A", b"B"] {
        b.cell(name);
        b.shape(K::Node, false);
        for layer in [65535, 980] {
            b.rec(K::Node, &[]);
            b.num(K::Layer, layer);
            b.num(K::NodeType, 65535);
            b.xy(&[0, 1]);
            b.rec(K::EndElement, &[]);
        }
        b.end();
    }
    let data = b.finish();
    let mut o = clean();
    assert!(
        matches!(import_gds(&data,&o,|_,_|panic!()),Err(Error::RawLayers(v)) if v==[(980,65535),(65535,65535)])
    );
    o.forbid_raw_layers = false;
    let (s, files) = package(&data, &o);
    assert_eq!(s.raw_files, ["layers.lyk", "cell_0.lyk", "cell_1.lyk"]);
    assert!(files["cell_0.lyk"].contains("tech().wire"));
    assert!(files["cell_0.lyk"].contains("L65535_65535"));
    assert!(!files["layers.lyk"].contains("907"));
}

#[test]
fn readable_and_clean() {
    let input = l2_fixture();
    let (_, record) = package(&input, &Options::default());
    assert!(record["cell_1.lyk"].contains("text_rec("));
    assert!(record["cell_0.lyk"].contains("angle=90.0"));
    assert!(record["cell_0.lyk"].contains("cols=3,"));
    assert!(!record["cell_0.lyk"].contains("range("));
    let (s, files) = package(&input, &clean());
    assert!(s.raw_files.is_empty() && s.unmapped.is_empty());
    for (name, body) in &files {
        if name.ends_with(".lyk") {
            assert!(body.starts_with("from __future__ import laylark_0_2\n"));
            assert!(!body.contains("layer(") && !body.contains("L907_3"));
        }
    }
    let parent = &files["cell_0.lyk"];
    let child = &files["cell_1.lyk"];
    for text in [parent, child] {
        assert!(text.contains("for i in range(3):"), "{text}");
    }
    assert_eq!(parent.matches("cols=").count(), 1);
    assert!(parent.contains("orient=\"R90\"") || parent.contains("orient='R90'"), "{parent}");
    assert_eq!(child.matches("box(").count(), 2);
    assert_eq!(child.matches("polygon(").count(), 2);
    for item in ["path(", "boundary_rec(", "text_rec(", "tech().wire", "tech=ImportInterface"] {
        assert!(child.contains(item), "{child}");
    }
    record_equal!("import/l2", files.values().cloned().collect::<String>().as_bytes()).unwrap();
    let mut o = clean();
    o.layer_names.clear();
    assert!(matches!(import_gds(&input,&o,|_,_|panic!()),Err(Error::RawLayers(v)) if v==[(907,3)]));
    o.forbid_raw_layers = false;
    let (s, files) = package(&input, &o);
    assert_eq!(s.raw_files, ["layers.lyk", "cell_1.lyk"]);
    assert!(files["import-manifest.json"].contains(r#""unmapped_layers":[[907,3]]"#));
    let mut o = clean();
    o.layer_names.insert((907, 3), "L907_3".into());
    assert!(matches!(import_gds(&input, &o, |_, _| panic!()), Err(Error::RawLayers(_))));
}

#[test]
fn preserve_noncanonical_reference_poses() {
    let mut b = Gds::start(false);
    b.cell(b"TOP");
    for (i, bits) in [2, 4, 0, 0].into_iter().enumerate() {
        b.rec(K::SRef, &[]);
        b.rec(K::ReferenceName, b"LEAF");
        b.num(K::Transform, bits);
        if i == 2 {
            b.rec(K::Magnification, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]);
        }
        if i == 3 {
            b.rec(K::Angle, &[0xc2, 0x5a, 0, 0, 0, 0, 0, 0]);
        }
        b.xy(&[i32::try_from(i).unwrap(), 0]);
        b.rec(K::EndElement, &[]);
    }
    b.end();
    b.cell(b"LEAF");
    b.end();
    let (_, files) = package(&b.finish(), &Options { level: Level::L2, ..Default::default() });
    let cell = &files["cell_0.lyk"];
    assert!(!cell.contains("orient=") && !cell.contains("range("));
    for field in ["abs_angle=True", "abs_mag=True", "mag=2.0", "angle=-90.0"] {
        assert!(cell.contains(field), "{cell}");
    }
}

mod verification;
fn mounted_options(level: Level) -> Options<'static> {
    let mut o = Options { level, ..clean() };
    o.technology.as_mut().unwrap().module = "@pdk/tech.lyk";
    o
}

fn cases() -> impl Iterator<Item = (&'static str, Vec<u8>, Options<'static>)> {
    let mut b = Gds::start(false);
    b.cell(b"ROOT");
    b.child(b"bad.name", false);
    b.shape(K::Boundary, false);
    b.end();
    b.cell(b"bad.name");
    b.num(K::StructureClass, 7);
    b.shape(K::Node, false);
    b.end();
    [
        ("readable", l2_fixture(), Options { level: Level::L2, ..Default::default() }),
        ("clean", l2_fixture(), clean()),
        ("mounted_l0", fixture(), mounted_options(Level::L0)),
        ("mounted_l1", diamond(false), mounted_options(Level::L1)),
        ("mounted_l2", l2_fixture(), mounted_options(Level::L2)),
        ("clean_reference", fixture(), Options { level: Level::L0, ..clean() }),
        ("properties", l2_fixture(), Options::default()),
        ("l0", fixture(), Options { level: Level::L0, ..Default::default() }),
        ("l1", diamond(false), Options::default()),
        ("threshold", diamond(false), Options { reference_threshold: 2, ..Default::default() }),
        ("illegal", b.finish(), Options::default()),
        ("fractional", fixture(), Options::default()),
        (
            "external",
            fixture(),
            Options { reference_fractional_arrays: true, ..Default::default() },
        ),
    ]
    .into_iter()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "run tests/oracle.py to stage verified Laylark 0.2 sources"]
fn stage_oracle() {
    for (case, input, o) in cases() {
        record_equal!(&format!("{case}/source.gds"), &input).unwrap();
        let report =
            import_verified(input.into(), &o, &verification::environment(&o), |name, text| {
                record_equal!(&format!("{case}/{name}"), text.as_bytes()).unwrap();
                Ok(())
            })
            .unwrap();
        verification::check_result(case, &report);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "run tests/oracle.py to format the staged modules twice"]
fn compare_oracle() {
    for (case, input, o) in cases() {
        let dir = format!("impl/crates/laylark-import/tests/.roundtrip/formatted/{case}");
        let mut files = Files::new();
        for path in laylark_testkit::files_under(&dir, ".lyk") {
            let name = path.strip_prefix(&format!("{dir}/")).unwrap();
            files.insert(name.to_owned(), laylark_testkit::read_bytes(&path).into());
        }
        let report =
            verify_package(input.into(), &o, &verification::environment(&o), &files).unwrap();
        verification::check_result(case, &report);
        record_equal!(&format!("{case}/formatted.json"), report.json.as_bytes()).unwrap();
    }
}

// An external driver times complete processes. The pure crate has no clock.
#[cfg(not(target_arch = "wasm32"))]
fn repeated(count: u64) {
    let mut b = Gds::start(false);
    for i in 0..count {
        b.cell(format!("C{i}").as_bytes());
        for x in 0..256 {
            b.rec(K::Boundary, &[]);
            b.num(K::Layer, 907);
            b.num(K::DataType, 3);
            b.xy(&[x, 0, x + 1, 0, x + 1, 1, x, 1, x, 0]);
            b.rec(K::EndElement, &[]);
        }
        b.end();
    }
    let input = b.finish();
    let s = import_gds(&input, &Options { level: Level::L2, ..Default::default() }, |_, _| Ok(()))
        .unwrap();
    assert_eq!(s.elements, 256 * count);
    assert_eq!(s.peak_cell_elements, 256);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "run tests/linear.py"]
fn linear_small() {
    repeated(32)
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "run tests/linear.py"]
fn linear_large() {
    repeated(64)
}
