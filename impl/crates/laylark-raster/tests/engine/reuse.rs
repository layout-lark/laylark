use super::*;

#[test]
fn release_tiles_keeps_the_stamp_and_live_publication() -> Result<()> {
    let b = budget(50_000);
    let mut e = open(&b);
    let (s, bytes) = seal(1, false);
    let pin = b.reserve(Class::Pinned, bytes.len() as u64)?;
    let d = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &bytes)?) };
    let parts = [Part::Page(page(&s))];
    let stamp = e.session().stamp();
    let old = finish(e.start(begin(&e, 1, TILES), plan(&parts))?, &d)?;
    let live = b.charged(Class::Display);
    assert!(live > 0 && b.charged(Class::Scratch) > 0);
    e.release_tiles();
    assert_eq!(e.session().stamp(), stamp);
    assert_eq!(b.charged(Class::Scratch), 0);
    assert_eq!(b.charged(Class::Display), live);
    let fresh = finish(e.start(begin(&e, 2, TILES), plan(&parts))?, &d)?;
    assert_eq!(fresh.stats.hits, 0);
    assert!(
        old.batch.frames().iter().map(|f| f.bytes()).eq(fresh
            .batch
            .frames()
            .iter()
            .map(|f| f.bytes()))
    );
    Ok(())
}

#[test]
fn cache_identity_preview_and_exact_redraw() {
    let b = budget(40_000);
    let mut e = open(&b);
    let (s, bytes) = seal(1, false);
    let pin = b.reserve(Class::Pinned, bytes.len() as u64).unwrap();
    let d = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &bytes).unwrap()) };
    let parts = [Part::Page(page(&s))];
    let first = begin(&e, 1, TILES);
    drop(finish(e.start(first, plan(&parts)).unwrap(), &d).unwrap());
    let hit =
        finish(e.start(begin(&e, 2, TILES), plan(&parts)).unwrap(), &Data::default()).unwrap();
    assert_eq!(hit.stats.hits, 1);
    let mut shifted = page(&s);
    shifted.offset = [1, 0];
    assert!(matches!(
        finish(
            e.start(begin(&e, 3, TILES), plan(&[Part::Page(shifted)])).unwrap(),
            &Data::default()
        ),
        Err(Error::Need(_))
    ));
    let mut v = view();
    v.grid.dbu_per_pixel.den = 2;
    e.control(&view_json(v), None).unwrap();
    let mut p = plan(&parts);
    p.preview = Some(Zoom { numerator: 2, denominator: 1, offset: [-16, -16] });
    let old = b.charged(Class::Scratch);
    assert!(matches!(e.start(first, p), Err(Error::Stale)));
    assert_eq!(old, b.charged(Class::Scratch));
    let z = finish(e.start(begin(&e, 4, TILES), p).unwrap(), &Data::default()).unwrap();
    assert_eq!(z.quality, Quality::Preview);
    assert!(matches!(
        finish(e.start(begin(&e, 5, TILES), plan(&parts)).unwrap(), &Data::default()),
        Err(Error::Need(_))
    ));
    let fresh = finish(e.start(begin(&e, 6, TILES), plan(&parts)).unwrap(), &d).unwrap();
    assert_eq!(fresh.quality, Quality::Exact);
    assert_eq!(fresh.stats.hits, 0);
    v.grid.dpr.num = 2;
    e.control(&view_json(v), None).unwrap();
    assert!(matches!(
        finish(e.start(begin(&e, 7, TILES), p).unwrap(), &d),
        Err(Error::Unavailable(_))
    ));
    let info =
        e.invalidate(&[Change { node: 1, segment_hash: None }], Default::default()).unwrap().stamp;
    assert_eq!(info.revision, 2);
    assert_eq!(b.charged(Class::Scratch), 0);
    assert!(matches!(
        finish(e.start(begin(&e, 8, TILES), plan(&parts)).unwrap(), &Data::default()),
        Err(Error::Need(_))
    ));
}

#[test]
fn same_phase_stamp_subpixel_tab_and_direct_provider_agree() {
    use laylark_raster::{Raster, Shape, Spec};
    let b = budget(80_000);
    let mut engine = open(&b);
    let request = begin(&engine, 1, TILES);
    let spec = Spec {
        revision: 1,
        view: 1,
        group: 0,
        layer: LAYER,
        step: 1,
        origin: [0, 0],
        width: 8,
        height: 8,
        planes: BASE_PLANES,
        k: 1,
        cross_width: 1,
    };
    let ring = [[0, 0], [24, 0], [24, 8], [13, 8], [13, 24], [11, 24], [11, 8], [0, 8]];
    let mut stamp = Raster::new(&b, spec, 50_000).unwrap();
    stamp.paint(Shape::SubpixelPolygon { rings: &[&ring], units_per_pixel: 4 }).unwrap();
    let source = stamp.finish().unwrap();
    let parts = [Part::Stamp {
        source: &source,
        footprint: Bounds { min: [0, 0], max: [7, 7] },
        offset: [2, 3],
    }];
    let via_engine =
        finish(engine.start(request, plan(&parts)).unwrap(), &Data::default()).unwrap();
    let mut direct = Raster::new(&b, Spec { width: 32, height: 32, ..spec }, 100_000).unwrap();
    direct
        .paint(Shape::SubpixelPolygon {
            rings: &[&ring.map(|[x, y]| [x + 8, y + 12])],
            units_per_pixel: 4,
        })
        .unwrap();
    let mut tile = direct.finish().unwrap();
    let mut session = Session::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
    let result = session
        .render(
            request.key,
            Scope { target: Target::Vectors, ..request.scope },
            Admission::Bitmap,
            &[1],
            |_| panic!(),
            Some(&mut tile),
        )
        .unwrap();
    let expected = result.batch.unwrap();
    assert_eq!(expected.frames().len(), 5);
    assert_eq!(expected.frames().len(), via_engine.batch.frames().len());
    for (x, y) in expected.frames().iter().zip(via_engine.batch.frames()) {
        assert_eq!(x.bytes(), y.bytes());
    }
}

#[test]
fn cache_requires_layer_step_segment_and_filter_compatibility() {
    let b = budget(50_000);
    let mut e = open(&b);
    let (s, bytes) = seal(1, false);
    let pin = b.reserve(Class::Pinned, bytes.len() as u64).unwrap();
    let d = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &bytes).unwrap()) };
    let parts = [Part::Page(page(&s))];
    let mut req = begin(&e, 1, Target::Vectors);
    let mut p = plan(&parts);
    p.admission = Admission::Bitmap;
    drop(finish(e.start(req, p).unwrap(), &d).unwrap());
    for id in 2..=5 {
        req = begin(&e, id, TILES);
        let mut addr = page(&s);
        match id {
            2 => req.scope.layer = Layer(1, 4),
            3 => req.scope.step = 2,
            4 => addr.segment = Hash::of(b"replacement"),
            _ => req.scope.group = 17,
        }
        assert!(matches!(
            finish(e.start(req, plan(&[Part::Page(addr)])).unwrap(), &Data::default()),
            Err(Error::Need(_))
        ));
    }
}
