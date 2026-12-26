use super::*;
use laylark_record::display::{Encoding, Plane};

#[test]
fn received_scope_is_immutable_even_with_unknown_count() -> Result<()> {
    let b = budget(10_000);
    let engine = open(&b);
    for expected in [None, Some(1)] {
        let mut s = Session::open(&b, view(), OFFER, OFFER, Default::default())?;
        let request = Begin { expected, ..begin(&engine, 1, TILES) };
        let json = Json::parse(&Message::Begin(request, Quality::Exact).to_string())?;
        s.begin_json(&json)?;
        let key = request.key;
        assert!(matches!(s.retry_tiles(key, BASE_PLANES, 2), Err(Error::Protocol(_))));
        let frame = DisplayBlock {
            revision: 1,
            view: 1,
            layer: LAYER,
            group: 0,
            payload: Payload::Tile {
                origin: [0, 0],
                width: 32,
                height: 32,
                step: 1,
                plane: Plane::Interior,
                encoding: Encoding::Full,
                data: &[],
            },
        };
        s.stage(key, 0, frame)?;
        assert!(matches!(s.retry_tiles(key, BASE_PLANES, 2), Err(Error::Protocol(_))));
        let batch = s.finish(key, End { count: 1, complete: true })?;
        assert_eq!(batch.begin, request);
        assert_eq!(batch.frames().len(), 1);
        let next = begin(&engine, 2, TILES);
        s.begin(next)?;
        assert!(matches!(s.retry_tiles(next.key, BASE_PLANES, 2), Err(Error::Protocol(_))));
    }
    Ok(())
}

#[test]
fn late_credit_cut_retries_the_whole_region() -> Result<()> {
    for credit in [300, 1] {
        let b = budget(40_000);
        let mut e = open(&b);
        let req = begin(&e, 1, TILES);
        let parts = [Part::Device(req.key.stamp, laylark_raster::Shape::Rect([3, 3], [29, 29]))];
        let mut r = e.start(req, plan(&parts))?;
        let data = Data::default();
        while r.stats().tiles == 0 {
            assert!(matches!(r.advance(req.key, &data)?, Progress::Pending));
        }
        assert!(b.charged(Class::Transfer) > 300);
        let json = Json::parse(&format!(
            r#"{{"op":"budget","credit":"{credit}","limit":"40000","kernel":"0","evaluator":"0","serial_minimum":"0","cpu":"0","gpu":"0"}}"#
        ))?;
        r.control(&json)?;
        for step in if credit == 300 { &[2, 4][..] } else { &[2, 4, 8][..] } {
            loop {
                match r.advance(req.key, &data)? {
                    Progress::Pending => continue,
                    Progress::Retry(report) => {
                        assert_eq!((report.reason, report.scope.step), (Reason::Credit, *step));
                        assert_eq!(b.charged(Class::Transfer), 0);
                        assert_eq!(b.charged(Class::Display), 0);
                        break;
                    }
                    _ => panic!("unexpected publication"),
                }
            }
        }
        let outcome = finish(r, &data);
        if credit == 300 {
            let p = outcome?;
            assert_eq!(p.batch.begin.scope.step, 4);
            assert_eq!(p.batch.frames().len(), 5);
            assert!(p.batch.frames().iter().map(|f| f.bytes().len() as u64).sum::<u64>() <= 300);
        } else {
            assert!(matches!(outcome, Err(Error::Reduce)));
            assert_eq!(b.charged(Class::Display), 0);
        }
        assert_eq!(b.charged(Class::Transfer), 0);
    }
    Ok(())
}

#[test]
fn dictionary_expansion_and_frame_copies_spend_decode_work() -> Result<()> {
    let b = budget(500_000);
    let text = [b'x'; 8192];
    for copies in [1, 2] {
        let mut bytes = Vec::new();
        let mut builder = SegmentBuilder::new(|_, row: &[u8]| {
            bytes.try_reserve(row.len()).unwrap();
            bytes.extend_from_slice(row);
            Ok(())
        });
        for _ in 0..copies {
            builder.push_compact(CompactElement::Text {
                layer: LAYER,
                origin: [3, 4],
                text: &text,
            })?;
        }
        let s = builder.finish()?;
        let pin = b.reserve(Class::Pinned, bytes.len() as u64)?;
        let data = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &bytes)?) };
        let parts = [Part::Page(page(&s))];
        // Per row: one element, two length bytes, expanded text. The
        // payload is assembled once and copied into the 56-byte-header frame.
        let payload = copies * (16 + 2 + 8192);
        let cost = copies * (1 + 2 + 8192) + 2 * payload + 56;
        for work in [1, 8192, cost - 1, cost] {
            let mut e = open(&b);
            let mut p = plan(&parts);
            p.limits.work = work;
            p.limits.frame_bytes = 32_768;
            let result = finish(e.start(begin(&e, 1, PAGE), p)?, &data);
            if work < cost {
                assert!(matches!(result, Err(Error::Reduce)));
                assert_eq!(b.charged(Class::Transfer), 0);
            } else {
                assert_eq!(result?.batch.frames()[0].bytes().len() as u64, 56 + payload);
            }
        }
    }
    Ok(())
}

#[test]
fn rebound_vectors_can_preview_but_stale_frames_cannot() -> Result<()> {
    let b = budget(80_000);
    let mut e = open(&b);
    let (s, bytes) = seal(1, false);
    let pin = b.reserve(Class::Pinned, bytes.len() as u64)?;
    let d = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &bytes)?) };
    let parts = [Part::Page(page(&s))];
    let mut old = finish(e.start(begin(&e, 1, PAGE), plan(&parts))?, &d)?;
    let src = [Part::Vectors(page(&s), &old.batch)];
    drop(finish(e.start(begin(&e, 2, TILES), plan(&src))?, &d)?);
    let mut v = view();
    v.grid.dbu_per_pixel.den = 2;
    e.control(&view_json(v), None)?;
    let new = finish(e.start(begin(&e, 3, PAGE), plan(&parts))?, &d)?;
    let zoom = Some(Zoom { numerator: 2, denominator: 1, offset: [-16, -16] });
    let rebound = [Part::Vectors(page(&s), &new.batch)];
    let p = Plan { preview: zoom, ..plan(&rebound) };
    assert_eq!(
        finish(e.start(begin(&e, 4, TILES), p)?, &Data::default())?.quality,
        Quality::Preview
    );
    // Rewriting just the envelope cannot rebind the immutable old LLDB bytes.
    old.batch.begin.key.stamp = e.session().stamp();
    old.batch.grid = v.grid;
    let stale = [Part::Vectors(page(&s), &old.batch)];
    let p = Plan { preview: zoom, ..plan(&stale) };
    assert!(matches!(finish(e.start(begin(&e, 5, TILES), p)?, &d), Err(Error::Stale)));
    Ok(())
}
