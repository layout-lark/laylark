//! Emit actual W25 frames. The independent JS oracle draws once across tile seams.
mod common;
use common::*;
use laylark_raster::*;
use laylark_record::display::Payload;

fn draw(r: &mut Raster<'_>, case: i64) -> Result<()> {
    use Shape::*;
    let outer = [[2, 2], [30, 2], [30, 26], [2, 26]];
    let hole = [[9, 7], [9, 16], [21, 16], [21, 7]];
    match case {
        0 => {
            r.paint(Rect([-4, -3], [22, 10]))?;
            r.paint(Rect([27, 1], [35, 26]))?;
            r.paint(Rect([4, 11], [19, 26]))
        }
        1 => {
            r.paint(Polygon(&[&[[2, 12], [15, -1], [28, 12], [15, 25]]]))?;
            r.paint(Cross([2, 12], [28, 12]))?;
            r.paint(Cross([15, -1], [15, 25]))
        }
        2 => r.paint(Polygon(&[&[[-12, 1], [21, -4], [42, 8], [29, 27], [4, 23]]])),
        3 => r.paint(Polygon(&[&[[0, 0], [28, 0], [28, 6], [12, 6], [12, 21], [0, 21]]])),
        4 => r.paint(Polygon(&[&outer, &hole])),
        5 => r.paint(Polygon(&[&[
            outer[0], hole[0], hole[1], hole[2], hole[3], hole[0], outer[0], outer[1], outer[2],
            outer[3], outer[0],
        ]])),
        6 => r.paint(Polygon(&[&[[2, 2], [22, 22], [2, 22], [22, 2], [2, 2]]])),
        7 => {
            r.paint(Polygon(&[&[[1, 1], [5, 5], [8, 8]], &[]]))?;
            r.paint(Triangle([[0, 0], [3, 6], [6, 12]]))?;
            r.paint(Edge([1, 2], [1, 2]))
        }
        8 => {
            r.paint(Rect([snap(-13, 2)?, snap(-15, 4)?], [snap(31, 2)?, snap(45, 4)?]))?;
            for p in [[-8, -6], [14, 10], [15, 11], [44, 30], [45, 31]] {
                r.paint(Text(p))?;
                r.paint(Vertex(p))?;
            }
            r.paint(Edge([-22, -8], [57, 34]))
        }
        9 => r.paint(FillRect([i64::from(i32::MIN); 2], [i64::from(i32::MAX); 2])),
        10 => Ok(()),
        11 => {
            for y in -6..31 {
                for x in -8..45 {
                    if (x + y) % 2 == 0 {
                        r.paint(Text([x, y]))?;
                    }
                }
            }
            r.paint(Vertex([44, -6]))
        }
        12 => {
            r.paint(FillRect([-5, 5], [18, 19]))?;
            r.paint(Triangle([[18, 5], [32, 10], [18, 19]]))?;
            for (a, b) in [
                ([-5, 5], [18, 5]),
                ([18, 5], [32, 10]),
                ([32, 10], [18, 19]),
                ([18, 19], [-5, 19]),
                ([-5, 19], [-5, 5]),
            ] {
                r.paint(Edge(a, b))?;
            }
            Ok(())
        }
        // Exercise mixed signs, reversed directions, and odd/even cross widths.
        n => {
            let a = [(n * 31) % 59 - 12, (n * 17) % 43 - 10];
            let b = [(n * 13) % 61 - 9, (n * 7) % 41 - 4];
            r.paint(Triangle([a, b, [7, 16]]))?;
            r.paint(Edge(a, b))?;
            r.paint(Cross(a, b))
        }
    }
}

#[test]
fn reference() -> std::io::Result<()> {
    let budget = budget(1_000_000);
    let mut bytes = Vec::new();
    for case in 0..45 {
        for dpr in [2, 3, 4, 6] {
            for (origin, width, height) in [
                ([-8, -6], 53, 37),
                ([-8, -6], 23, 17),
                ([15, -6], 30, 17),
                ([-8, 11], 23, 20),
                ([15, 11], 30, 20),
            ] {
                let s = Spec { origin, width, height, ..spec() }.with_grid(grid(dpr)).unwrap();
                let mut r = Raster::new(&budget, s, 1_000_000).unwrap();
                draw(&mut r, case).unwrap();
                let mut tile = r.finish().unwrap();
                let count = bytes.len();
                bytes.try_reserve(1).unwrap();
                bytes.push(0);
                for plane in PLANES {
                    let Some(frame) = tile.frame(plane).unwrap() else {
                        assert!(tile.plane(plane).unwrap().iter().all(|&b| b == 0));
                        continue;
                    };
                    let block = frame.block().unwrap();
                    assert!(matches!(block.payload, Payload::Tile { plane: p, .. } if p == plane));
                    assert_eq!(block.encode(u64::MAX).unwrap(), frame.bytes());
                    bytes.try_reserve(frame.bytes().len()).unwrap();
                    bytes[count] += 1;
                    bytes.extend_from_slice(frame.bytes());
                }
            }
        }
    }
    laylark_testkit::record_equal!("reference.bin", &bytes)
}

#[test]
fn narrow_tab_preserves_both_outlines() -> std::io::Result<()> {
    let b = budget(4096);
    let s = Spec { width: 8, height: 8, ..spec() };
    let mut polygon = Raster::new(&b, s, 4096).unwrap();
    let mut explicit = Raster::new(&b, s, 4096).unwrap();
    let ring = [[0, 0], [24, 0], [24, 8], [13, 8], [13, 24], [11, 24], [11, 8], [0, 8]];
    let q = ring.map(|p| p.map(|x| snap(i128::from(x), 4).unwrap()));
    polygon.paint(Shape::SubpixelPolygon { rings: &[&ring], units_per_pixel: 4 }).unwrap();
    explicit.paint(Shape::FillRect([0, 0], [6, 2])).unwrap();
    for (a, b) in q.into_iter().zip(q.into_iter().cycle().skip(1)) {
        explicit.paint(Shape::Edge(a, b)).unwrap();
    }
    let (p, e) = (polygon.finish().unwrap(), explicit.finish().unwrap());
    assert!(p.sample(Plane::Right, 2, 3).unwrap());
    assert!(p.sample(Plane::Left, 3, 3).unwrap());
    assert!(p.sample(Plane::Vertex, 3, 1).unwrap());
    let mut bytes = [0; 72];
    for (chunk, plane) in bytes.chunks_exact_mut(8).zip(PLANES) {
        chunk.copy_from_slice(p.plane(plane).unwrap());
        assert_eq!(chunk, e.plane(plane).unwrap());
    }
    laylark_testkit::record_equal!("tab.bin", &bytes)
}
