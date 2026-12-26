mod common;
use common::*;
use laylark_raster::*;
use laylark_record::Bounds;

#[test]
fn isolated_stamp_matches_direct_even_across_tile_boundaries() -> std::io::Result<()> {
    let b = budget(5000);
    let s = spec().with_grid(grid(3)).unwrap();
    let footprint = Bounds { min: [1, 1], max: [12, 12] };
    let mut src = Raster::new(&b, s, 50_000).unwrap();
    src.paint(Shape::Rect([2, 3], [10, 9])).unwrap();
    src.paint(Shape::Text([3, 4])).unwrap();
    let src = src.finish().unwrap();
    let mut tiled = Raster::new(&b, s, 50_000).unwrap();
    let mut direct = Raster::new(&b, s, 50_000).unwrap();
    for [x, y] in [[-7, -4], [2, 4], [12, 9]] {
        tiled.stamp(&src, footprint, [x, y]).unwrap();
        direct.paint(Shape::Rect([x + 2, y + 3], [x + 10, y + 9])).unwrap();
        direct.paint(Shape::Text([x + 3, y + 4])).unwrap();
    }
    let (t, d) = (tiled.finish().unwrap(), direct.finish().unwrap());
    let mut bytes = [0; 288];
    for (i, p) in PLANES.into_iter().enumerate() {
        assert_eq!(t.plane(p).unwrap(), d.plane(p).unwrap());
        bytes[i * 32..i * 32 + 32].copy_from_slice(t.plane(p).unwrap());
    }
    for invalid in [
        Spec { group: 0, ..s },
        Spec { view: 1, ..s },
        Spec { revision: 0, ..s },
        Spec { k: 1, ..s },
        Spec { layer: Layer(0, 0), ..s },
    ] {
        let mut r = Raster::new(&b, invalid, 50_000).unwrap();
        assert!(r.stamp(&src, footprint, [0; 2]).is_err());
        assert!(r.finish().is_err());
    }
    let mut r = Raster::new(&b, s, 50_000).unwrap();
    assert!(r.stamp(&src, Bounds { min: [-1, 0], max: [16, 16] }, [0; 2]).is_err());
    let mut r = Raster::new(&b, s, 289).unwrap();
    assert!(matches!(r.stamp(&src, footprint, [0; 2]), Err(Error::Reduce)));
    laylark_testkit::record_equal!("stamp.bin", &bytes)
}

#[test]
fn zoom_outward_with_fractional_offset_and_clipped_source_rejection() -> std::io::Result<()> {
    let b = budget(5000);
    let s = Spec { planes: 1, origin: [-8, -8], ..spec() };
    let mut src = Raster::new(&b, s, 50_000).unwrap();
    src.paint(Shape::FillRect([-1, -1], [0, 0])).unwrap();
    let src = src.finish().unwrap();
    let dst = Spec { view: 8, width: 6, height: 6, origin: [-3, -3], ..s };
    let map = Zoom { numerator: 1, denominator: 2, offset: [-1, 0] };
    let mut z = Raster::new(&b, dst, 50_000).unwrap();
    z.preview(&src, map).unwrap();
    let small = z.finish().unwrap();
    assert_eq!(small.quality(), Quality::Preview);
    assert!(small.sample(Plane::Interior, 2, 3).unwrap());
    let mut r = Raster::new(&b, dst, 50_000).unwrap();
    assert!(r.stamp(&small, Bounds { min: [-3, -3], max: [3, 3] }, [0, 0]).is_err());
    for invalid in [
        Zoom { offset: [0, 3], ..map },
        Zoom { denominator: 0, ..map },
        Zoom { numerator: 0, ..map },
    ] {
        let mut r = Raster::new(&b, dst, 50_000).unwrap();
        assert!(r.preview(&src, invalid).is_err());
        assert!(r.finish().is_err());
    }
    let mut z = Raster::new(&b, dst, 50_000).unwrap();
    z.preview(&src, Zoom { numerator: 4, denominator: 2, offset: [1, 1] }).unwrap();
    let mut big = z.finish().unwrap();
    for row in 0..6 {
        for col in 0..6 {
            assert_eq!(
                big.sample(Plane::Interior, col, row).unwrap(),
                (1..4).contains(&col) && (2..5).contains(&row)
            );
        }
    }
    let f = big.frame(Plane::Interior).unwrap().unwrap();
    laylark_testkit::record_equal!("zoom.bin", f.bytes())
}
