use laylark_geom::{Box2, GeomContext, Point, Region};

#[test]
fn reference_outlines() -> Result<(), Box<dyn std::error::Error>> {
    // Spec 6.3.3–6.3.6. All 3x3 cell masks plus 128 overlapping-rectangle sets (seed 91).
    // The Python driver in tools/difftest/drivers/geom checks each complete output line.
    let mut state = 91u32;
    let mut coordinate = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        i32::try_from((state >> 16) % 17).unwrap() - 8
    };
    let mut bytes = String::new();
    for case in 0..640 {
        let mut rectangles = Vec::new();
        if case < 512 {
            for x in 0..3 {
                for y in 0..3 {
                    if case & (1 << (3 * x + y)) != 0 {
                        rectangles.push([x, y, x + 1, y + 1]);
                    }
                }
            }
        } else {
            for _ in 0..12 {
                rectangles.push(std::array::from_fn(|_| coordinate()));
            }
        }
        let ctx = &mut GeomContext::default();
        let mut inputs = Vec::new();
        for [x, y, u, v] in rectangles {
            inputs.push(Box2::new(ctx, Point::new(x, y), Point::new(u, v))?);
        }
        let shape = Region::union_all(ctx, &inputs)?.contours(ctx)?;
        for (i, block) in shape.components().enumerate() {
            if i > 0 {
                bytes.push_str(" | ");
            }
            for (j, ring) in std::iter::once(block.outer).chain(block.holes()).enumerate() {
                if j > 0 {
                    bytes.push_str(" / ");
                }
                for (k, p) in ring.iter().enumerate() {
                    if k > 0 {
                        bytes.push(' ');
                    }
                    bytes.push_str(&format!("{},{}", p.x, p.y));
                }
            }
        }
        bytes.push('\n');
    }
    laylark_testkit::record_equal!("rectangles/oracle", bytes.as_bytes())?;
    let hash = bytes
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    assert_eq!(hash, 0xc0e4f2ef1a18969f);
    Ok(())
}
