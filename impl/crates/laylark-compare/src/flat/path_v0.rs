//! I-04 v0 adapter for spec 6.2.5. The caller supplies native GDS fields and a
//! root-space mapping. Replace this adapter when I-04 exposes exact PATH outlines.

use laylark_geom::{Box2, GeomContext, GeomResult, Point, Region};
use laylark_num::Num;

#[cfg(test)]
mod tests;

pub(super) struct Path<'a> {
    pub(super) xy: &'a [[i32; 2]],
    pub(super) width: i32,
    pub(super) kind: i32,
    pub(super) extensions: [i32; 2],
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Class {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
}

type Map<'a> = dyn FnMut(&mut GeomContext, &Point) -> GeomResult<Point> + 'a;

pub(super) fn outline(
    ctx: &mut GeomContext,
    path: Path<'_>,
    map: &mut Map<'_>,
) -> GeomResult<(Class, Option<Region>)> {
    use Class::*;
    if path.width < 0 {
        return Ok((P1, None));
    }
    if path.kind == 1 {
        return Ok((P2, None));
    }
    if path.width == 0 {
        return Ok((P3, Some(Region::default())));
    }
    let count = path.xy.len() as u64;
    ctx.work(count)?;
    ctx.with_scratch(count * 192, |ctx| {
        let vertices = merged(path.xy);
        if vertices.len() == 1 {
            return Ok((P3, Some(Region::default())));
        }
        let half = i64::from(path.width);
        let [begin, end] = match path.kind {
            0 => [0, 0],
            2 => [half, half],
            _ => path.extensions.map(|extension| i64::from(extension) * 2),
        };
        let h = halves(half);
        let eb = halves(begin);
        let ee = halves(end);
        if let [a, b] = vertices.as_slice() {
            let [dx, dy] = delta(*a, *b).map(i128::from);
            let squared = dx * dx + dy * dy;
            let extension = i128::from(begin + end);
            if extension < 0 && extension * extension >= 4 * squared {
                return Ok((P4, Some(Region::default())));
            }
            if dx != 0 && dy != 0 {
                let length = squared.isqrt();
                if length * length != squared {
                    return Ok((P6, None));
                }
                let region = diagonal(ctx, *a, *b, Num::from(length), [&h, &eb, &ee], map)?;
                return Ok((P5, Some(region)));
            }
        }
        if vertices.windows(2).any(|w| w[0][0] != w[1][0] && w[0][1] != w[1][1]) {
            return Ok((P7, None));
        }
        let region = orthogonal(ctx, &vertices, [&h, &eb, &ee], map)?;
        Ok((P5, Some(region)))
    })
}

fn halves(value: i64) -> Num {
    Num::ratio(value, 2).expect("nonzero constant denominator")
}

fn delta(a: [i32; 2], b: [i32; 2]) -> [i64; 2] {
    [i64::from(b[0]) - i64::from(a[0]), i64::from(b[1]) - i64::from(a[1])]
}

fn merged(xy: &[[i32; 2]]) -> Vec<[i32; 2]> {
    let mut out = Vec::new();
    for &point in xy {
        match out.as_mut_slice() {
            [.., a, b] if *b != point => {
                let [ax, ay] = delta(*a, *b).map(i128::from);
                let [bx, by] = delta(*b, point).map(i128::from);
                if ax * by == ay * bx && ax * bx + ay * by > 0 {
                    *b = point;
                } else {
                    out.push(point);
                }
            }
            [.., last] if *last == point => {}
            _ => out.push(point),
        }
    }
    out
}

fn orthogonal(
    ctx: &mut GeomContext,
    vertices: &[[i32; 2]],
    [h, eb, ee]: [&Num; 3],
    map: &mut Map<'_>,
) -> GeomResult<Region> {
    let mut boxes = Vec::new();
    for (i, vertices_pair) in vertices.windows(2).enumerate() {
        let [a, b] = [vertices_pair[0], vertices_pair[1]];
        let e0 = if i == 0 { eb } else { h };
        let e1 = if i + 2 == vertices.len() { ee } else { h };
        let [dx, dy] = delta(a, b);
        let length = Num::from(dx.abs() + dy.abs());
        if (&(&length + e0) + e1) <= Num::ZERO {
            continue;
        }
        let sx = &Num::from(a[0]) - &(e0 * &Num::from(dx.signum()));
        let sy = &Num::from(a[1]) - &(e0 * &Num::from(dy.signum()));
        let tx = &Num::from(b[0]) + &(e1 * &Num::from(dx.signum()));
        let ty = &Num::from(b[1]) + &(e1 * &Num::from(dy.signum()));
        let [start, end] = if dx == 0 {
            [Point::new(&sx - h, sy), Point::new(&sx + h, ty)]
        } else {
            [Point::new(sx, &sy - h), Point::new(tx, &sy + h)]
        };
        let start = map(ctx, &start)?;
        let end = map(ctx, &end)?;
        boxes.push(Box2::new(ctx, start, end)?);
    }
    Region::union_all(ctx, &boxes)
}

fn diagonal(
    ctx: &mut GeomContext,
    a: [i32; 2],
    b: [i32; 2],
    length: Num,
    [h, eb, ee]: [&Num; 3],
    map: &mut Map<'_>,
) -> GeomResult<Region> {
    let [dx, dy] = delta(a, b);
    let ux = Num::from(dx).div(&length).expect("positive diagonal length");
    let uy = Num::from(dy).div(&length).expect("positive diagonal length");
    let sx = &Num::from(a[0]) - &(eb * &ux);
    let sy = &Num::from(a[1]) - &(eb * &uy);
    let tx = &Num::from(b[0]) + &(ee * &ux);
    let ty = &Num::from(b[1]) + &(ee * &uy);
    let nx = h * &(-&uy);
    let ny = h * &ux;
    let mut ring = [
        Point::new(&sx - &nx, &sy - &ny),
        Point::new(&tx - &nx, &ty - &ny),
        Point::new(&tx + &nx, &ty + &ny),
        Point::new(&sx + &nx, &sy + &ny),
        Point::new(&sx - &nx, &sy - &ny),
    ];
    for point in &mut ring {
        *point = map(ctx, point)?;
    }
    Region::from_boundaries(ctx, &[&ring])
}
