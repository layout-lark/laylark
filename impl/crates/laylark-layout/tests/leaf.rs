//! I-08 consumer examples, with real I-03 and I-06 round trips.

use laylark_diag::{Diagnostic, Kind, Loc, Value, render};
use laylark_gds::{
    reader::{Input, RawReader, ReadLimits, index_library, read_segment},
    record::RecordKind,
    writer::LibraryHeader,
};
use laylark_geom::{Box2, GeomContext, Orient, Point, Polygon, Region, Text, Transform};
use laylark_layout::*;
use laylark_num::Num;
use laylark_record::{RecordError, blob::MemoryBlobStore};
use laylark_testkit::record_equal;
use std::collections::BTreeMap;

type Test = std::result::Result<(), Box<dyn std::error::Error>>;

fn q(n: i64, d: i64) -> Num {
    Num::from(n).div(&Num::from(d)).unwrap()
}
fn grid() -> Grid {
    Grid::new(Num::ONE, Num::ONE, UnitSpec::Generated).unwrap()
}
fn info(name: &str) -> CellInfo {
    CellInfo {
        name: name.into(),
        cell_source: Some(std::sync::Arc::new(CellSource {
            root: DefinitionRoot::workspace(),
            module: "demo.lyk".into(),
            definition: "Tech.Via".into(),
        })),
        check_flatten: false,
    }
}
fn builder() -> CellBuilder {
    CellBuilder::new(info("Leaf"), grid(), Limits::default())
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> Box2 {
    Box2::new(&mut GeomContext::default(), Point::new(x, y), Point::new(x + w, y + h)).unwrap()
}
fn freeze(cell: CellBuilder) -> Result<FrozenCell> {
    cell.freeze(&mut GeomContext::default(), |_, _| Ok(()))
}
fn error<T>(result: Result<T>, code: &str) -> Diagnostic {
    let LayoutError::Diagnostic(d) = result.err().expect("expected failure") else {
        panic!("expected diagnostic")
    };
    assert_eq!(d.code.as_str(), code);
    *d
}
fn extra(d: &Diagnostic, key: &str) -> Value {
    d.extra.iter().find(|(name, _)| name == key).unwrap().1.clone()
}

// Spec 7.1–7.5 and 11.1.2.
#[test]
fn layer_domains_and_names() -> Test {
    let m = Layer::new(65535, 65535)?;
    assert_eq!(m.physical(), Some((65535, 65535)));
    let neg = m.negative()?;
    assert_eq!(neg.datatype(), -65536);
    assert_eq!(neg.to_string(), "layer(65535, 65535).neg");
    assert_eq!(neg.name_layer(), "L65535_65535_neg");
    assert_eq!(neg.physical(), None);
    error(neg.negative(), "E7-2");
    let special = Layer::new(-1, 0)?;
    assert_eq!(special.name_layer(), "Lm1_0");
    error(special.negative(), "E7-2");
    assert_eq!(Layer::new(Num::from(i128::MIN), 0)?.kind(), LayerKind::Special);
    for (l, d) in [(65536, 0), (0, -1), (-1, 65536)] {
        error(Layer::new(l, d), "E7-1");
    }
    error(Layer::new(q(-1, 2), 0), "E7-1");
    Ok(())
}

// Spec 5.6.2, 8.2.1 and 10.2.6. The alternate last byte is a real mode-2 example.
#[test]
fn exact_units_and_grid() -> Test {
    let dbu = q(1, 1000);
    let grid = Grid::new(dbu.clone(), q(1, 200), UnitSpec::Generated)?;
    let mut bytes = grid.units().bytes();
    assert_eq!(&bytes[8..], &0x3944B82FA09B5A53_u64.to_be_bytes());
    bytes[15] -= 1;
    let raw = Grid::new(dbu.clone(), q(1, 200), UnitSpec::Raw(bytes))?;
    assert_eq!(raw.units().bytes(), bytes);
    assert_eq!(raw.dbu(), &dbu);
    let (_, metres) = raw.units().values()?;
    let exact = Grid::new(dbu.clone(), dbu.clone(), UnitSpec::Exact(2.into(), metres))?;
    assert_eq!(exact.units().values()?.0, Num::from(2));
    for spec in [
        UnitSpec::Raw([0; 16]),
        UnitSpec::Exact(q(1, 3), Num::ONE),
        UnitSpec::Raw(grid.units().bytes()),
    ] {
        error(Grid::new(Num::ONE, Num::ONE, spec), "E5-4");
    }
    for (d, s) in [(0, 1), (2, 3), (1, -1)] {
        error(Grid::new(d.into(), s.into(), UnitSpec::Generated), "E5-4");
    }
    let tiny = Num::ONE.div(&Num::from(2).pow(&Num::from(300), 1024)?)?;
    error(Grid::new(tiny.clone(), tiny, UnitSpec::Generated), "E10-7");
    Ok(())
}

// Spec 8.2.2, 8.2.5 and 20.2. Check the entire placement before choosing E8-2.
#[test]
fn grid_priority_and_counts() -> Test {
    let ctx = &mut GeomContext::default();
    let mut cell = builder();
    let m = Layer::new(2, 0)?;
    let b = Box2::new(ctx, Point::new(i64::from(i32::MIN) - 1, q(1, 2)), Point::new(q(1, 2), 1))?;
    let d = error(cell.place(ctx, m.clone(), Shape::Box(b), None), "E8-1");
    assert_eq!(extra(&d, "field"), Value::from("xmax"));
    assert_eq!(extra(&d, "count"), Value::from(&Num::from(2)));
    record_equal!("grid.json", render::to_json(&d, &render::PlainSources).as_bytes())?;
    let bad = Shape::Text(Text::new(ctx, Point::new(q(1, 2), 0), "x")?);
    error(cell.place(ctx, m.negative()?, bad.clone(), None), "E8-7");
    error(cell.place(ctx, Layer::new(-1, 0)?, bad, None), "E8-1");
    let huge = Shape::Text(Text::new(ctx, Point::new(1_i64 << 31, 0), "x")?);
    error(cell.place(ctx, m.clone(), huge, None), "E8-2");
    let b = Box2::new(ctx, Point::new(q(1, 2), 0), Point::new(1, 1))?;
    let r = Region::from_box(ctx, b)?;
    let d = error(cell.place(ctx, m, Shape::Region(r), None), "E8-1");
    assert_eq!(extra(&d, "count"), Value::from(&Num::from(2)));
    assert_eq!(cell.next_sequence(), 0);
    Ok(())
}

// Spec 8.3.6, 8.4 and 13.4.1–6. The registration point on the shared seam
// is interior to the union. The other registration point is on its boundary.
#[test]
fn pin_rendering_and_masks() -> Test {
    let ctx = &mut GeomContext::default();
    let m = Layer::new(3, 5)?;
    let mut cell = builder();
    let pin = |name: &str, x: i32, dir| {
        Pin::new(
            &mut GeomContext::default(),
            name,
            m.clone(),
            Some(Shape::Box(rect(0, 0, 4, 4))),
            Some(Point::new(x, 2)),
            dir,
            None,
        )
    };
    error(pin("Z", 5, None), "E13-2");
    cell.place_pin(ctx, pin("Z", 2, None)?, Pin::render_default)?;
    cell.place_pin(ctx, pin("A", 0, None)?, Pin::render_default)?;
    cell.place_pin(ctx, pin("Z", 0, None)?, |p, b, c| {
        b.place(c, m.clone(), p.shape().unwrap().clone(), Some("Z".into())).map(|_| ())
    })?;
    error(cell.place_pin(ctx, pin("Z", 1, Some(Direction::Input))?, Pin::render_default), "E13-2");
    for x in [0, 2] {
        cell.place(ctx, m.negative()?, Shape::Box(rect(x, 0, 2, 4)), None)?;
    }
    let frozen = freeze(cell)?;
    assert_eq!(frozen.pin_names().collect::<Vec<_>>(), ["Z", "A"]);
    let z = frozen.pins("Z").unwrap();
    assert_eq!(z.len(), 2);
    assert_eq!(z[0].label_pos(), Some(&Point::new(2, 2)));
    assert_eq!(frozen.events()[6].access, Some(("Z".into(), 1)));
    assert!(frozen.events()[2].cut);
    assert_eq!(frozen.events()[5].physical, 0..1);
    assert_eq!(frozen.events()[7].pin_seq, Some(6));
    assert_eq!(frozen.usage(), Usage { placements: 10, elements: 1, points: 1 });
    assert!(frozen.bbox()?.is_none());
    Ok(())
}

// Spec 13.4, 18.1.7. A failed nested renderer leaves no registration or partial geometry.
#[test]
fn renderer_failure_is_atomic() -> Test {
    let ctx = &mut GeomContext::default();
    let m = Layer::new(2, 0)?;
    let p = Pin::new(ctx, "A", m.clone(), Some(Shape::Box(rect(0, 0, 1, 1))), None, None, None)?;
    let mut cell = builder();
    error(
        cell.place_pin(ctx, p, |p, b, c| {
            p.render_default(b, c)?;
            b.place_pin(c, p.clone(), Pin::render_default).map(|_| ())
        }),
        "E13-2",
    );
    assert_eq!(cell.next_sequence(), 0);
    let frozen = freeze(cell)?;
    assert!(frozen.pins("A").is_none());
    assert_eq!(frozen.segment().element_count(), 0);
    Ok(())
}

// Spec 8.2.3–5, 8.3.6–8 and 13.2.1.
#[test]
fn clipped_diagnostics_use_dynamic_order() -> Test {
    let ctx = &mut GeomContext::default();
    let mut cell = builder();
    let m = Layer::new(3, 0)?;
    let mask = Shape::Box(rect(1, -1, 3, 5));
    error(cell.place(ctx, m.negative()?, mask.clone(), Some("n".into())), "E13-1");
    cell.place(ctx, m.negative()?, mask, None)?;
    let tri = Polygon::new(ctx, &[Point::new(0, 0), Point::new(3, 1), Point::new(0, 2)])?;
    cell.place(ctx, m.clone(), Shape::Polygon(tri), None)?;
    cell.place(ctx, m.clone(), Shape::Box(rect(1, 1, 1, 1)), Some("n".into()))?;
    let d = error(freeze(cell), "E8-3");
    assert_eq!(extra(&d, "place_seq"), Value::from(&Num::ONE));
    assert_eq!(extra(&d, "count"), Value::from(&Num::from(2)));
    assert_eq!(extra(&d, "y"), Value::from(&q(1, 3)));
    let mut cell = builder();
    let b = Shape::Box(rect(0, 0, 1, 1));
    cell.place(ctx, m.clone(), b.clone(), Some("n".into()))?;
    cell.place(ctx, m.negative()?, b, None)?;
    error(freeze(cell), "E8-6");
    Ok(())
}

// Spec 8.5.1. The declared box cannot cull the overhanging ordinary geometry.
#[test]
fn bbox_history_and_coverage() -> Test {
    let ctx = &mut GeomContext::default();
    let mut cell = builder();
    assert!(cell.set_bbox(rect(0, 0, 1, 1), Loc::config("first"))?.is_none());
    error(cell.set_bbox(rect(0, 0, 0, 1), Loc::config("bad")), "E13-2");
    let b = Box2::new(ctx, Point::new(q(-1, 3), 0), Point::new(q(5, 3), 1))?;
    let warning = cell.set_bbox(b, Loc::config("second"))?.unwrap();
    assert_eq!(warning.code.as_str(), "warning:bbox-redefined");
    assert_eq!(warning.related[0].loc, Loc::config("first"));
    cell.place(ctx, Layer::new(0, 0)?, Shape::Box(rect(0, 0, 4, 1)), None)?;
    let frozen = freeze(cell)?;
    assert_eq!(frozen.bbox()?, Some(&rect(-1, 0, 3, 1)));
    assert_eq!(frozen.segment().directory()[0].layer_bounds[0].bounds.max, [4, 1]);
    assert_eq!(frozen.usage().placements, 1);
    Ok(())
}

// Spec 8.3.6, 8.5.3. Empty negative presence still matters.
#[test]
fn self_crossing_preservation_and_rejection() -> Test {
    let ctx = &mut GeomContext::default();
    let m = Layer::new(1, 1)?;
    let p = Shape::Polygon(Polygon::new(
        ctx,
        &[Point::new(0, 0), Point::new(2, 2), Point::new(0, 2), Point::new(2, 0)],
    )?);
    let mut cell = builder();
    cell.place(ctx, m.clone(), p.clone(), None)?;
    let frozen = freeze(cell)?;
    assert_eq!(frozen.usage().points, 5);
    error(frozen.bbox(), "E8-9");
    let mut cell = builder();
    error(cell.place(ctx, m.negative()?, p.clone(), None), "E8-7");
    cell.place(ctx, m.clone(), p, None)?;
    cell.place(ctx, m.negative()?, Shape::Region(Region::default()), None)?;
    error(freeze(cell), "E8-4");
    Ok(())
}

// Spec 3.6.2, 10.5.3. No cell is returned after a rejected budget or page.
#[test]
fn limits_and_store_failures() -> Test {
    let ctx = &mut GeomContext::default();
    let m = Layer::new(0, 0)?;
    let mut cell =
        CellBuilder::new(info("x"), grid(), Limits { placements: 1, elements: 1, points: 4 });
    let b = Shape::Box(rect(0, 0, 1, 1));
    cell.place(ctx, m.clone(), b.clone(), None)?;
    assert_eq!(
        error(cell.place(ctx, m.clone(), b.clone(), None), "limit:layout").kind,
        Kind::ResourceAbort
    );
    error(freeze(cell), "limit:layout");
    let mut cell = builder();
    cell.place(ctx, m, b, None)?;
    error(cell.freeze(ctx, |_, _| Err(RecordError::Capacity)), "limit:layout-capacity");
    Ok(())
}

// Spec 11.2.1. A trial call can seal before the output-name pass.
#[test]
fn deferred_name_validation() -> Test {
    for name in ["", "A.B", "é", &"A".repeat(33)] {
        let frozen = freeze(CellBuilder::new(info(name), grid(), Limits::default()))?;
        error(frozen.info().validate_name(), "E11-3");
    }
    info(&"_".repeat(32)).validate_name()?;
    Ok(())
}

// Spec 8.1.3, 8.3.6, 10.2.4, 10.3, 10.5.2. GDS order is execution order,
// including adjacent fragments. Two structures deliberately reverse lexical order.
#[test]
fn ordered_segment_to_gds_and_back() -> Test {
    let ctx = &mut GeomContext::default();
    let m = Layer::new(65535, 65535)?;
    let mut cell = builder();
    cell.place(ctx, m.clone(), Shape::Box(rect(0, 0, 6, 4)), Some("wire".into()))?;
    let label = Shape::Text(Text::new(ctx, Point::new(1, 2), "端")?)
        .transformed(ctx, &Transform::new(Orient::R90, 6, 0))?;
    cell.place(ctx, Layer::new(0, 0)?, label, None)?;
    cell.place(ctx, Layer::new(-1, 0)?, Shape::Box(rect(0, 0, 99, 99)), None)?;
    cell.place(ctx, m.negative()?, Shape::Box(rect(2, 0, 2, 4)), None)?;
    let mut pages = BTreeMap::new();
    let frozen = cell.freeze(ctx, |hash, bytes| {
        pages.insert(hash, bytes.to_vec());
        Ok(())
    })?;
    assert_eq!(frozen.events()[0].physical, 0..2);
    assert_eq!(frozen.events()[0].net.as_deref(), Some("wire"));
    assert_eq!(frozen.events()[1].physical, 2..3);
    assert_eq!(frozen.events()[2].physical, 3..3);
    assert!(frozen.events()[2].special.is_some());
    assert_eq!(frozen.bbox()?, Some(&rect(0, 0, 6, 4)));
    let empty = freeze(CellBuilder::new(info("A"), grid(), Limits::default()))?;
    let blobs = MemoryBlobStore::default();
    let header = LibraryHeader {
        version: 600,
        timestamps: [0; 12],
        name: b"demo",
        reference_libraries: None,
        fonts: None,
        attribute_table: None,
        generations: None,
        units: grid().units(),
    };
    let load = |h| pages.get(&h).ok_or(RecordError::MissingBlob(h));
    // Spec 5.6.3. An empty definition is legal, an empty root list is not.
    let mut staged = Vec::new();
    error(write_leaves(&mut staged, header, &[], &blobs, load), "E5-5");
    assert!(staged.is_empty());
    let (gds, offsets) = write_leaves(Vec::new(), header, &[&frozen, &empty], &blobs, load)?;
    assert_eq!(offsets[0][0].element_count, 3);
    assert!(offsets[1].is_empty());
    let (_, single) = write_leaves(Vec::new(), header, &[&frozen, &frozen], &blobs, load)?;
    assert_eq!(single.len(), 1);
    let limits = ReadLimits {
        max_bytes: 10000,
        max_records: 100,
        max_structures: 2,
        max_record_bytes: 65534,
        max_reference_depth: 0,
    };
    let index = index_library(Input::Slice(&gds), limits)?;
    assert_eq!(&*index.structures[0].name, b"Leaf");
    assert_eq!(&*index.structures[1].name, b"A");
    let range = index.structures[0].range;
    let mut reader = RawReader::new(Input::Slice(&gds), range, limits);
    let mut kinds = Vec::new();
    let mut xy = Vec::new();
    while let Some(record) = reader.next_record()? {
        let kind = record.kind().unwrap();
        kinds.push(kind);
        if kind == RecordKind::Xy {
            xy.push(
                record
                    .payload()
                    .chunks_exact(4)
                    .map(|c| i32::from_be_bytes(c.try_into().unwrap()))
                    .collect::<Vec<_>>(),
            );
        }
    }
    use RecordKind as K;
    assert_eq!(
        kinds,
        [
            K::BeginStructure,
            K::StructureName,
            K::Boundary,
            K::Layer,
            K::DataType,
            K::Xy,
            K::EndElement,
            K::Boundary,
            K::Layer,
            K::DataType,
            K::Xy,
            K::EndElement,
            K::Text,
            K::Layer,
            K::TextType,
            K::Xy,
            K::String,
            K::EndElement,
            K::EndStructure
        ]
    );
    assert_eq!(
        xy,
        [vec![0, 0, 2, 0, 2, 4, 0, 4, 0, 0], vec![4, 0, 6, 0, 6, 4, 4, 4, 4, 0], vec![4, 1]]
    );
    let imported = read_segment(Input::Slice(&gds), range, limits, &blobs, |hash, b| {
        assert_eq!(pages[&hash], b);
        Ok(())
    })?;
    assert_eq!(imported.segment.hash(), frozen.segment().hash());
    assert_eq!(imported.page_ranges[0].start, offsets[0][0].source_offset);
    record_equal!("ordered.gds", &gds)?;
    record_equal!("segment.bin", &frozen.segment().encode_header()?)?;
    Ok(())
}
