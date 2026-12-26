mod common;

use common::*;
use laylark_raster::*;
use laylark_record::{Bounds, display::Payload};
use laylark_view::{
    budget::Class,
    session::{Ratio, Viewport},
};

#[test]
fn projection_snaps_once_even_at_negative_ties() {
    let mut view =
        Viewport { grid: grid(3), device_box: Bounds { min: [-6, -4], max: [5, 3] }, credit: 0 };
    assert_eq!(project(view, [0, 0]).unwrap(), [-1, -1]);
    view.grid.center = [Ratio { num: 1, den: 3 }; 2];
    view.grid.offset = [3, -2];
    assert_eq!(project(view, [1, -1]).unwrap(), [3, -5]);
    for (n, expected) in [(-7, -4), (-1, -1), (1, 0), (3, 1), (7, 3)] {
        assert_eq!(snap(n, 2).unwrap(), expected);
    }
    assert!(snap(1, 0).is_err());
    assert!(matches!(snap(i128::MAX, 1), Err(Error::Reduce)));
    view.grid.dbu_per_pixel = Ratio { num: 1, den: u32::MAX };
    view.grid.center[0].den = u32::MAX;
    assert!(matches!(project(view, [i64::MAX; 2]), Err(Error::Reduce)));
}

#[test]
fn extreme_intersections_and_clip() {
    let b = budget(5000);
    let (lo, hi) = (i64::MIN, i64::MAX);
    let mut r = Raster::new(&b, spec(), 50_000).unwrap();
    r.paint(Shape::Triangle([[lo, lo], [hi, lo], [hi, hi]])).unwrap();
    r.paint(Shape::Edge([lo, lo], [hi, hi])).unwrap();
    r.paint(Shape::Text([hi, lo])).unwrap();
    let t = r.finish().unwrap();
    for y in 0..16 {
        for x in 0..16 {
            assert_eq!(t.sample(Plane::Interior, x, 15 - y).unwrap(), x >= y);
            assert_eq!(t.sample(Plane::Bottom, x, 15 - y).unwrap(), y == x || y == x + 1);
        }
    }
    assert!(t.sample(Plane::Top, 16, 0).is_err());
    let s = Spec { origin: [i32::MAX, i32::MIN], step: u32::MAX, ..spec() };
    let mut r = Raster::new(&b, s, 50_000).unwrap();
    r.paint(Shape::FillRect([lo; 2], [hi; 2])).unwrap();
    r.paint(Shape::Edge([hi, hi], [lo, lo])).unwrap();
    assert!(r.finish().unwrap().plane(Plane::Interior).unwrap().iter().all(|&b| b == 255));
}

#[test]
fn budget_stops_before_growth_and_blocks_partial_publication() {
    let b = budget(512);
    let s = spec();
    for invalid in [
        Spec { planes: 0, ..s },
        Spec { planes: 512, ..s },
        Spec { k: 0, ..s },
        Spec { cross_width: 0, ..s },
        Spec { step: 0, ..s },
        Spec { width: 0, ..s },
        Spec { height: 0, ..s },
    ] {
        assert!(matches!(Raster::new(&b, invalid, 1_000), Err(Error::Protocol(_))));
    }
    let huge = Spec { width: u16::MAX, height: u16::MAX, ..s };
    assert!(matches!(Raster::new(&b, huge, u64::MAX), Err(Error::Reduce)));
    assert!(matches!(Raster::new(&b, s, 0), Err(Error::Reduce)));
    let mut r = Raster::new(&b, s, 293).unwrap();
    r.paint(Shape::Text([1, 2])).unwrap();
    assert!(matches!(r.paint(Shape::Text([2, 3])), Err(Error::Reduce)));
    assert!(matches!(r.finish(), Err(Error::Reduce)));
    let mut r = Raster::new(&b, s, 1_000).unwrap();
    assert!(matches!(
        r.paint(Shape::Polygon(&[&[[1, 1], [2, 1], [2, 2], [1, 2]]])),
        Err(Error::Reduce)
    ));
    assert!(r.finish().is_err());
    assert_eq!(b.charged(Class::Scratch), 0);
    let mut r = Raster::new(&b, s, 1_000).unwrap();
    r.paint(Shape::Text([1, 1])).unwrap();
    let mut t = r.finish().unwrap();
    assert_eq!(b.charged(Class::Scratch), 288);
    b.update(laylark_view::budget::Usage { gpu: 165, ..b.usage() }).unwrap();
    // 59 bytes left. 56 header + 3 RLE bytes fit, the temporary 3 bytes do not.
    assert!(matches!(t.frame(Plane::TextOrigin), Err(Error::Reduce)));
    assert_eq!(b.charged(Class::Transfer), 0);
}

#[test]
fn raw_on_tie_and_transfer_lifetime() -> std::io::Result<()> {
    let b = budget(60);
    let s = Spec { height: 1, planes: 1 << 5, ..spec() };
    let mut r = Raster::new(&b, s, 500).unwrap();
    r.paint(Shape::Text([15, 0])).unwrap();
    let mut t = r.finish().unwrap();
    assert!(t.plane(Plane::Top).is_err());
    let f = t.frame(Plane::TextOrigin).unwrap().unwrap();
    drop(t);
    assert_eq!(b.charged(Class::Transfer), 58);
    assert_eq!(b.charged(Class::Scratch), 0);
    assert!(matches!(
        f.block().unwrap().payload,
        Payload::Tile { encoding: Encoding::Raw, data: [0, 128], .. }
    ));
    laylark_testkit::record_equal!("tie.bin", f.bytes())?;
    drop(f);
    assert_eq!(b.charged(Class::Transfer), 0);
    Ok(())
}

#[test]
fn reduction_preserves_coverage_in_every_plane() -> std::io::Result<()> {
    let b = budget(3000);
    let pressure = budget(75);
    let s = spec();
    assert!(matches!(Raster::new(&pressure, s, 100_000), Err(Error::Reduce)));
    assert!(matches!(Raster::admit(&pressure, s, 100_000, &[1, 3]), Err(Error::Reduce)));
    assert!(Raster::admit(&b, s, 100_000, &[0]).is_err());
    assert!(Raster::admit(&b, s, 100_000, &[2, 1]).is_err());
    let mut coarse = Raster::admit(&pressure, s, 100_000, &[1, 2, 4]).unwrap();
    let mut exact = Raster::new(&b, s, 100_000).unwrap();
    assert_eq!(coarse.spec().step, 2);
    for r in [&mut coarse, &mut exact] {
        r.paint(Shape::Rect([-4, 2], [9, 7])).unwrap();
        r.paint(Shape::Rect([11, 4], [14, 14])).unwrap();
        r.paint(Shape::Triangle([[-2, 1], [15, 5], [3, 14]])).unwrap();
        r.paint(Shape::Text([15, 0])).unwrap();
    }
    let (a, c) = (exact.finish().unwrap(), coarse.finish().unwrap());
    assert_eq!(a.quality(), Quality::Exact);
    assert_eq!(c.quality(), Quality::Preview);
    let mut bytes = [0; 72];
    for (i, p) in PLANES.into_iter().enumerate() {
        bytes[i * 8..i * 8 + 8].copy_from_slice(c.plane(p).unwrap());
        for row in 0..8 {
            for col in 0..8 {
                let expected =
                    (0..4).any(|n| a.sample(p, col * 2 + n % 2, row * 2 + n / 2).unwrap());
                assert_eq!(c.sample(p, col, row).unwrap(), expected);
            }
        }
    }
    laylark_testkit::record_equal!("reduced.bin", &bytes)
}

#[test]
fn sparse_optional_mask_and_actual_step_survive_the_wire() -> std::io::Result<()> {
    let b = budget(1_000);
    let s = Spec { origin: [-11, -9], planes: ALL_PLANES & !BASE_PLANES, ..spec() };
    assert!(matches!(Raster::admit(&b, s, 0, &[1, 2]), Err(Error::Reduce)));
    let mut r = Raster::admit(&b, s, 10_000, &[4]).unwrap();
    r.paint(Shape::Rect([-10, -7], [2, 4])).unwrap();
    let mut t = r.finish().unwrap();
    assert!(t.frame(Plane::Interior).is_err());
    assert!(t.frame(Plane::CrossVertical).unwrap().is_none());
    assert!(t.sample(Plane::Vertex, 0, 3).unwrap());
    let frame = t.frame(Plane::CrossHorizontal).unwrap().unwrap();
    let block = frame.block().unwrap();
    assert!(matches!(
        block.payload,
        Payload::Tile {
            origin: [-11, -9],
            width: 4,
            height: 4,
            step: 4,
            plane: Plane::CrossHorizontal,
            ..
        }
    ));
    laylark_testkit::record_equal!("optional.bin", frame.bytes())
}
