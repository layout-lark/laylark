//! I-08 PR2 consumer tests. tests/oracle.py reproduces the frozen reference vectors.
use laylark_gds::{
    reader::{Input, ReadLimits, index_library},
    writer::LibraryHeader,
};
use laylark_geom::{
    Box2, GeomContext, Orient, Path, PathEnd, Point, Properties, RecordFields, RecordString,
    Region, Text,
};
use laylark_layout::*;
use laylark_num::Num;
use laylark_record::{Hash, RecordError, blob::MemoryBlobStore};
use laylark_testkit::record_equal;
use std::{collections::BTreeMap, fmt::Write, sync::Arc};

type Test = std::result::Result<(), Box<dyn std::error::Error>>;
type Pages = BTreeMap<Hash, Arc<[u8]>>;
fn grid() -> Grid {
    Grid::new(Num::ONE, Num::ONE, UnitSpec::Generated).unwrap()
}
fn info(name: &str, def: &str) -> CellInfo {
    CellInfo {
        name: name.into(),
        cell_source: Some(Arc::new(CellSource {
            root: DefinitionRoot::workspace(),
            module: "top.lyk".into(),
            definition: def.into(),
        })),
        check_flatten: false,
    }
}
fn builder(name: &str) -> CellBuilder {
    CellBuilder::new(info(name, name), grid(), Limits::default())
}
fn m() -> Layer {
    Layer::new(1, 0).unwrap()
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> Box2 {
    Box2::new(&mut GeomContext::default(), Point::new(x, y), Point::new(x + w, y + h)).unwrap()
}
fn shape() -> Shape {
    Shape::Box(rect(0, 0, 2, 1))
}
fn reference(orient: Orient, x: i32, y: i32) -> Reference {
    Reference { pose: Pose::new(orient, Point::new(x, y)), ..Reference::default() }
}
fn freeze(b: CellBuilder, pages: &mut Pages) -> Result<Arc<FrozenCell>> {
    Ok(Arc::new(b.freeze(&mut GeomContext::default(), |h, b| {
        pages.insert(h, Arc::from(b));
        Ok(())
    })?))
}
fn loader(pages: &Pages) -> impl FnMut(Hash) -> laylark_record::Result<Arc<[u8]>> + '_ {
    |h| pages.get(&h).cloned().ok_or(RecordError::MissingBlob(h))
}
fn root(id: u64, cell: &FrozenCell) -> Root<'_> {
    Root { cell, id, binding: None }
}
fn error<T>(r: Result<T>, code: &str) {
    let e = r.err().expect("expected failure");
    assert_eq!(e.diagnostic().expect("language diagnostic").code.as_str(), code);
}
fn header() -> LibraryHeader<'static> {
    LibraryHeader {
        version: 600,
        timestamps: [0; 12],
        name: b"demo",
        reference_libraries: None,
        fonts: None,
        attribute_table: None,
        generations: None,
        units: grid().units(),
    }
}
fn point(p: &Point) -> String {
    format!("({}, {})", p.x, p.y)
}

// Spec 8.1.4–7, 9.1–2, 9.4 and 10.3.7. Compare query values and every
// structure record except timestamps for each of the eight orientations.
#[test]
fn oracle_poses_arrays_and_queries() -> Test {
    let mut output = String::new();
    for expected in include_str!("oracle.txt").lines().take(8) {
        let name = expected.split_whitespace().next().unwrap();
        let orient = name.parse::<Orient>()?;
        let mut pages = Pages::new();
        let ctx = &mut GeomContext::default();
        let mut leaf = builder("Leaf");
        leaf.place(ctx, m(), Shape::Box(rect(0, 0, 3, 2)), None)?;
        let text = Text::new(ctx, Point::new(1, 2), "p")?;
        leaf.place(ctx, m(), Shape::Text(text), None)?;
        let leaf = freeze(leaf, &mut pages)?;
        let mut top = builder("Top");
        let s = top.place_ref(ctx, leaf.clone(), reference(orient, 7, 5))?;
        let a = top.place_ref(
            ctx,
            leaf.clone(),
            Reference {
                array: Some(Array {
                    cols: 2,
                    rows: 3,
                    col_step: Point::new(8, 1),
                    row_step: Point::new(-1, 6),
                }),
                ..reference(orient, 20, 20)
            },
        )?;
        let mut line = {
            let mut load = loader(&pages);
            let r = &mut ReadContext::new(ctx, &mut load);
            assert_eq!(top.flatten(r, &leaf, &Pose::new(orient, Point::new(-5, 2)))?, 2);
            assert_eq!(top.next_sequence(), 3);
            let labels = a.texts(r, &m(), Window::All)?;
            assert_eq!(labels.len(), 6);
            let area = a.region(r, &m(), Window::All)?.area(r.geom)?;
            let full = top.region(r, &m(), Window::All)?.area(r.geom)?;
            format!(
                "{name} {} {} {} {area} {full}",
                point(&s.texts(r, &m(), Window::All)?[0].position),
                point(a.member(1, 2)?.pos()),
                point(&labels.last().unwrap().position)
            )
        };
        let top = freeze(top, &mut pages)?;
        assert_eq!(top.events()[2].copies[1].id().flatten_copy, Some(1));
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        assert_eq!(top.region(r, &m(), Window::All)?.area(r.geom)?, Num::from(48));
        let plan = Assembly::new(r, &[root(4, &top)])?;
        let (gds, _) =
            plan.write(Vec::new(), header(), &MemoryBlobStore::default(), loader(&pages))?;
        let index = index_library(
            Input::Slice(&gds),
            ReadLimits {
                max_bytes: 10000,
                max_records: 200,
                max_structures: 2,
                max_reference_depth: 2,
                max_record_bytes: 65534,
            },
        )?;
        for s in index.structures {
            line.push(' ');
            let start = usize::try_from(s.range.start)? + 28;
            for b in &gds[start..usize::try_from(s.range.end)?] {
                write!(&mut line, "{b:02x}")?;
            }
        }
        assert_eq!(line, expected);
        writeln!(&mut output, "{line}")?;
    }
    record_equal!("hierarchy/poses", output.as_bytes())?;
    Ok(())
}

fn merge_case(case: &str) -> Result<()> {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let leaf = |def| CellBuilder::new(info("L", def), grid(), Limits::default());
    let a = freeze(leaf("A"), &mut pages)?;
    let b = freeze(leaf("B"), &mut pages)?;
    let mut left = builder("Top");
    let mut right = builder("Top");
    match case {
        "source" | "swap" | "coincident" => {
            left.place_ref(ctx, a.clone(), Reference::default())?;
            right.place_ref(ctx, b.clone(), Reference::default())?;
            if case != "source" {
                let r = reference(Orient::R0, if case == "swap" { 4 } else { 0 }, 0);
                left.place_ref(ctx, b, r.clone())?;
                right.place_ref(ctx, a, r)?;
            }
        }
        "mixed" => {
            let mut ext = info("Top", "Top");
            ext.cell_source = None;
            right = CellBuilder::new(ext, grid(), Limits::default());
        }
        _ => {
            left.place(ctx, m(), shape(), None)?;
            match case {
                "geometry" | "split" => {
                    right.place(ctx, m(), Shape::Box(rect(0, 0, 1, 1)), None)?;
                    if case == "split" {
                        right.place(ctx, m(), Shape::Box(rect(1, 0, 1, 1)), None)?;
                    }
                }
                "bbox" => {
                    right.place(ctx, m(), shape(), None)?;
                    right.set_bbox(rect(0, 0, 3, 1), laylark_diag::Loc::config("b"))?;
                }
                "net" => {
                    right.place(ctx, m(), shape(), Some("n".into()))?;
                }
                _ => panic!("unknown case"),
            }
        }
    }
    let (l, r) = (freeze(left, &mut pages)?, freeze(right, &mut pages)?);
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    let plan = Assembly::new(read, &[root(3, &l), root(7, &r)])?;
    assert_eq!(plan.root(7).unwrap().id, 7);
    assert_eq!(plan.select(read, "Top")?.unwrap().id, 3);
    Ok(())
}

// Spec 11.3–5. Geometry equivalence and check selection have different failure phases.
#[test]
fn oracle_merge_and_check_selection() -> Test {
    let mut actual = String::new();
    for expected in include_str!("oracle.txt").lines().skip(8).take(8) {
        let case = expected.split_whitespace().next().unwrap();
        let result = merge_case(case);
        let code = match &result {
            Ok(()) => "ok",
            Err(e) => e.diagnostic().unwrap().code.as_str(),
        };
        let line = format!("{case} {code}");
        assert_eq!(line, expected);
        writeln!(&mut actual, "{line}")?;
    }
    record_equal!("hierarchy/merge", actual.as_bytes())?;
    Ok(())
}

// Spec 8.1.4, 8.2.2. Step components may exceed i32 if the actual endpoints fit.
#[test]
fn array_validation_and_geometry() -> Test {
    let pages = &mut Pages::new();
    let ctx = &mut GeomContext::default();
    let mut child = builder("C");
    child.anchor(ctx, "via".into(), Anchor::Point(Point::new(2, 1)))?;
    let p = Pin::new(ctx, "p", m(), Some(shape()), Some(Point::new(1, 1)), None, None)?;
    child.place_pin(ctx, p, Pin::render_default)?;
    let child = freeze(child, pages)?;
    let mut b = builder("Top");
    let array =
        Array { cols: 2, rows: 3, col_step: Point::new(-3, 4), row_step: Point::new(5, -1) };
    let r = b.place_ref(
        ctx,
        child.clone(),
        Reference { array: Some(array.clone()), ..reference(Orient::R90, 0, 0) },
    )?;
    assert_eq!(r.bbox(ctx)?, Some(rect(-4, -2, 14, 8)));
    error(r.member(2, 0), "E2-7");
    error(r.pins(ctx, "p"), "E13-5");
    error(r.anchor(ctx, "via"), "E13-5");
    let member = r.member(1, 2)?;
    assert_eq!(member.pos(), &Point::new(7, 2));
    assert_eq!(member.pins(ctx, "p")?[0].label_pos(), Some(&Point::new(6, 3)));
    assert!(matches!(member.anchor(ctx,"via")?,Anchor::Point(p) if p==Point::new(6,4)));
    let make = |a| Reference { array: Some(a), ..reference(Orient::R0, i32::MIN, 0) };
    error(b.place_ref(ctx, child.clone(), make(Array { rows: 0, ..array.clone() })), "E10-5");
    let huge = Array { cols: 1, col_step: Point::new(4_294_967_295_i64, 0), ..array.clone() };
    b.place_ref(ctx, child.clone(), make(huge.clone()))?;
    error(b.place_ref(ctx, child.clone(), make(Array { cols: 2, ..huge.clone() })), "E8-2");
    let half = Num::ONE.div(&Num::from(2))?;
    error(
        b.place_ref(ctx, child, make(Array { cols: 2, row_step: Point::new(half, 1), ..huge })),
        "E8-1",
    );
    assert_eq!(b.next_sequence(), 2);
    Ok(())
}

// Spec 9.1–2. A local negative misses the referenced child. A point window
// selects repeated text even though it has no area.
#[test]
fn prefix_masks_window_and_special_layer() -> Test {
    let pages = &mut Pages::new();
    let ctx = &mut GeomContext::default();
    let special = Layer::new(-1, 0)?;
    let mut leaf = builder("Leaf");
    leaf.place(ctx, m(), shape(), None)?;
    leaf.place(ctx, special.clone(), shape(), None)?;
    for text in ["b", "a", "a"] {
        let t = Text::new(ctx, Point::new(0, 0), text)?;
        leaf.place(ctx, m(), Shape::Text(t), None)?;
    }
    let leaf = freeze(leaf, pages)?;
    let mut b = builder("Top");
    b.place(ctx, m(), Shape::Box(rect(-1, -1, 7, 7)), None)?;
    b.place_ref(ctx, leaf, reference(Orient::R0, 2, 1))?;
    {
        let mut load = loader(pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        assert_eq!(b.region(read, &m(), Window::All)?.area(read.geom)?, Num::from(49));
        b.place(read.geom, m().negative()?, Shape::Box(rect(-1, -1, 7, 7)), None)?;
        assert_eq!(b.region(read, &m(), Window::All)?.area(read.geom)?, Num::from(2));
        error(b.texts(read, &m().negative()?, Window::All), "E9-4");
    }
    let f = freeze(b, pages)?;
    let mut load = loader(pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    let window = rect(2, 1, 0, 0);
    let hits = f.texts(read, &m(), Window::Box(&window))?;
    assert_eq!(hits.iter().map(|p| p.utf8().unwrap()).collect::<Vec<_>>(), ["a", "a", "b"]);
    assert!(f.region(read, &m(), Window::Box(&window))?.is_empty(read.geom)?);
    let w = Region::from_box(read.geom, rect(2, 1, 1, 1))?;
    assert_eq!(f.region(read, &special, Window::Region(&w))?.area(read.geom)?, Num::ONE);
    Ok(())
}

// Spec 9.4.2–6. Copy the already emitted pieces. A pin label disappears,
// copied references compose once and only the grandchild becomes reachable.
#[test]
fn one_level_flattening_and_copy_identity() -> Test {
    let ctx = &mut GeomContext::default();
    let pages = &mut Pages::new();
    let child = freeze(builder("Grandchild"), pages)?;
    let mut donor = builder("Donor");
    let p = Pin::new(
        ctx,
        "P",
        m(),
        Some(Shape::Box(rect(0, 0, 6, 2))),
        Some(Point::new(1, 1)),
        None,
        None,
    )?;
    donor.place_pin(ctx, p, Pin::render_default)?;
    donor.place(ctx, m().negative()?, Shape::Box(rect(2, 0, 2, 2)), None)?;
    donor.place(ctx, Layer::new(-1, 0)?, shape(), None)?;
    donor.set_bbox(rect(0, 0, 100, 100), laylark_diag::Loc::config("donor"))?;
    let array = Array { cols: 2, rows: 1, col_step: Point::new(7, 2), row_step: Point::new(0, 9) };
    let attributes = fields(ctx, false)?;
    donor.place_ref(
        ctx,
        child,
        Reference {
            array: Some(array),
            fields: attributes,
            correspondence: Some(Arc::from(b"net".as_slice())),
            occurrence: Some(8),
            ..reference(Orient::R90, 1, 3)
        },
    )?;
    let donor = freeze(donor, pages)?;
    let mut top = builder("Top");
    top.flatten(
        &mut ReadContext::new(ctx, &mut loader(pages)),
        &donor,
        &Pose::new(Orient::MX, Point::new(0, 5)),
    )?;
    top.place(ctx, m().negative()?, Shape::Box(rect(0, 3, 2, 2)), None)?;
    let top = freeze(top, pages)?;
    let copies = &top.events()[0].copies;
    assert_eq!(copies.len(), 4);
    assert_eq!(copies[0].physical, 0..0);
    assert_eq!(copies[1].physical, 0..1);
    assert_eq!(copies[1].kind, EventKind::Polygon);
    assert_eq!(copies[1].donor.unwrap().physical_ordinal, Some(1));
    assert_eq!(copies[2].donor.unwrap().physical_ordinal, None);
    assert_eq!(copies[3].donor.unwrap().physical_ordinal, Some(3));
    assert_eq!(copies[1].pin_seq, None);
    assert!(copies[2].special.is_some());
    let placed = copies[3].instance.as_ref().unwrap();
    assert_eq!(placed.reference().pose.orient(), Some(Orient::MYR90));
    assert_eq!(placed.member(1, 0)?.pos(), &Point::new(8, 0));
    assert_eq!(placed.reference().occurrence, Some(8));
    assert!(placed.reference().correspondence.is_none());
    assert!(placed.reference().fields.props().is_none());
    assert_eq!(placed.reference().fields.plex(), Some(17));
    assert!(top.pins("P").is_none());
    assert_eq!(top.bbox()?, Some(&rect(4, 3, 2, 2)));
    let plan = Assembly::new(&mut ReadContext::new(ctx, &mut loader(pages)), &[root(0, &top)])?;
    assert_eq!(
        plan.structures().iter().map(|c| c.info().name.as_str()).collect::<Vec<_>>(),
        ["Top", "Grandchild"]
    );
    Ok(())
}

fn fields(ctx: &mut GeomContext, reverse: bool) -> Result<RecordFields> {
    let mut p = [(5, RecordString::utf8(ctx, "x")?), (7, RecordString::utf8(ctx, "y")?)];
    if reverse {
        p.reverse();
    }
    Ok(RecordFields::new(Some(2), Some(17), Some(Properties::new(ctx, &p)?))?)
}

// Spec 10.6.4 and 11.3.2. Order of properties matters only for external records.
#[test]
fn generated_and_external_equivalence() -> Test {
    let ctx = &mut GeomContext::default();
    let pages = &mut Pages::new();
    for external in [false, true] {
        let mut make = |reverse| -> Result<_> {
            let mut i = info("N", "N");
            if external {
                i.cell_source = None;
            }
            let mut b = CellBuilder::new(i, grid(), Limits::default());
            let f = fields(ctx, reverse)?;
            b.place_with_fields(ctx, m(), shape(), None, f)?;
            freeze(b, pages)
        };
        let (a, b) = (make(false)?, make(true)?);
        let plan = Assembly::new(
            &mut ReadContext::new(ctx, &mut loader(pages)),
            &[root(1, &a), root(2, &b)],
        );
        if external {
            error(plan, "E11-1");
        } else {
            assert_eq!(plan?.structures().len(), 1);
        }
    }
    Ok(())
}

// Spec 11.5.1 and 16.5.1. Marks are unordered with multiplicity. Neither a
// cache hit nor a zero-cost checking edge changes the physical hierarchy.
#[test]
fn recursive_semantics_and_bindings() -> Test {
    let ctx = &mut GeomContext::default();
    let pages = &mut Pages::new();
    let mut make = |transparent, marks: &[&str]| -> Result<_> {
        let mut i = info("L", "L");
        i.check_flatten = transparent;
        let mut b = CellBuilder::new(i, grid(), Limits::default());
        for mark in marks {
            b.annotate(Arc::from(mark.as_bytes()))?;
        }
        let c = freeze(b, pages)?;
        let mut p = builder("P");
        let handle = p.place_ref(ctx, c, Reference::default())?;
        assert_eq!(handle.check_depth_cost(), u64::from(!transparent));
        freeze(p, pages)
    };
    let a = make(true, &["a", "b", "a"])?;
    let same = make(true, &["b", "a", "a"])?;
    let fewer = make(true, &["b", "a"])?;
    let flag = make(false, &["a", "b", "a"])?;
    let mut load = loader(pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    for (other, binding, ok) in [
        (&same, None, true),
        (&a, Some(b"other".as_slice()), false),
        (&fewer, None, false),
        (&flag, None, false),
    ] {
        let plan = Assembly::new(read, &[root(2, &a), Root { id: 3, cell: other, binding }])?;
        assert_eq!(plan.structures().len(), 2);
        let selection = plan.select(read, "P");
        if ok {
            assert_eq!(selection?.unwrap().id, 2);
        } else {
            error(selection, "E11-6");
        }
        assert!(plan.root(3).is_some());
    }
    error(Assembly::new(read, &[root(2, &a), root(2, &a)]), "E5-6");
    Ok(())
}

// Spec 11.5.1, 16.6.1. Coincident references still have separate waiver scopes.
#[test]
fn placement_bijection_and_rollback() -> Test {
    let ctx = &mut GeomContext::default();
    let pages = &mut Pages::new();
    let leaf = freeze(builder("L"), pages)?;
    let mut make = |split| -> Result<_> {
        let mut top = builder("Top");
        let mut stale = None;
        let failed: Result<()> = top.transaction(|b| {
            stale = Some(b.place_ref(ctx, leaf.clone(), Reference::default())?);
            b.place(
                ctx,
                m().negative()?,
                Shape::Text(Text::new(&mut GeomContext::default(), Point::new(0, 0), "x")?),
                None,
            )?;
            Ok(())
        });
        error(failed, "E8-7");
        let first = top.place_ref(ctx, leaf.clone(), Reference::default())?;
        let second = top.place_ref(ctx, leaf.clone(), Reference::default())?;
        error(top.annotate_placement(&stale.unwrap(), Arc::from([0])), "E16-4");
        top.annotate_placement(&first, Arc::from([1]))?;
        top.annotate_placement(if split { &second } else { &first }, Arc::from([2]))?;
        freeze(top, pages)
    };
    let (a, b) = (make(false)?, make(true)?);
    let mut load = loader(pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    error(Assembly::new(read, &[root(2, &a), root(3, &b)])?.select(read, "Top"), "E11-6");
    Ok(())
}

// Spec 3.6.2, 8.2.5, 9.4.5, 13.4.1.
#[test]
fn fallible_budget_pin_and_flatten() -> Test {
    let ctx = &mut GeomContext::default();
    let pages = &mut Pages::new();
    let path = Path::new(
        ctx,
        &[Point::new(0, 0), Point::new(1, 1)],
        2.into(),
        PathEnd::Flush,
        0.into(),
        0.into(),
    )?;
    error(Pin::new(ctx, "p", m(), Some(Shape::Path(path)), None, None, None), "E13-2");
    error(
        CellBuilder::with_budget(info("A", "A"), grid(), Limits::default(), |_| false),
        "limit:layout-budget",
    );
    let mut donor = builder("D");
    donor.place(ctx, m(), shape(), None)?;
    donor.place(ctx, m(), shape(), None)?;
    let donor = freeze(donor, pages)?;
    let mut copies = 0;
    let mut b =
        CellBuilder::with_budget(info("A", "A"), grid(), Limits::default(), move |charge| {
            if matches!(charge, Charge::Copy) {
                copies += 1;
            }
            copies < 2
        })?;
    let mut load = loader(pages);
    let r = &mut ReadContext::new(ctx, &mut load);
    error(b.flatten(r, &donor, &Pose::default()), "limit:layout-budget");
    assert_eq!(b.next_sequence(), 0);
    let half = Num::ONE.div(&Num::from(2))?;
    let mut parent = builder("P");
    error(parent.flatten(r, &donor, &Pose::new(Orient::R0, Point::new(half, 0))), "E8-1");
    assert_eq!(parent.next_sequence(), 0);
    Ok(())
}

// Spec 8.5, 17.5.1. Explicit alignment bounds never reduce hierarchical coverage.
#[test]
fn hierarchical_overhang_and_special_coverage() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let mut child = builder("C");
    child.set_bbox(rect(0, 0, 1, 1), laylark_diag::Loc::config("small"))?;
    child.place(ctx, m(), Shape::Box(rect(0, 0, 6, 1)), None)?;
    child.place(ctx, Layer::new(-1, 0)?, Shape::Box(rect(-1, 0, 1, 1)), None)?;
    let child = freeze(child, &mut pages)?;
    assert_eq!(child.declared_bbox(), Some(&rect(0, 0, 1, 1)));
    let mut parent = builder("P");
    let mut spec = reference(Orient::R90, 1, 4);
    spec.pose.mag = Some(2.into());
    let p = parent.place_ref(ctx, child, spec)?;
    let parent = freeze(parent, &mut pages)?;
    assert_eq!(parent.bbox()?, Some(&rect(-1, 4, 2, 2)));
    assert_eq!(parent.content_envelope().overall, Coverage::Known(rect(-1, 2, 2, 14)));
    assert_eq!(parent.content_envelope().by_layer[&m()], Coverage::Known(rect(-1, 4, 2, 12)));
    let mut load = loader(&pages);
    let r = &mut ReadContext::new(ctx, &mut load);
    assert_eq!(p.region(r, &m(), Window::All)?.area(r.geom)?, Num::from(24));
    Ok(())
}

// Spec 8.1.5, 9.3.2 and 9.4.4. Classify the composed orientation at the read root.
#[test]
fn composed_native_rotation_and_absolute_reference() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let mut child = builder("C");
    child.place(ctx, m(), shape(), None)?;
    let child = freeze(child, &mut pages)?;
    let mut mid = builder("M");
    let turn = |angle| Reference {
        pose: Pose { angle: Some(Num::from(angle)), ..Pose::default() },
        ..Reference::default()
    };
    mid.place_ref(ctx, child.clone(), turn(30_i32))?;
    let mid = freeze(mid, &mut pages)?;
    error(mid.bbox(), "E8-9");
    let mut b = builder("T");
    let r = b.place_ref(ctx, mid.clone(), turn(60))?;
    let mut absolute = turn(90);
    absolute.pose.abs_angle = true;
    let mut raw = builder("Raw");
    raw.place_ref(ctx, child, absolute)?;
    let raw = freeze(raw, &mut pages)?;
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    error(mid.region(read, &m(), Window::All), "E9-1");
    assert_eq!(r.region(read, &m(), Window::All)?.bbox(read.geom)?, Some(rect(-1, 0, 1, 2)));
    error(b.flatten(read, &raw, &Pose::default()), "E9-5");
    error(b.flatten(read, &raw, &turn(30).pose), "E8-10");
    Ok(())
}

// Spec 9.3.5 and 13.4.1. P2 tangency does not intersect. P5 has a rational outline.
#[test]
fn round_path_window_and_manhattan_path() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let pts = [Point::new(0, 0), Point::new(3, 0)];
    let p = Path::new(ctx, &pts, 2.into(), PathEnd::Round, 0.into(), 0.into())?;
    let mut b = builder("P");
    b.place(ctx, m(), Shape::Path(p), None)?;
    let b = freeze(b, &mut pages)?;
    assert_eq!(b.bbox()?, Some(&rect(-1, -1, 5, 2)));
    {
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        error(b.region(r, &m(), Window::Box(&rect(3, 0, 2, 2))), "E9-2");
        assert!(b.region(r, &m(), Window::Box(&rect(4, 0, 2, 2)))?.is_empty(r.geom)?);
    }
    let p = Path::new(ctx, &pts, 2.into(), PathEnd::Flush, 0.into(), 0.into())?;
    error(Pin::new(ctx, "p", m(), Some(Shape::Path(p.clone())), None, None, None), "E13-2");
    let mut b = builder("B");
    b.place(ctx, m(), Shape::Path(p), None)?;
    let sealed = freeze(b, &mut pages)?;
    assert_eq!(sealed.bbox()?, Some(&rect(0, -1, 3, 2)));
    Ok(())
}

// Spec 11.4.1. Equal GDS alone cannot decide the public interface.
#[test]
fn public_interface_conflicts_and_pin_key_order() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    for reason in ["anchors", "pins", "obstructions", "order"] {
        let mut pair = Vec::new();
        for second in [false, true] {
            let mut cell = builder("Same").at(laylark_diag::Loc::config(if second {
                "second"
            } else {
                "first"
            }));
            let x = i32::from(second);
            match reason {
                "anchors" => cell.anchor(ctx, "a".into(), Anchor::Point(Point::new(x, 0)))?,
                "obstructions" => {
                    cell.obstruction(ctx, Layer::new(-1, 0)?, &Shape::Box(rect(x, 0, 1, 1)))?
                }
                _ => {
                    let names = if second { ["B", "A"] } else { ["A", "B"] };
                    for name in names {
                        let pos = if reason == "pins" { x } else { 0 };
                        let pin = Pin::new(
                            ctx,
                            name,
                            m(),
                            Some(shape()),
                            Some(Point::new(pos, 0)),
                            None,
                            None,
                        )?;
                        cell.place_pin(ctx, pin, |_, _, _| Ok::<_, LayoutError>(()))?;
                    }
                }
            }
            pair.push(freeze(cell, &mut pages)?);
        }
        let plan = Assembly::new(
            &mut ReadContext::new(ctx, &mut loader(&pages)),
            &[root(1, &pair[0]), root(2, &pair[1])],
        );
        if reason == "order" {
            assert_eq!(plan?.structures().len(), 1);
        } else {
            let err = plan.err().unwrap();
            let diag = err.diagnostic().unwrap();
            assert_eq!(diag.code.as_str(), "E11-1");
            assert_eq!(diag.related[0].loc, laylark_diag::Loc::config("first"));
            assert!(diag.message.contains(reason));
        }
    }
    Ok(())
}

// Spec 11.3.2. Visiting the first representative must not skip conflicts in
// children of a second same-name parent.
#[test]
fn merged_parent_does_not_prune_descendants() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let mut make = |x| -> Result<_> {
        let mut child = builder("L");
        child.place(ctx, m(), Shape::Box(rect(x, 0, 2, 1)), None)?;
        let mut parent = builder("Top");
        parent.set_bbox(rect(0, 0, 9, 9), laylark_diag::Loc::config("b"))?;
        parent.place_ref(ctx, freeze(child, &mut pages)?, Reference::default())?;
        freeze(parent, &mut pages)
    };
    let (a, b) = (make(0)?, make(1)?);
    let mut load = loader(&pages);
    let r = &mut ReadContext::new(ctx, &mut load);
    let e = Assembly::new(r, &[root(1, &a), root(2, &b)]).err().unwrap();
    assert!(e.diagnostic().unwrap().message.contains("structure L "));
    Ok(())
}

// Spec 9.3.2, 9.4.2. Absent layers need no member expansion. A special
// region splits into the same ordered copy identities as an ordinary region.
#[test]
fn special_split_and_missing_layer_shortcut() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let mut donor = builder("Donor");
    let special = Layer::new(-1, 0)?;
    let r = Region::union_all(ctx, &[rect(0, 0, 1, 1), rect(4, 0, 1, 1)])?;
    donor.place(ctx, special.clone(), Shape::Region(r), None)?;
    let donor = freeze(donor, &mut pages)?;
    let mut b = builder("B");
    {
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        b.flatten(read, &donor, &Pose::default())?;
    }
    let b = freeze(b, &mut pages)?;
    assert_eq!(b.events()[0].copies.len(), 2);
    assert!(
        b.events()[0].copies.iter().all(|e| e.kind == EventKind::Polygon && e.physical.is_empty())
    );
    let mut parent = builder("P");
    let h = parent.place_ref(
        ctx,
        b,
        Reference {
            array: Some(Array {
                cols: 32767,
                rows: 32767,
                col_step: Point::new(10, 0),
                row_step: Point::new(0, 10),
            }),
            ..Reference::default()
        },
    )?;
    let mut small = GeomContext::new(laylark_geom::GeomLimits { work: 12, ..Default::default() });
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(&mut small, &mut load);
    assert!(h.region(read, &m(), Window::All)?.is_empty(read.geom)?);
    assert!(h.texts(read, &special, Window::All)?.is_empty());
    Ok(())
}

fn rotated(degrees: i32) -> Reference {
    Reference {
        pose: Pose { angle: Some(degrees.into()), ..Pose::default() },
        ..Reference::default()
    }
}

fn round_path(ctx: &mut GeomContext, width: i32) -> Result<Shape> {
    Ok(Shape::Path(Path::new(
        ctx,
        &[Point::new(0, 0), Point::new(4, 0)],
        width.into(),
        PathEnd::Round,
        0.into(),
        0.into(),
    )?))
}

fn crossing(ctx: &mut GeomContext) -> Result<Shape> {
    Ok(Shape::Polygon(laylark_geom::Polygon::new(
        ctx,
        &[Point::new(0, 0), Point::new(2, 2), Point::new(2, 0), Point::new(0, 2)],
    )?))
}

fn unresolved<T>(result: Result<T>) {
    assert!(
        matches!(result, Err(LayoutError::NotImplemented(_))),
        "expected an unresolved contribution, got {:?}",
        result.err()
    );
}

// Spec 11.3.2(2), 12.4.3. Special destinations are part of external record
// identity even when the physical segments are both empty.
#[test]
fn external_special_rows_keep_layer_fields_and_multiplicity() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let mut make = |number, reverse, count| -> Result<_> {
        let mut i = info("Ext", "Ext");
        i.cell_source = None;
        let mut b = CellBuilder::new(i, grid(), Limits::default());
        let f = fields(ctx, reverse)?;
        for _ in 0..count {
            b.place_with_fields(ctx, Layer::new(number, 0)?, shape(), None, f.clone())?;
        }
        freeze(b, &mut pages)
    };
    let base = make(-1, false, 1)?;
    let same = make(-1, false, 1)?;
    let different = [make(-2, false, 1)?, make(-1, true, 1)?, make(-1, false, 2)?];
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    assert_eq!(Assembly::new(read, &[root(1, &base), root(2, &same)])?.structures().len(), 1);
    for other in different {
        assert_eq!(base.segment().hash(), other.segment().hash());
        error(Assembly::new(read, &[root(1, &base), root(2, &other)]), "E11-1");
    }
    Ok(())
}

// Spec 10.6.4, 11.3–4. Non-area special shapes still compare by fields.
#[test]
fn generated_special_text_path_and_crossing_are_compared() -> Test {
    let mut pages = Pages::new();
    let ctx = &mut GeomContext::default();
    let empty = freeze(builder("Top"), &mut pages)?;
    let text = Shape::Text(Text::new(ctx, Point::new(0, 0), "tag")?);
    for value in [text, round_path(ctx, 2)?, crossing(ctx)?] {
        let mut b = builder("Top");
        b.place(ctx, Layer::new(-1, 0)?, value, None)?;
        let other = freeze(b, &mut pages)?;
        error(
            Assembly::new(
                &mut ReadContext::new(ctx, &mut loader(&pages)),
                &[root(1, &empty), root(2, &other)],
            ),
            "E11-1",
        );
    }
    Ok(())
}

// Spec 9.3.2(7), 9.3.5. The exact grandchild makes the zero-width case
// visit the cell even with the empty-layer optimization.
#[test]
fn rotated_round_paths_classify_before_transforming() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut leaf = builder("Leaf");
    leaf.place(ctx, m(), shape(), None)?;
    let leaf = freeze(leaf, &mut pages)?;
    for width in [0, 2] {
        let mut child = builder("C");
        let p = round_path(ctx, width)?;
        child.place(ctx, m(), p, None)?;
        child.place_ref(ctx, leaf.clone(), rotated(-30))?;
        let child = freeze(child, &mut pages)?;
        let h = builder("P").place_ref(ctx, child, rotated(30))?;
        let result = h.region(&mut ReadContext::new(ctx, &mut loader(&pages)), &m(), Window::All);
        if width == 0 {
            assert_eq!(result?.area(ctx)?, Num::from(2));
        } else {
            error(result, "E9-2");
        }
    }
    Ok(())
}

// Spec 9.3.2–5. A finite window might exclude every irrational point.
// PR2 cannot decide general rotated window contact.
#[test]
fn finite_window_defers_rotated_label_and_opaque_contact() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let small = rect(0, 0, 1, 1);
    let region = Region::from_box(ctx, small.clone())?;
    let text = Shape::Text(Text::new(ctx, Point::new(3, 0), "p")?);
    for value in [text, round_path(ctx, 2)?, crossing(ctx)?] {
        let label = matches!(value, Shape::Text(_));
        let mut child = builder("C");
        child.place(ctx, m(), value, None)?;
        let h = builder("P").place_ref(ctx, freeze(child, &mut pages)?, rotated(30))?;
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        for w in [Window::Box(&small), Window::Region(&region)] {
            if label {
                unresolved(h.texts(r, &m(), w));
            } else {
                unresolved(h.region(r, &m(), w));
            }
        }
        if label {
            error(h.texts(r, &m(), Window::All), "E9-1");
        }
    }
    Ok(())
}

// Spec 9.3.2. A translated inner origin cannot yet be represented, but
// unconditional opaque errors still win and exact area may fill the window.
#[test]
fn nested_unknown_origin_keeps_traversing() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    for opaque in [false, true] {
        let mut child = builder("C");
        child.place(ctx, m(), shape(), None)?;
        if opaque {
            let path = round_path(ctx, 2)?;
            child.place(ctx, m(), path, None)?;
        }
        let mut mid = builder("M");
        let mut inner = rotated(30);
        inner.pose.origin = Point::new(10, 0);
        mid.place_ref(ctx, freeze(child, &mut pages)?, inner)?;
        let mut top = builder("P");
        let h = top.place_ref(ctx, freeze(mid, &mut pages)?, rotated(-30))?;
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        let window = rect(10, 0, 2, 1);
        if opaque {
            error(h.region(r, &m(), Window::All), "E9-2");
            unresolved(h.region(r, &m(), Window::Box(&window)));
        } else {
            unresolved(h.region(r, &m(), Window::All));
            unresolved(h.region(r, &m(), Window::Box(&window)));
            top.place(r.geom, m(), Shape::Box(window.clone()), None)?;
            assert_eq!(top.region(r, &m(), Window::Box(&window))?.bbox(r.geom)?, Some(window));
        }
    }
    Ok(())
}

// Spec 9.3.2(2,5). An irrational intermediate vertex may be hidden by a union.
#[test]
fn exact_area_can_hide_whole_plane_rotation() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut child = builder("C");
    child.place(ctx, m(), shape(), None)?;
    let mut top = builder("P");
    top.place_ref(ctx, freeze(child, &mut pages)?, rotated(30))?;
    top.place(ctx, m(), Shape::Box(rect(-20, -20, 40, 40)), None)?;
    unresolved(top.region(&mut ReadContext::new(ctx, &mut loader(&pages)), &m(), Window::All));
    let sealed = freeze(top, &mut pages)?;
    unresolved(sealed.region(&mut ReadContext::new(ctx, &mut loader(&pages)), &m(), Window::All));
    Ok(())
}

// Spec 9.4.2, 9.4.5. Compose every reference before validating copy grids.
#[test]
fn later_inexact_composed_angle_precedes_earlier_off_grid_copy() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut donor = builder("D");
    donor.place(ctx, m(), shape(), None)?;
    let mut tiny = rotated(0);
    tiny.pose.angle = Some(Num::ONE.div(&Num::from(1_i64 << 50))?);
    donor.place_ref(ctx, freeze(builder("Leaf"), &mut pages)?, tiny)?;
    let donor = freeze(donor, &mut pages)?;
    let mut top = builder("Top");
    let p = Pose::new(Orient::R90, Point::new(Num::ONE.div(&Num::from(2))?, 0));
    error(top.flatten(&mut ReadContext::new(ctx, &mut loader(&pages)), &donor, &p), "E10-3");
    assert_eq!(top.next_sequence(), 0);
    Ok(())
}

// Spec 9.4.2, 10.4.5. Shorthand angles disappear on cancellation.
// An explicitly supplied native angle retains ANGLE even when zero.
#[test]
fn flattened_angle_presence_controls_compact_reference() -> Test {
    use laylark_record::{CompactElement, ElementData};
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let leaf = freeze(builder("Leaf"), &mut pages)?;
    for (inner, outer, explicit) in [
        (reference(Orient::R90, 0, 0), Orient::R270, false),
        (reference(Orient::MY, 0, 0), Orient::MY, false),
        (rotated(90), Orient::R270, true),
    ] {
        let mut donor = builder("D");
        donor.place_ref(ctx, leaf.clone(), inner)?;
        let donor = freeze(donor, &mut pages)?;
        let mut top = builder("Top");
        top.flatten(
            &mut ReadContext::new(ctx, &mut loader(&pages)),
            &donor,
            &Pose::new(outer, Point::new(0, 0)),
        )?;
        let top = freeze(top, &mut pages)?;
        let segment = top.segment();
        let page = segment.open_page(0, &pages[&segment.directory()[0].hash])?;
        let row = page.elements().next().unwrap()?;
        if explicit {
            assert!(matches!(row.data, ElementData::Raw(_)));
        } else {
            assert!(
                matches!(row.data,ElementData::Compact(CompactElement::SRef{transform,..}) if transform==Default::default())
            );
        }
        assert_eq!(
            top.instances().next().unwrap().reference().pose.angle,
            explicit.then_some(Num::ZERO)
        );
    }
    Ok(())
}

// Spec 8.1.7 and 13.6.2. A degenerate path at the origin remains rational.
#[test]
fn rotated_origin_path_anchor_is_exact() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut child = builder("C");
    let path = Path::new(
        ctx,
        &[Point::new(0, 0), Point::new(0, 0)],
        1.into(),
        PathEnd::Flush,
        0.into(),
        0.into(),
    )?;
    child.anchor(ctx, "axis".into(), Anchor::Shape(Shape::Path(path)))?;
    let mut pose = rotated(30);
    pose.pose.origin = Point::new(4, 5);
    pose.pose.mag = Some(2.into());
    let placed = builder("P").place_ref(ctx, freeze(child, &mut pages)?, pose)?;
    let Anchor::Shape(Shape::Path(mapped)) = placed.anchor(ctx, "axis")? else {
        panic!("expected path")
    };
    assert_eq!(mapped.points(), &[Point::new(4, 5), Point::new(4, 5)]);
    assert_eq!(mapped.fields().width, Some(2.into()));
    Ok(())
}

// Spec 3.6.2. Both interleaved and trailing special events charge one work unit.
#[test]
fn visiting_special_rows_charges_shared_meter() -> Test {
    let mut usage = Vec::new();
    for extras in [false, true] {
        let mut pages = Pages::new();
        let mut b = builder("T");
        let ctx = &mut GeomContext::default();
        let label = Shape::Text(Text::new(ctx, Point::new(0, 0), "p")?);
        if extras {
            b.place(ctx, Layer::new(-1, 0)?, label.clone(), None)?;
        }
        b.place(ctx, m(), label.clone(), None)?;
        if extras {
            b.place(ctx, Layer::new(-1, 0)?, label, None)?;
        }
        let c = freeze(b, &mut pages)?;
        let before = ctx.usage().work;
        c.texts(&mut ReadContext::new(ctx, &mut loader(&pages)), &m(), Window::All)?;
        usage.push(ctx.usage().work - before);
    }
    assert_eq!(usage[1], usage[0] + 2);
    Ok(())
}

// Spec 9.3.2(7), 9.3.6. An undecided contact cannot mask a definite one.
// Exercise both visit orders and a window already filled by exact content.
#[test]
fn definite_opaque_error_outweighs_pending_contact() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut round = builder("Round");
    let p = round_path(ctx, 2)?;
    round.place(ctx, m(), p, None)?;
    let round = freeze(round, &mut pages)?;
    let mut opaque = builder("Opaque");
    let p = Path::new(
        ctx,
        &[Point::new(0, 0), Point::new(1, 1), Point::new(2, 0)],
        1.into(),
        PathEnd::Flush,
        0.into(),
        0.into(),
    )?;
    opaque.place(ctx, m(), Shape::Path(p), None)?;
    let opaque = freeze(opaque, &mut pages)?;
    for pair in [[&round, &opaque], [&opaque, &round]] {
        let mut top = builder("Top");
        top.place(ctx, m(), shape(), None)?;
        for child in pair {
            top.place_ref(ctx, Arc::clone(child), rotated(30))?;
        }
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        error(top.region(read, &m(), Window::Box(&rect(0, 0, 1, 1))), "E9-2");
    }
    Ok(())
}

fn line(ctx: &mut GeomContext, diagonal: bool, record: bool) -> Result<Shape> {
    use laylark_geom::{PathFields, RecordShape, XyKind};
    let pts = [Point::new(0, 0), if diagonal { Point::new(4, 4) } else { Point::new(8, 0) }];
    if record {
        let kind = XyKind::Path(PathFields { width: Some(2.into()), ..Default::default() });
        Ok(Shape::Record(Box::new(RecordShape::from_xy(ctx, kind, &pts, RecordFields::default())?)))
    } else {
        Ok(Shape::Path(Path::new(ctx, &pts, 2.into(), PathEnd::Flush, 0.into(), 0.into())?))
    }
}

// §8.3.6 and §9.3.4. True P6 intersection, not overlap of its rounded bounds.
#[test]
fn oracle_path_clipping_and_contact() -> Test {
    let mut output = String::new();
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut b = builder("Top");
    let p = line(ctx, false, false)?;
    b.place(ctx, m(), p, None)?;
    b.place(ctx, m().negative()?, Shape::Box(rect(1, -1, 1, 2)), None)?;
    let sealed = freeze(b, &mut pages)?;
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    writeln!(output, "P5 {}", sealed.region(read, &m(), Window::All)?.area(read.geom)?)?;
    let mut b = builder("Top");
    let p = line(ctx, true, false)?;
    b.place(ctx, m(), p, None)?;
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    writeln!(
        output,
        "P6-miss {}",
        b.region(read, &m(), Window::Box(&rect(0, 3, 1, 1)))?.area(read.geom)?
    )?;
    let err = b.region(read, &m(), Window::All).unwrap_err();
    writeln!(output, "P6-read {}", err.diagnostic().unwrap().code)?;
    b.place(ctx, m().negative()?, Shape::Box(rect(1, 1, 1, 1)), None)?;
    let err = freeze(b, &mut Pages::new()).err().unwrap();
    writeln!(output, "P6-cut {}", err.diagnostic().unwrap().code)?;
    assert_eq!(
        output.lines().collect::<Vec<_>>(),
        include_str!("oracle.txt").lines().skip(18).collect::<Vec<_>>()
    );
    record_equal!("layout/paths", output.as_bytes())?;
    Ok(())
}

// §9.3.2, §8.4.6. Inverse local windows include translation, rotation and MAG.
#[test]
fn diagonal_windows_and_record_mask_policy() -> Test {
    let ctx = &mut GeomContext::default();
    for record in [true, false] {
        let mut pages = Pages::new();
        let mut b = builder("L");
        let p = line(ctx, true, record)?;
        b.place(ctx, m(), p, None)?;
        b.place(ctx, m().negative()?, Shape::Box(rect(0, 3, 1, 1)), None)?;
        let leaf = freeze(b, &mut pages)?;
        assert_eq!(leaf.bbox()?, Some(&rect(-1, -1, 6, 6)));
        let mut spec = reference(Orient::R90, 10, 20);
        spec.pose.mag = Some(2.into());
        let h = builder("T").place_ref(ctx, leaf, spec)?;
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        error(h.region(r, &m(), Window::Box(&rect(6, 22, 2, 2))), "E9-2");
        assert!(h.region(r, &m(), Window::Box(&rect(2, 20, 2, 2)))?.is_empty(r.geom)?);
        // Only the end face touches this window.
        assert!(h.region(r, &m(), Window::Box(&rect(10, 18, 2, 2)))?.is_empty(r.geom)?);
    }
    for (diagonal, code) in [(true, "E8-5"), (false, "E8-4")] {
        let mut b = builder("L");
        let p = line(ctx, diagonal, true)?;
        b.place(ctx, m(), p, None)?;
        b.place(ctx, m().negative()?, Shape::Box(rect(0, 0, 2, 2)), None)?;
        error(freeze(b, &mut Pages::new()), code);
    }
    for width in [0, 2] {
        let mut b = builder("L");
        let p = round_path(ctx, width)?;
        b.place(ctx, m(), p, None)?;
        b.place(ctx, m().negative()?, Shape::Region(Region::default()), None)?;
        error(freeze(b, &mut Pages::new()), "E8-4");
    }
    Ok(())
}

// §9.3.2. Distinct odd multiples of 45 degrees in separate placements may form a rational union.
#[test]
fn odd_45_union_depends_on_distinct_placements() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut leaf = builder("L");
    for _ in 0..2 {
        leaf.place(ctx, m(), shape(), None)?;
    }
    let leaf = freeze(leaf, &mut pages)?;
    let mut top = builder("P");
    top.place_ref(ctx, leaf.clone(), rotated(-45))?;
    let mut load = loader(&pages);
    let r = &mut ReadContext::new(ctx, &mut load);
    error(top.region(r, &m(), Window::All), "E9-1");
    top.place_ref(r.geom, leaf, rotated(30))?;
    unresolved(top.region(r, &m(), Window::All));
    Ok(())
}

// §9.3.3. A later definite E9-1 wins over an unresolved nested origin.
#[test]
fn text_origin_error_is_independent_of_sibling_order() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut leaf = builder("L");
    let text = Text::new(ctx, Point::new(2, 0), "x")?;
    leaf.place(ctx, m(), Shape::Text(text), None)?;
    let leaf = freeze(leaf, &mut pages)?;
    let mut mid = builder("M");
    mid.place_ref(ctx, leaf.clone(), reference(Orient::R0, 10, 0))?;
    let mid = freeze(mid, &mut pages)?;
    for pair in [[&mid, &leaf], [&leaf, &mid]] {
        let mut top = builder("T");
        for c in pair {
            top.place_ref(ctx, Arc::clone(c), rotated(30))?;
        }
        error(
            top.texts(&mut ReadContext::new(ctx, &mut loader(&pages)), &m(), Window::All),
            "E9-1",
        );
    }
    Ok(())
}

// §17.2.7. A label on the shared seam is in the interior of the union.
#[test]
fn pin_cut_provenance_survives_sealing() -> Test {
    let ctx = &mut GeomContext::default();
    let mut b = builder("P");
    let p = Pin::new(
        ctx,
        "z",
        m(),
        Some(Shape::Box(rect(0, 0, 4, 4))),
        Some(Point::new(2, 2)),
        None,
        None,
    )?;
    b.place_pin(ctx, p, Pin::render_default)?;
    for x in [1, 2, 8] {
        b.place(ctx, m().negative()?, Shape::Box(rect(x, 0, 1, 4)), None)?;
    }
    let cell = freeze(b, &mut Pages::new())?;
    assert_eq!(cell.events()[0].access, Some(("z".into(), 0)));
    let warnings = cell.cut_warnings().collect::<Vec<_>>();
    assert_eq!(warnings.len(), 2);
    for e in &warnings {
        assert_eq!(e.pin_seq, Some(0));
        let cut = e.cut_info.as_deref().unwrap();
        assert_eq!(cut.negatives, [cell.events()[3].id(), cell.events()[4].id()]);
    }
    assert_eq!(warnings[0].warning_code(), Some("warning:pin-render-cut"));
    assert!(
        matches!(&warnings[0].cut_info.as_ref().unwrap().detail,CutDetail::Area{before,surviving_area,fully_cut:false}
        if *before==rect(0,0,4,4)&&*surviving_area==Num::from(8))
    );
    assert_eq!(warnings[1].warning_code(), Some("warning:label-deleted"));
    assert!(
        matches!(&warnings[1].cut_info.as_ref().unwrap().detail,CutDetail::LabelDeleted{text,position}
        if text.as_ref()==b"z"&&*position==Point::new(2,2))
    );
    Ok(())
}

// §6.2.7, §8.3.6 and §9.4. A record BOX is never a boundary. A record
// TEXT retains bytes on read and loses its donor properties on flatten.
#[test]
fn generated_records_keep_kind_fields_and_raw_labels() -> Test {
    use laylark_geom::{RecordShape, TextFields, XyKind};
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut b = builder("L");
    let common = fields(ctx, false)?;
    let xy =
        [Point::new(0, 0), Point::new(3, 0), Point::new(3, 2), Point::new(0, 2), Point::new(0, 0)];
    for (kind, points) in [(XyKind::Box, xy.as_slice()), (XyKind::Node, &xy[..1])] {
        let record = RecordShape::from_xy(ctx, kind, points, common.clone())?;
        b.place(ctx, m(), Shape::Record(Box::new(record)), None)?;
    }
    b.place(ctx, m().negative()?, Shape::Box(rect(-1, -1, 6, 6)), None)?;
    for value in [b"ok".as_slice(), b"\xff"] {
        let bytes = RecordString::bytes(ctx, value)?;
        let record = RecordShape::from_text(
            ctx,
            Point::new(8, 0),
            bytes,
            TextFields { angle: Some(Num::ZERO), ..Default::default() },
            common.clone(),
        )?;
        let shape = Shape::Record(Box::new(record));
        error(
            b.place_with_fields(
                ctx,
                m(),
                shape.clone(),
                None,
                RecordFields::new(None, None, common.props().cloned())?,
            ),
            "E8-10",
        );
        b.place(ctx, m(), shape, None)?;
    }
    let child = freeze(b, &mut pages)?;
    assert_eq!(child.bbox()?, Some(&rect(0, 0, 3, 2)));
    let mut parent = builder("P");
    {
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        assert!(child.region(r, &m(), Window::All)?.is_empty(r.geom)?);
        parent.flatten(r, &child, &Pose::new(Orient::R90, Point::new(0, 0)))?;
    }
    let parent = freeze(parent, &mut pages)?;
    assert_eq!(parent.usage().elements, 4);
    for event in parent.items() {
        assert_eq!(event.fields.elflags(), Some(2));
        assert_eq!(event.fields.plex(), Some(17));
        assert!(event.fields.props().is_none());
    }
    let labels =
        parent.texts(&mut ReadContext::new(ctx, &mut loader(&pages)), &m(), Window::All)?;
    assert_eq!(labels[0].position, Point::new(0, 8));
    assert_eq!(labels[0].utf8(), Some("ok"));
    assert_eq!(labels[1].text, b"\xff");
    Ok(())
}

// §11.3.2. A generated boundary_rec joins the ordinary area comparison.
#[test]
fn generated_boundary_record_and_box_merge() -> Test {
    use laylark_geom::{RecordShape, XyKind};
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut a = builder("L");
    let mut b = builder("L");
    let xy =
        [Point::new(0, 0), Point::new(2, 0), Point::new(2, 1), Point::new(0, 1), Point::new(0, 0)];
    let record = RecordShape::from_xy(ctx, XyKind::Boundary, &xy, RecordFields::default())?;
    a.place(ctx, m(), Shape::Record(Box::new(record)), None)?;
    b.place(ctx, m(), shape(), None)?;
    let a = freeze(a, &mut pages)?;
    let b = freeze(b, &mut pages)?;
    let plan = Assembly::new(
        &mut ReadContext::new(ctx, &mut loader(&pages)),
        &[root(1, &a), root(2, &b)],
    )?;
    assert_eq!(plan.structures().len(), 1);
    Ok(())
}

// §8.1, §9.4. Release an exclusive chain through a flattened SREF and
// resume the suspended siblings without dropping a still-shared leaf.
#[test]
fn deep_generated_chain_drop() -> Test {
    let ctx = &mut GeomContext::default();
    let shared = freeze(builder("shared"), &mut Pages::new())?;
    let mut child = freeze(builder("leaf"), &mut Pages::new())?;
    let bottom = Arc::downgrade(&child);
    for i in 0..6000 {
        let mut b = builder(&format!("N{i}"));
        if i % 10 == 0 {
            b.place_ref(ctx, shared.clone(), Reference::default())?;
        }
        b.place_ref(ctx, child, Reference::default())?;
        child = Arc::new(b.freeze(ctx, |_, _| Ok(()))?);
    }
    let mut pages = Pages::new();
    let mut donor = builder("donor");
    donor.place_ref(ctx, child, Reference::default())?;
    let donor = freeze(donor, &mut pages)?;
    let mut top = builder("top");
    top.flatten(&mut ReadContext::new(ctx, &mut loader(&pages)), &donor, &Pose::default())?;
    let top = freeze(top, &mut pages)?;
    drop(donor);
    assert!(bottom.upgrade().is_some());
    drop(top);
    assert!(bottom.upgrade().is_none());
    assert_eq!(Arc::strong_count(&shared), 1);
    Ok(())
}

// §10.4.5, §11.3.2. Cover generated graphic and reference row keys.
#[test]
fn generated_plex_presence_matters() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let leaf = freeze(builder("Leaf"), &mut pages)?;
    for reference in [false, true] {
        let mut make = |flags, plex| -> Result<_> {
            let mut cell = builder("N");
            let fields = RecordFields::new(flags, plex, None)?;
            if reference {
                cell.place_ref(ctx, leaf.clone(), Reference { fields, ..Default::default() })?;
            } else {
                let text = Text::new(ctx, Point::new(0, 0), "label")?;
                cell.place_with_fields(ctx, m(), Shape::Text(text), None, fields)?;
            }
            freeze(cell, &mut pages)
        };
        let plain = make(None, None)?;
        let flags = make(Some(0), None)?;
        let plex = make(None, Some(0))?;
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        assert_eq!(
            Assembly::new(read, &[root(0, &plain), root(1, &flags)])?.structures().len(),
            if reference { 2 } else { 1 }
        );
        error(Assembly::new(read, &[root(0, &plain), root(1, &plex)]), "E11-1");
    }
    Ok(())
}

// §10.4.3, I-06 §4. A generated row larger than one page is saved
// alongside pages by freeze. Export must also work with a separate empty store.
#[test]
fn oversized_generated_row_round_trip() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let blobs = MemoryBlobStore::default();
    let value = RecordString::bytes(ctx, &vec![0xab; 60_000])?;
    let props: Vec<_> = (1..=5).map(|i| (i, value.clone())).collect();
    let fields = RecordFields::new(None, None, Some(Properties::new(ctx, &props)?))?;
    let mut b = builder("Big");
    b.place_with_fields(ctx, m(), shape(), None, fields)?;
    let cell = freeze(b, &mut pages)?;
    let segment = cell.segment();
    let page = segment.open_page(0, &pages[&segment.directory()[0].hash])?;
    let laylark_record::ElementData::External { hash, length } =
        page.elements().next().unwrap()?.data
    else {
        panic!("expected external row");
    };
    assert!(length > 300_000);
    let (leaves, offsets) = write_leaves(Vec::new(), header(), &[&cell], &blobs, loader(&pages))?;
    let mut load = loader(&pages);
    let r = &mut ReadContext::new(ctx, &mut load);
    let plan = Assembly::new(r, &[root(0, &cell)])?;
    let (gds, spans) = plan.write(Vec::new(), header(), &blobs, loader(&pages))?;
    assert_eq!(offsets, spans);
    assert_eq!(gds, leaves);
    let raw = &pages[&hash];
    let end = gds.len() - 8; // ENDSTR, ENDLIB
    assert_eq!(&gds[end - raw.len()..end], raw.as_ref());
    assert_eq!(cell.region(r, &m(), Window::All)?.area(r.geom)?, Num::from(2));
    record_equal!("layout/generated-oversize", &gds)?;
    Ok(())
}

#[test]
fn virtual_flatten_parity_shapes_nested_refs_and_8_orients() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let blobs = MemoryBlobStore::default();
    let m1 = Layer::new(1, 0)?;
    let m2 = Layer::new(2, 0)?;
    let pt = |x: i64, y: i64| Point::new(Num::from(x), Num::from(y));
    let bx = |x0, y0, x1, y1| Shape::Box(rect(x0, y0, x1, y1));

    // Leaf cell referenced via SREF and AREF inside donor (with elflags, plex, and props).
    let mut lb = builder("Leaf");
    lb.place(ctx, m1.clone(), bx(0, 0, 1, 1), None)?;
    let leaf = freeze(lb, &mut pages)?;

    // Inner donor cell (to test nested virtual flatten).
    let mut ib = builder("Inner");
    ib.place(ctx, m1.clone(), bx(0, 0, 2, 1), None)?;
    let t_inn = Shape::Text(Text::new(ctx, pt(1, 0), "INN")?);
    ib.place(ctx, m2.clone(), t_inn, None)?;
    let inner = freeze(ib, &mut pages)?;

    // Outer donor: shapes + nested virtual flatten + SREF (with elflags/plex/props) + AREF.
    let prop_val = RecordString::utf8(ctx, "drop-me")?;
    let props = Properties::new(ctx, &[(1, prop_val)])?;
    let fields = RecordFields::new(Some(1), Some(42), Some(props))?;
    let mut db = builder("Donor");
    db.place(ctx, m1.clone(), bx(0, 0, 3, 2), None)?;
    let t_keep = Shape::Text(Text::new(ctx, pt(0, 1), "KEEP")?);
    db.place(ctx, m2.clone(), t_keep, None)?;
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        db.flatten_arc(&mut read, inner.clone(), &Pose::new(Orient::R90, pt(5, 0)))?;
    }
    db.place_ref(
        ctx,
        leaf.clone(),
        Reference {
            pose: Pose::new(Orient::R0, pt(10, 0)),
            array: None,
            fields: fields.clone(),
            correspondence: Some(Arc::from(b"corr".as_slice())),
            occurrence: Some(7),
        },
    )?;
    db.place_ref(
        ctx,
        leaf.clone(),
        Reference {
            pose: Pose::new(Orient::MX, pt(0, 10)),
            array: Some(Array { cols: 2, rows: 1, col_step: pt(3, 0), row_step: pt(0, 3) }),
            fields: RecordFields::default(),
            correspondence: None,
            occurrence: Some(8),
        },
    )?;
    let donor = freeze(db, &mut pages)?;
    assert!(!donor.virtual_flattens().is_empty());

    // Build Parent twice: once with physical flatten(), once with virtual flatten_arc(), across all 8 D4 poses.
    let orients = [
        Orient::R0,
        Orient::R90,
        Orient::R180,
        Orient::R270,
        Orient::MX,
        Orient::MXR90,
        Orient::MY,
        Orient::MYR90,
    ];
    let mut b_phys = builder("Top");
    let mut b_virt = builder("Top");
    for (idx, &orient) in orients.iter().enumerate() {
        let pose = Pose::new(orient, pt((idx as i64) * 30, (idx as i64) * 5));
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        b_phys.flatten(&mut read, &donor, &pose)?;
        b_virt.flatten_arc(&mut read, donor.clone(), &pose)?;
    }

    // Active readback parity before sealing.
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        assert_eq!(
            b_phys.region(&mut read, &m1, Window::All)?.area(read.geom)?,
            b_virt.region(&mut read, &m1, Window::All)?.area(read.geom)?
        );
        assert_eq!(
            b_phys.texts(&mut read, &m2, Window::All)?,
            b_virt.texts(&mut read, &m2, Window::All)?
        );
    }

    let c_phys = freeze(b_phys, &mut pages)?;
    let c_virt = freeze(b_virt, &mut pages)?;
    assert_eq!(c_virt.virtual_flattens().len(), 8);
    // Donor must NOT appear in parent's instances() (only Leaf refs copied from Donor).
    assert!(c_virt.instances().all(|inst| inst.target().info().name == "Leaf"));
    assert_eq!(c_phys.instances().count(), c_virt.instances().count());
    assert_eq!(c_phys.bbox()?, c_virt.bbox()?);
    assert_eq!(c_phys.content_envelope().overall, c_virt.content_envelope().overall);
    assert_eq!(c_phys.content_envelope().by_layer, c_virt.content_envelope().by_layer);

    // Sealed readback & GDS byte-for-byte parity.
    let mut load = loader(&pages);
    let mut read = ReadContext::new(ctx, &mut load);
    assert_eq!(
        c_phys.region(&mut read, &m1, Window::All)?.area(read.geom)?,
        c_virt.region(&mut read, &m1, Window::All)?.area(read.geom)?
    );
    assert_eq!(
        c_phys.texts(&mut read, &m2, Window::All)?,
        c_virt.texts(&mut read, &m2, Window::All)?
    );
    let plan_phys = Assembly::new(&mut read, &[root(0, &c_phys)])?;
    let plan_virt = Assembly::new(&mut read, &[root(0, &c_virt)])?;
    // Donor & Inner are trial-only and must NOT be emitted as GDS structures.
    let names: Vec<_> = plan_virt.structures().iter().map(|c| c.info().name.as_str()).collect();
    assert_eq!(names, ["Top", "Leaf"]);
    let (gds_phys, _) = plan_phys.write(Vec::new(), header(), &blobs, loader(&pages))?;
    let (gds_virt, _) = plan_virt.write(Vec::new(), header(), &blobs, loader(&pages))?;
    assert_eq!(gds_phys, gds_virt);
    Ok(())
}

#[test]
fn virtual_flatten_pin_labels_negative_masks_specials_and_readback() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let blobs = MemoryBlobStore::default();
    let m1 = Layer::new(1, 0)?;
    let neg_m1 = m1.negative()?;
    let spec = Layer::new(-1, 0)?;
    let pt = |x: i64, y: i64| Point::new(Num::from(x), Num::from(y));
    let bx = |x0, y0, x1, y1| Shape::Box(rect(x0, y0, x1, y1));

    // Donor with: pin geometry + pin label "IN", same-name normal text "IN", special-layer shape, and normal box.
    let mut db = builder("PinDonor");
    let pin = Pin::new(ctx, "IN", m1.clone(), Some(bx(0, 0, 2, 2)), Some(pt(1, 1)), None, None)?;
    db.place_pin::<LayoutError>(ctx, pin, |p, pending, geom| {
        pending.place(geom, p.layer().clone(), p.shape().unwrap().clone(), Some("IN".into()))?;
        let t_pin = Shape::Text(Text::new(geom, pt(1, 1), "IN")?);
        pending.place(geom, p.layer().clone(), t_pin, None)?;
        Ok(())
    })?;
    let t_norm = Shape::Text(Text::new(ctx, pt(5, 5), "IN")?);
    db.place(ctx, m1.clone(), t_norm, None)?;
    db.place(ctx, spec.clone(), bx(0, 0, 4, 4), None)?;
    db.place(ctx, m1.clone(), bx(4, 0, 6, 2), None)?;
    let donor = freeze(db, &mut pages)?;
    assert_eq!(donor.pin_label_ordinals().len(), 1);

    // Case A: Clean virtual flatten (no negative mask): pin label filtered, normal "IN" kept, special shape kept.
    let mut p_phys = builder("Clean");
    let mut p_virt = builder("Clean");
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        p_phys.flatten(&mut read, &donor, &Pose::new(Orient::R0, pt(0, 0)))?;
        p_virt.flatten_arc(&mut read, donor.clone(), &Pose::new(Orient::R0, pt(0, 0)))?;
    }
    let c_phys = freeze(p_phys, &mut pages)?;
    let c_virt = freeze(p_virt, &mut pages)?;
    assert_eq!(c_virt.virtual_flattens().len(), 1);
    assert_eq!(c_virt.virtual_flattens()[0].specials.len(), 1);
    assert!(c_virt.pins("IN").is_none());
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        let texts = c_virt.texts(&mut read, &m1, Window::All)?;
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].position, pt(5, 5));
        assert_eq!(texts[0].utf8(), Some("IN"));
        assert_eq!(
            c_phys.region(&mut read, &spec, Window::All)?.area(read.geom)?,
            c_virt.region(&mut read, &spec, Window::All)?.area(read.geom)?
        );
        let (g1, _) = Assembly::new(&mut read, &[root(0, &c_phys)])?.write(
            Vec::new(),
            header(),
            &blobs,
            loader(&pages),
        )?;
        let (g2, _) = Assembly::new(&mut read, &[root(0, &c_virt)])?.write(
            Vec::new(),
            header(),
            &blobs,
            loader(&pages),
        )?;
        assert_eq!(g1, g2);
    }

    // Case B: Parent negative mask cutting geometry, erasing box completely, and deleting normal text "IN".
    let mut n_phys = builder("Masked");
    let mut n_virt = builder("Masked");
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        n_phys.flatten(&mut read, &donor, &Pose::new(Orient::R0, pt(0, 0)))?;
        n_virt.flatten_arc(&mut read, donor.clone(), &Pose::new(Orient::R0, pt(0, 0)))?;
    }
    // Cut half of pin box (0,0)-(1,2), completely erase (4,0)-(6,2), and cover normal text at (5,5).
    for b in [&mut n_phys, &mut n_virt] {
        b.place(ctx, neg_m1.clone(), bx(0, 0, 1, 2), None)?;
        b.place(ctx, neg_m1.clone(), bx(4, 0, 6, 6), None)?;
    }
    let (f_phys, new_phys) = {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        let mut new_pages = Vec::new();
        let c = n_phys.freeze_with_loader(&mut read, |h, bytes| {
            new_pages.push((h, Arc::from(bytes)));
            Ok(())
        })?;
        (c, new_pages)
    };
    for (h, b) in new_phys {
        pages.entry(h).or_insert(b);
    }
    let (f_virt, new_virt) = {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        let mut new_pages = Vec::new();
        let c = n_virt.freeze_with_loader(&mut read, |h, bytes| {
            new_pages.push((h, Arc::from(bytes)));
            Ok(())
        })?;
        (c, new_pages)
    };
    for (h, b) in new_virt {
        pages.entry(h).or_insert(b);
    }
    // Negative overlap must safely fall back to physical materialization with identical warnings and GDS!
    let w_phys: Vec<_> = f_phys.cut_warnings().map(|e| (e.place_seq, e.warning_code())).collect();
    let w_virt: Vec<_> = f_virt.cut_warnings().map(|e| (e.place_seq, e.warning_code())).collect();
    assert_eq!(w_phys, w_virt);
    assert!(w_virt.iter().any(|(_, c)| *c == Some("warning:label-deleted")));
    let mut load = loader(&pages);
    let mut read = ReadContext::new(ctx, &mut load);
    let (g1, _) = Assembly::new(&mut read, &[root(0, &f_phys)])?.write(
        Vec::new(),
        header(),
        &blobs,
        loader(&pages),
    )?;
    let (g2, _) = Assembly::new(&mut read, &[root(0, &f_virt)])?.write(
        Vec::new(),
        header(),
        &blobs,
        loader(&pages),
    )?;
    assert_eq!(g1, g2);
    Ok(())
}

#[test]
fn virtual_flatten_m2_nested_reflect_r90_r270_angle_presence_parity() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let blobs = MemoryBlobStore::default();
    let m1 = Layer::new(1, 0)?;
    let pt = |x: i64, y: i64| Point::new(Num::from(x), Num::from(y));
    let bx = |x0, y0, x1, y1| Shape::Box(rect(x0, y0, x1, y1));

    let mut lb = builder("Leaf");
    lb.place(ctx, m1.clone(), bx(0, 0, 2, 1), None)?;
    let leaf = freeze(lb, &mut pages)?;

    // Inner places a box + reflected Leaf (reflect=True, angle=None).
    let mut ib = builder("Inner");
    ib.place(ctx, m1.clone(), bx(0, 0, 1, 1), None)?;
    ib.place_ref(
        ctx,
        leaf.clone(),
        Reference {
            pose: Pose::new(Orient::MX, pt(1, 2)),
            array: None,
            fields: RecordFields::default(),
            correspondence: None,
            occurrence: Some(1),
        },
    )?;
    let inner = freeze(ib, &mut pages)?;

    // Mid flattens Inner with R90 -> physical sets angle=Some(90).
    let mut mp = builder("Mid");
    let mut mv = builder("Mid");
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        mp.flatten(&mut read, &inner, &Pose::new(Orient::R90, pt(3, 4)))?;
        mv.flatten_arc(&mut read, inner.clone(), &Pose::new(Orient::R90, pt(3, 4)))?;
    }
    let mid_phys = freeze(mp, &mut pages)?;
    let mid_virt = freeze(mv, &mut pages)?;
    assert_eq!(mid_virt.virtual_flattens().len(), 1);

    // Top flattens Mid with R270 -> net rotation R0, but physical preserves angle=Some(0)!
    let mut tp = builder("Top");
    let mut tv = builder("Top");
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(ctx, &mut load);
        tp.flatten(&mut read, &mid_phys, &Pose::new(Orient::R270, pt(5, 6)))?;
        tv.flatten_arc(&mut read, mid_virt.clone(), &Pose::new(Orient::R270, pt(5, 6)))?;
    }
    let top_phys = freeze(tp, &mut pages)?;
    let top_virt = freeze(tv, &mut pages)?;
    assert_eq!(top_virt.virtual_flattens().len(), 1);

    let mut load = loader(&pages);
    let mut read = ReadContext::new(ctx, &mut load);
    let (g_phys, _) = Assembly::new(&mut read, &[root(0, &top_phys)])?.write(
        Vec::new(),
        header(),
        &blobs,
        loader(&pages),
    )?;
    let (g_virt, _) = Assembly::new(&mut read, &[root(0, &top_virt)])?.write(
        Vec::new(),
        header(),
        &blobs,
        loader(&pages),
    )?;
    assert_eq!(g_phys, g_virt, "M2: nested reflect+R90+R270 GDS bytes must match physical flatten");
    Ok(())
}

#[test]
fn virtual_flatten_m7_deep_chain_90_iterative_parity() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let blobs = MemoryBlobStore::default();
    let m1 = Layer::new(1, 0)?;
    let pt = |x: i64, y: i64| Point::new(Num::from(x), Num::from(y));
    let bx = |x0, y0, x1, y1| Shape::Box(rect(x0, y0, x1, y1));

    let mut b0 = builder("L0");
    b0.place(ctx, m1.clone(), bx(0, 0, 2, 1), None)?;
    let mut cur_phys = freeze(b0, &mut pages)?;
    let mut cur_virt = cur_phys.clone();

    const DEPTH: usize = 90;
    for step in 1..=DEPTH {
        let name = format!("L{step}");
        let pose = Pose::new(Orient::R0, pt(1, 0));
        let mut bp = builder(&name);
        let mut bv = builder(&name);
        {
            let mut load = loader(&pages);
            let mut read = ReadContext::new(ctx, &mut load);
            bp.flatten(&mut read, &cur_phys, &pose)?;
            bv.flatten_arc(&mut read, cur_virt.clone(), &pose)?;
        }
        cur_phys = freeze(bp, &mut pages)?;
        cur_virt = freeze(bv, &mut pages)?;
        assert_eq!(cur_virt.virtual_flattens().len(), 1);
    }

    let mut load = loader(&pages);
    let mut read = ReadContext::new(ctx, &mut load);
    let area_phys = cur_phys.region(&mut read, &m1, Window::All)?.area(read.geom)?;
    let area_virt = cur_virt.region(&mut read, &m1, Window::All)?.area(read.geom)?;
    assert_eq!(area_phys, area_virt);
    assert_eq!(cur_phys.bbox()?, cur_virt.bbox()?);
    let (g_phys, _) = Assembly::new(&mut read, &[root(0, &cur_phys)])?.write(
        Vec::new(),
        header(),
        &blobs,
        loader(&pages),
    )?;
    let (g_virt, _) = Assembly::new(&mut read, &[root(0, &cur_virt)])?.write(
        Vec::new(),
        header(),
        &blobs,
        loader(&pages),
    )?;
    assert_eq!(g_phys, g_virt, "M7: depth-90 virtual flatten chain must match physical flatten");
    Ok(())
}

#[test]
fn dbu_fast_path_respects_tight_number_bits_limit() -> Test {
    use laylark_geom::GeomLimits;
    let mut pages = Pages::new();
    let mut leaf = builder("Leaf");
    let full = &mut GeomContext::default();
    // 40_000 fits in 16 bits (< 65_536), so leaf and placement origin are each admissible under 16 bits,
    // while translated x1 = 40_000 + 40_000 = 80_000 requires 17 bits and must trigger limit:number-size.
    let leaf_box = Box2::new(full, Point::new(0, 0), Point::new(40_000, 10))?;
    leaf.place(full, m(), Shape::Box(leaf_box), None)?;
    let leaf = freeze(leaf, &mut pages)?;

    let tight = GeomLimits { number_bits: 16, ..Default::default() };

    let mut top_ref = builder("TopRef");
    let mut ctx_ref = GeomContext::new(tight);
    top_ref.place_ref(&mut ctx_ref, leaf.clone(), reference(Orient::R0, 40_000, 0))?;
    let err_ref = top_ref
        .freeze(&mut ctx_ref, |h, b| {
            pages.insert(h, Arc::from(b));
            Ok(())
        })
        .err()
        .expect("expected limit:number-size on Bounds::reference");
    assert_eq!(err_ref.diagnostic().unwrap().code.as_str(), "limit:number-size");

    let mut top_flat = builder("TopFlat");
    let mut ctx_flat = GeomContext::new(tight);
    {
        let mut load = loader(&pages);
        let mut read = ReadContext::new(&mut ctx_flat, &mut load);
        top_flat.flatten_arc(
            &mut read,
            leaf.clone(),
            &Pose::new(Orient::R0, Point::new(40_000, 0)),
        )?;
    }
    let err_flat = top_flat
        .freeze(&mut ctx_flat, |h, b| {
            pages.insert(h, Arc::from(b));
            Ok(())
        })
        .err()
        .expect("expected limit:number-size on virtual flatten");
    assert_eq!(err_flat.diagnostic().unwrap().code.as_str(), "limit:number-size");
    Ok(())
}

#[test]
fn compact_plain_box_runs_lazy_area_negative_clip_net_and_readback() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let m1 = Layer::new(1, 0)?;
    let m2 = Layer::new(2, 0)?;

    // 1. Large plain-box cell coalesces into 1 O(1) run (no Vec<Event> retained) and supports readback + lazy events().
    let mut plain = builder("PlainArray");
    for i in 0..2000_i32 {
        plain.place(ctx, m1.clone(), Shape::Box(rect(i * 2, 0, 1, 1)), None)?;
    }
    let plain_frozen = freeze(plain, &mut pages)?;
    assert_eq!(
        plain_frozen.event_runs().len(),
        1,
        "2000 same-layer boxes must coalesce into 1 run"
    );
    assert_eq!(plain_frozen.usage().placements, 2000);
    assert_eq!(plain_frozen.usage().elements, 2000);
    {
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        assert_eq!(plain_frozen.region(read, &m1, Window::All)?.area(read.geom)?, Num::from(2000));
    }
    assert_eq!(plain_frozen.events().len(), 2000);
    assert_eq!(plain_frozen.events()[1999].place_seq, 1999);

    // 2. Alternating layers compress into a single PlainBoxMixed run.
    let mut mixed = builder("MixedArray");
    for i in 0..200_i32 {
        mixed.place(ctx, m1.clone(), Shape::Box(rect(i * 2, 0, 1, 1)), None)?;
        mixed.place(ctx, m2.clone(), Shape::Box(rect(i * 2, 2, 1, 1)), None)?;
    }
    let mixed_frozen = freeze(mixed, &mut pages)?;
    assert_eq!(
        mixed_frozen.event_runs().len(),
        1,
        "alternating plain boxes should stay 1 mixed run"
    );
    {
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        assert_eq!(mixed_frozen.region(read, &m1, Window::All)?.area(read.geom)?, Num::from(200));
        assert_eq!(mixed_frozen.region(read, &m2, Window::All)?.area(read.geom)?, Num::from(200));
    }

    // 3. Plain boxes on a layer with a negative mask lazily materialize area and clip identically;
    // nets still enforce E13-1 and negatives still enforce E8-7 eagerly at place() time.
    let mut clipped = builder("Clipped");
    error(
        clipped.place(ctx, m1.clone(), Shape::Box(rect(0, 0, 0, 1)), Some("vdd".into())),
        "E13-1",
    );
    let label = Text::new(ctx, Point::new(0, 0), "bad")?;
    error(clipped.place(ctx, m1.negative()?, Shape::Text(label), None), "E8-7");
    clipped.place(ctx, m1.clone(), Shape::Box(rect(0, 0, 4, 2)), None)?;
    clipped.place(ctx, m1.clone(), Shape::Box(rect(10, 0, 2, 2)), Some("sig".into()))?;
    clipped.place(ctx, m1.negative()?, Shape::Box(rect(2, 0, 2, 2)), None)?;
    let clipped_frozen = freeze(clipped, &mut pages)?;
    assert!(clipped_frozen.events()[0].cut);
    assert_eq!(clipped_frozen.events()[1].net.as_deref(), Some("sig"));
    {
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        assert_eq!(clipped_frozen.region(read, &m1, Window::All)?.area(read.geom)?, Num::from(8));
    }
    Ok(())
}

#[test]
fn plain_box_enforces_number_bits_at_place_and_transaction_rolls_back_plain_layers() -> Test {
    // 1. PlainBox fast path must still trigger limit:number-size at place() time under tight number_bits.
    let tight = laylark_geom::GeomLimits { number_bits: 16, ..Default::default() };
    let mut ctx_tight = GeomContext::new(tight);
    let mut cell = builder("TightBox");
    error(
        cell.place(&mut ctx_tight, m(), Shape::Box(rect(100_000, 0, 1, 1)), None),
        "limit:number-size",
    );
    assert_eq!(cell.next_sequence(), 0);

    // 2. transaction() rollback truncates newly interned plain_layers along with pending entries.
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let m1 = Layer::new(1, 0)?;
    let m2 = Layer::new(2, 0)?;
    let mut tx_cell = builder("TxPlain");
    tx_cell.place(ctx, m1.clone(), Shape::Box(rect(0, 0, 2, 2)), None)?;
    let aborted: std::result::Result<(), &'static str> = tx_cell.transaction(|b| {
        b.place(ctx, m2.clone(), Shape::Box(rect(4, 0, 2, 2)), None).unwrap();
        Err("abort")
    });
    assert!(aborted.is_err());
    assert_eq!(tx_cell.next_sequence(), 1);
    tx_cell.place(ctx, m2.clone(), Shape::Box(rect(8, 0, 2, 2)), None)?;
    let frozen = freeze(tx_cell, &mut pages)?;
    assert_eq!(frozen.usage().elements, 2);
    let mut load = loader(&pages);
    let read = &mut ReadContext::new(ctx, &mut load);
    assert_eq!(frozen.region(read, &m1, Window::All)?.area(read.geom)?, Num::from(4));
    assert_eq!(frozen.region(read, &m2, Window::All)?.area(read.geom)?, Num::from(4));
    Ok(())
}

#[test]
fn wave_c_frozen_cell_and_event_run_size_guards() {
    let fc_size = std::mem::size_of::<FrozenCell>();
    let er_size = std::mem::size_of::<EventRun>();
    let ci_size = std::mem::size_of::<CellInfo>();
    eprintln!(
        "size_of::<FrozenCell>() = {fc_size} B, EventRun = {er_size} B, CellInfo = {ci_size} B"
    );
    assert!(fc_size <= 280, "FrozenCell size regressed above 280 B: {fc_size} B");
    assert!(er_size <= 40, "EventRun size regressed above 40 B: {er_size} B");
}

#[test]
fn wave_c_compact_event_runs_lossless_materialize_and_lazy_donor_meta() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let m1 = Layer::new(1, 0)?;
    let m2 = Layer::new(2, 0)?;

    // 1. Child with plain boxes + 10 distinct pin names (>8 exercises sorted binary search)
    //    plus a duplicate pin name "P0" (index 0 and 1).
    let mut child_b = builder("ChildCompact");
    child_b.place(ctx, m1.clone(), Shape::Box(rect(0, 0, 10, 4)), None)?;
    child_b.place(ctx, m2.clone(), Shape::Box(rect(0, 4, 10, 4)), None)?;
    for i in 0..10 {
        let name = format!("P{i}");
        let p = Pin::new(
            ctx,
            name,
            m1.clone(),
            Some(Shape::Box(rect(i * 2, 0, 1, 1))),
            Some(Point::new(i * 2, 0)),
            Some(Direction::Input),
            Some(PinUse::Signal),
        )?;
        child_b.place_pin(ctx, p, |pin, b, c| pin.render_default(b, c))?;
    }
    let dup = Pin::new(
        ctx,
        "P0",
        m1.clone(),
        Some(Shape::Box(rect(20, 0, 1, 1))),
        Some(Point::new(20, 0)),
        Some(Direction::Input),
        Some(PinUse::Signal),
    )?;
    child_b.place_pin(ctx, dup, |pin, b, c| pin.render_default(b, c))?;
    let child = freeze(child_b, &mut pages)?;

    assert!(
        child.event_runs().iter().any(|r| matches!(r, EventRun::PinReg { .. })),
        "expected compact EventRun::PinReg"
    );
    assert!(
        child.event_runs().iter().any(|r| matches!(r, EventRun::PinRender { is_text: false, .. })),
        "expected compact EventRun::PinRender (box)"
    );
    assert!(
        child.event_runs().iter().any(|r| matches!(r, EventRun::PinRender { is_text: true, .. })),
        "expected compact EventRun::PinRender (text)"
    );
    // pin_label_ordinals must work eagerly BEFORE flatten_arc initializes DonorMeta.
    assert_eq!(child.pin_label_ordinals().len(), 11);
    assert_eq!(child.pin_names().len(), 10);
    assert_eq!(child.pins("P0").unwrap().len(), 2);
    assert_eq!(child.pins("P9").unwrap().len(), 1);
    assert!(child.pins("MISSING").is_none());
    assert_eq!(child.pin_count(), 11);

    // Lossless event materialization check on child.
    let child_events = child.events();
    assert_eq!(child_events.len() as u64, child.usage().placements);
    let pin_regs: Vec<_> = child_events.iter().filter(|e| e.kind == EventKind::Pin).collect();
    assert_eq!(pin_regs.len(), 11);
    assert_eq!(pin_regs[0].access.as_ref().map(|(n, i)| (n.as_str(), *i)), Some(("P0", 0)));
    assert_eq!(pin_regs[10].access.as_ref().map(|(n, i)| (n.as_str(), *i)), Some(("P0", 1)));
    for reg in &pin_regs {
        let (exp_n, exp_i) = reg.access.as_ref().unwrap();
        assert_eq!(child.pin_access_at_seq(reg.place_seq), Some((exp_n.as_str(), *exp_i)));
    }

    // 2. Parent with 3 compact PlainRefs (including occurrence=Some(0), Some(77), None,
    //    angle_from_orient=true/false), 1 non-compact Full ref (mag=2), and 1 virtual flatten.
    let mut parent_virt = builder("ParentCompact");
    let mut parent_phys = builder("ParentCompact");
    let specs = [
        Reference {
            pose: Pose::new(Orient::R90, Point::new(10, 20)),
            occurrence: Some(0),
            ..Default::default()
        },
        Reference {
            pose: Pose::new(Orient::MX, Point::new(-5, 15)),
            occurrence: Some(77),
            ..Default::default()
        },
        Reference {
            pose: Pose { origin: Point::new(3, 4), ..Pose::default() },
            occurrence: None,
            ..Default::default()
        },
        Reference {
            pose: Pose { origin: Point::new(50, 60), mag: Some(Num::from(2)), ..Pose::default() },
            occurrence: Some(99),
            ..Default::default()
        },
    ];
    for spec in &specs {
        parent_virt.place_ref(ctx, child.clone(), spec.clone())?;
        parent_phys.place_ref(ctx, child.clone(), spec.clone())?;
    }
    {
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        parent_virt.flatten_arc(
            read,
            child.clone(),
            &Pose::new(Orient::R180, Point::new(100, 200)),
        )?;
        parent_phys.flatten(read, &child, &Pose::new(Orient::R180, Point::new(100, 200)))?;
    }
    let pv = freeze(parent_virt, &mut pages)?;
    let pp = freeze(parent_phys, &mut pages)?;

    let plain_refs =
        pv.event_runs().iter().filter(|r| matches!(r, EventRun::PlainRef { .. })).count();
    assert_eq!(plain_refs, 3, "three orthogonal unit-scale SREFs must compress to PlainRef");
    assert_eq!(pv.virtual_flattens().len(), 1, "lazy donor meta must allow virtual flatten");

    // Verify lossless materialization and InstanceRef parity.
    let pv_events = pv.events();
    let pv_insts: Vec<_> = pv.instances().collect();
    assert_eq!(pv_insts.len(), 4);
    assert_eq!(pv_insts[0].occurrence(), Some(0));
    assert_eq!(pv_insts[0].reference().pose.orient(), Some(Orient::R90));
    assert!(pv_insts[0].reference().pose.angle_from_orient);
    assert_eq!(pv_insts[1].occurrence(), Some(77));
    assert_eq!(pv_insts[1].reference().pose.orient(), Some(Orient::MX));
    assert_eq!(pv_insts[2].occurrence(), None);
    assert!(!pv_insts[2].reference().pose.angle_from_orient);
    assert_eq!(pv_insts[3].occurrence(), Some(99));
    for (i, inst_ref) in pv_insts.iter().enumerate() {
        let mat_inst = pv_events[i].instance.as_deref().expect("materialized instance");
        assert_eq!(inst_ref.id(), mat_inst.id());
        assert_eq!(inst_ref.occurrence(), mat_inst.reference().occurrence);
        assert_eq!(*inst_ref.pos(), *mat_inst.pos());
        assert_eq!(inst_ref.reference().pose.orient(), mat_inst.reference().pose.orient());
        assert_eq!(
            inst_ref.reference().pose.angle_from_orient,
            mat_inst.reference().pose.angle_from_orient
        );
    }

    // Verify GDS byte equality between virtual flatten (using lazy DonorMeta) and physical flatten.
    let gds_virt = {
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        let plan = Assembly::new(r, &[root(1, &pv)])?;
        plan.write(Vec::new(), header(), &MemoryBlobStore::default(), loader(&pages))?.0
    };
    let gds_phys = {
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        let plan = Assembly::new(r, &[root(1, &pp)])?;
        plan.write(Vec::new(), header(), &MemoryBlobStore::default(), loader(&pages))?.0
    };
    assert_eq!(
        gds_virt, gds_phys,
        "lazy DonorMeta virtual flatten GDS must match physical flatten"
    );
    Ok(())
}

#[test]
fn wave_c_deep_compact_plain_ref_dag_drop_no_stack_overflow() -> Test {
    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let mut leaf = builder("D0");
    leaf.place(ctx, m(), Shape::Box(rect(0, 0, 2, 2)), None)?;
    let mut cur = freeze(leaf, &mut pages)?;
    for i in 1..=3000 {
        let mut parent = builder(&format!("D{i}"));
        parent.place_ref(
            ctx,
            cur,
            Reference {
                pose: Pose::new(Orient::R0, Point::new(0, 0)),
                occurrence: Some(i as u64),
                ..Default::default()
            },
        )?;
        let frozen = freeze(parent, &mut pages)?;
        assert!(
            matches!(frozen.event_runs(), [EventRun::PlainRef { .. }]),
            "chain link must use compact EventRun::PlainRef"
        );
        cur = frozen;
    }
    drop(cur);
    Ok(())
}

#[test]
fn wave_c_high_rational_bits_lazy_bbox_and_content_envelope() -> Test {
    // Construct a REAL8-valid exact rational dbu (~1 nm) whose bit_size exceeds DEFAULT_NUMBER_BITS (4096).
    let big = Num::from(1).shl(&Num::from(4500), 16_384)?;
    let numer = &big + &Num::from(1);
    let denom = &big * &Num::from(1000);
    let dbu = numer.div(&denom)?;
    assert!(
        dbu.bit_size() > laylark_num::DEFAULT_NUMBER_BITS,
        "expected dbu.bit_size() > 4096, got {}",
        dbu.bit_size()
    );
    let grid = Grid::new(dbu.clone(), dbu.clone(), UnitSpec::Generated)?;
    let mut ctx =
        GeomContext::new(laylark_geom::GeomLimits { number_bits: 16_384, ..Default::default() });
    let mut b = CellBuilder::new(info("HighBits", "HighBits"), grid, Limits::default());
    let x1 = &dbu * &Num::from(10);
    let y1 = &dbu * &Num::from(20);
    let rect_hi =
        Box2::new(&mut ctx, Point::new(Num::ZERO, Num::ZERO), Point::new(x1.clone(), y1.clone()))?;
    b.place(&mut ctx, m(), Shape::Box(rect_hi), None)?;
    let mut pages = Pages::new();
    let frozen = Arc::new(b.freeze(&mut ctx, |h, bytes| {
        pages.insert(h, Arc::from(bytes));
        Ok(())
    })?);

    // Both lazy materializers must honor grid.dbu_fast_context() without panicking at >4096 bits.
    let bb = frozen.bbox()?.expect("lazy bbox");
    assert_eq!(bb.x0(), &Num::ZERO);
    assert_eq!(bb.y0(), &Num::ZERO);
    assert_eq!(bb.x1(), &x1);
    assert_eq!(bb.y1(), &y1);
    let env = frozen.content_envelope();
    let Coverage::Known(eb) = &env.overall else {
        panic!("expected Known content_envelope");
    };
    assert_eq!(eb, bb);
    Ok(())
}

#[test]
fn wave_c_dense_donor_flatten_linear_single_open_per_page() -> Test {
    use laylark_geom::Polygon;
    use std::cell::Cell;

    let ctx = &mut GeomContext::default();
    let mut pages = Pages::new();
    let m1 = Layer::new(1, 0)?;
    let m2 = Layer::new(2, 0)?;

    // Build a dense donor with 400 net-annotated boxes (EventRun::Full), 150 non-rect polygons
    // (EventRun::Full), 40 rendered pins (EventRun::PinReg + PinRender box/text), and plain boxes.
    let mut donor_b = builder("DenseDonor");
    for i in 0..400 {
        let x0 = i * 4;
        donor_b.place(
            ctx,
            if i % 2 == 0 { m1.clone() } else { m2.clone() },
            Shape::Box(rect(x0, 0, 2, 3)),
            Some(format!("net_{}", i % 8)),
        )?;
    }
    for i in 0..150 {
        let x0 = i * 6;
        let poly = Polygon::new(
            ctx,
            &[
                Point::new(x0, 10),
                Point::new(x0 + 4, 10),
                Point::new(x0 + 4, 12),
                Point::new(x0 + 2, 12),
                Point::new(x0 + 2, 14),
                Point::new(x0, 14),
            ],
        )?;
        donor_b.place(ctx, m1.clone(), Shape::Polygon(poly), None)?;
    }
    for i in 0..40 {
        let p = Pin::new(
            ctx,
            format!("DP{i}"),
            m2.clone(),
            Some(Shape::Box(rect(i * 4, 20, 2, 2))),
            Some(Point::new(i * 4 + 1, 21)),
            Some(Direction::Input),
            Some(PinUse::Signal),
        )?;
        donor_b.place_pin(ctx, p, |pin, b, c| pin.render_default(b, c))?;
    }
    for i in 0..60 {
        donor_b.place(ctx, m1.clone(), Shape::Box(rect(i * 3, 30, 2, 2)), None)?;
    }
    let donor = freeze(donor_b, &mut pages)?;
    let page_count = donor.segment().directory().len();
    assert!(page_count >= 1, "donor must have at least one segment page");

    let pose = Pose::new(Orient::R90, Point::new(100, 200));
    let mut parent_virt = builder("ParentDense");
    let mut parent_phys = builder("ParentDense");

    let load_calls = Cell::new(0usize);
    {
        let mut counting_load = |h: Hash| {
            load_calls.set(load_calls.get() + 1);
            pages.get(&h).cloned().ok_or(RecordError::MissingBlob(h))
        };
        let read = &mut ReadContext::new(ctx, &mut counting_load);
        parent_virt.flatten_arc(read, donor.clone(), &pose)?;
    }
    // Single forward scan over the donor segment must load each page at most once.
    assert!(
        load_calls.get() <= page_count,
        "expected <= {page_count} page loads during linear donor meta build, got {}",
        load_calls.get()
    );

    {
        let mut load = loader(&pages);
        let read = &mut ReadContext::new(ctx, &mut load);
        parent_phys.flatten(read, &donor, &pose)?;
    }
    let pv = freeze(parent_virt, &mut pages)?;
    let pp = freeze(parent_phys, &mut pages)?;
    assert_eq!(pv.virtual_flattens().len(), 1);

    let gds_virt = {
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        let plan = Assembly::new(r, &[root(1, &pv)])?;
        plan.write(Vec::new(), header(), &MemoryBlobStore::default(), loader(&pages))?.0
    };
    let gds_phys = {
        let mut load = loader(&pages);
        let r = &mut ReadContext::new(ctx, &mut load);
        let plan = Assembly::new(r, &[root(1, &pp)])?;
        plan.write(Vec::new(), header(), &MemoryBlobStore::default(), loader(&pages))?.0
    };
    assert_eq!(gds_virt, gds_phys, "dense donor virtual flatten GDS must match physical flatten");
    Ok(())
}
