//! Logical cost and memory guard, including the full 100k layer on native and WASI.
use laylark_geom::{Box2, ContentEnvelope, GeomContext, LayerIndex, LayerItem, Point};
use std::fmt::Write;

type Test = Result<(), Box<dyn std::error::Error>>;

fn coords(id: u64) -> (u64, u64) {
    (3 * (id % 250), 3 * (id / 250))
}

fn layer(n: u64) -> Result<Vec<LayerItem>, Box<dyn std::error::Error>> {
    let mut items = Vec::new();
    items.try_reserve_exact(usize::try_from(n + 2)?)?;
    let setup = &mut GeomContext::default();
    for i in 0..n {
        let id = i * 7919 % n;
        let (x, y) = coords(id);
        let bounds = Box2::new(setup, Point::new(x, y), Point::new(x + 2, y + 2))?;
        items.push(LayerItem { ordinal: id, content_envelope: ContentEnvelope::Known(bounds) });
    }
    items.push(LayerItem { ordinal: n, content_envelope: ContentEnvelope::Empty });
    items.push(LayerItem { ordinal: u64::MAX, content_envelope: ContentEnvelope::Unknown });
    Ok(items)
}

#[test]
fn packed_layer_scale() -> Test {
    let mut rows = String::new();
    let mut previous = None;
    for n in [25_000u64, 50_000, 100_000] {
        let items = layer(n)?;
        let mut slot = LayerIndex::new(&items);
        assert_eq!(slot.resident_bytes(), 0);
        let mut build = GeomContext::default();
        let tree = slot.prepare(&mut build)?;
        let bytes = tree.resident_bytes();
        let stats = build.usage();
        assert_eq!(stats.index_build_bytes, bytes);
        assert_eq!(stats.peak_scratch_bytes, bytes);
        assert!(bytes <= 20 * n && stats.work <= 48 * n);
        if let Some((old_work, old_bytes)) = previous {
            assert!(10 * stats.work <= 23 * old_work);
            assert!(10 * bytes <= 21 * old_bytes);
        }
        previous = Some((stats.work, bytes));

        // Probe each quadrant at closed upper-right vertices. A full scan would
        // test 64*n entries. Both the count and fill traversals are metered.
        let mut probes = GeomContext::default();
        for i in 0..64 {
            let id = (i * 7919 + 7) % n;
            let (x, y) = coords(id);
            let p = Point::new(x + 2, y + 2);
            let w = Box2::new(&mut GeomContext::default(), p.clone(), p)?;
            assert_eq!(tree.query(&mut probes, Some(&w))?, [id, u64::MAX]);
        }
        let local = probes.usage();
        assert_eq!(local.index_build_bytes, 0);
        assert_eq!(local.peak_scratch_bytes, bytes + 16);
        assert!(local.index_node_visits > 0 && local.work <= 64 * 1500, "{n}: {local:?}");

        let mut all = GeomContext::default();
        let result = tree.query(&mut all, None)?;
        assert!(result.iter().copied().eq((0..n).chain([u64::MAX])));
        assert_eq!(all.usage().peak_scratch_bytes, bytes + 8 * (n + 1));
        assert_eq!(all.usage().index_node_visits, 0);
        writeln!(
            rows,
            "{n} {} {bytes} {} {} {}",
            stats.work,
            local.work,
            local.index_node_visits,
            all.usage().peak_scratch_bytes
        )?;
    }
    laylark_testkit::record_equal!("v1/spatial-scale", rows.as_bytes())?;
    Ok(())
}
