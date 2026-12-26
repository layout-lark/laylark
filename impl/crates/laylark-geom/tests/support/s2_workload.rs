//! The fixed S2 integer and rational workloads, using the production kernel (6.3, 6.4.5).
use laylark_geom::{Box2, GeomContext, Point, Region, signed_double_area};
use laylark_num::Num;
use std::fmt::Write;

pub(crate) struct Output {
    pub(crate) bytes: Vec<u8>,
    pub(crate) summary: String,
    pub(crate) usage: laylark_geom::GeomUsage,
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn index(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
}

const PITCH: i64 = 1_000_000;
fn table(rng: &mut SplitMix64, g: usize, fractional: bool) -> Vec<Num> {
    (0..=g + 8)
        .map(|i| {
            let t = PITCH * i64::try_from(i).unwrap();
            if fractional {
                let f = [0, 3, 7, 14, 18, 20][rng.index(6)];
                Num::ratio(21 * t + f, 21).unwrap()
            } else {
                t.into()
            }
        })
        .collect()
}

pub(crate) fn run(n: usize, fractional: bool) -> Result<Output, Box<dyn std::error::Error>> {
    // Integer form of floor(sqrt(n) * 3.16).
    let g = usize::try_from((u64::try_from(n)? * 316 * 316).isqrt() / 100)?;
    let mut rng = SplitMix64(0x5eed_0000 + u64::from(fractional) * 7919 + u64::try_from(n)?);
    let xs = table(&mut rng, g, fractional);
    let ys = table(&mut rng, g, fractional);
    let ctx = &mut GeomContext::default();
    let mut boxes = Vec::with_capacity(n);
    for _ in 0..n {
        let (i, j) = (rng.index(g), rng.index(g));
        let (a, b) = (1 + rng.index(4), 1 + rng.index(4));
        boxes.push(Box2::new(
            ctx,
            Point::new(xs[i].clone(), ys[j].clone()),
            Point::new(xs[i + a].clone(), ys[j + b].clone()),
        )?);
    }
    let region = Region::union_all(ctx, &boxes)?;
    drop(boxes);
    let d = if fractional { Num::ratio(PITCH, 3)? } else { Num::from(300000) };
    let scale = Num::from(21);
    let mut bytes = Vec::new();
    let mut summary = String::new();
    for pass in ["union", "expand"] {
        let result = if pass == "union" { region.clone() } else { region.grow(ctx, &d, None)? };
        let contours = result.contours(ctx)?;
        let mut moment = Num::ZERO;
        let mut area2 = Num::ZERO;
        let mut vertices = 0;
        let mut put = |v: i64| bytes.extend_from_slice(&v.to_le_bytes());
        put(i64::try_from(contours.components().len())?);
        for block in contours.components() {
            put(i64::try_from(block.holes().len())?);
            for ring in std::iter::once(block.outer).chain(block.holes()) {
                put(i64::try_from(ring.len())?);
                vertices += ring.len();
                area2 = &area2 + &signed_double_area(ctx, ring)?;
                for p in ring {
                    put((&p.x * &scale).to_i64().expect("S2 x on 1/21 lattice"));
                    put((&p.y * &scale).to_i64().expect("S2 y on 1/21 lattice"));
                    moment = &moment + &(&p.x * &p.y);
                }
            }
        }
        writeln!(
            summary,
            "{pass} {} {vertices} {} {moment}",
            contours.components().len(),
            area2.div(&Num::from(2))?
        )?;
    }
    Ok(Output { bytes, summary, usage: ctx.usage() })
}
