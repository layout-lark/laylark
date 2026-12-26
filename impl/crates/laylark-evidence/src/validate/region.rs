//! Wire-level contour invariants from 6.3.4–5. Physical coverage belongs to W21.
use std::collections::BTreeMap;

use super::*;

type Point = [Num; 2];
type Ring = Vec<Point>;

pub(super) fn validate(value: &Value, limits: Limits) -> Result {
    let mut previous = None;
    for component in array(value)? {
        let fields = object(component)?;
        let outer = ring(&fields["outer"], false, limits)?;
        let mut bbox =
            [outer[0][0].clone(), outer[0][1].clone(), outer[0][0].clone(), outer[0][1].clone()];
        for p in &outer {
            for axis in 0..2 {
                if p[axis] < bbox[axis] {
                    bbox[axis] = p[axis].clone();
                }
                if p[axis] > bbox[axis + 2] {
                    bbox[axis + 2] = p[axis].clone();
                }
            }
        }
        let mut holes = Vec::new();
        for hole in array(&fields["holes"])? {
            let vertices = ring(hole, true, limits)?;
            ensure(holes.last().is_none_or(|prior| prior < &vertices), "hole order")?;
            holes.push(vertices);
        }
        let key = (bbox, outer, holes);
        ensure(previous.as_ref().is_none_or(|prior| prior < &key), "component order")?;
        previous = Some(key);
    }
    Ok(())
}

fn ring(value: &Value, hole: bool, limits: Limits) -> Result<Ring> {
    let vertices = array(value)?
        .iter()
        .map(|p| {
            let pair = array(p)?;
            Ok([pair[0].exact(limits.exact)?, pair[1].exact(limits.exact)?])
        })
        .collect::<Result<Ring>>()?;
    let n = vertices.len();
    ensure(n >= 3 && minimal_start(&vertices) == 0, "contour start")?;
    let mut counts = BTreeMap::new();
    for point in &vertices {
        *counts.entry(point).or_insert(0usize) += 1;
    }
    let mut area = Num::ZERO;
    for i in 0..n {
        let a = &vertices[(i + n - 1) % n];
        let b = &vertices[i];
        let c = &vertices[(i + 1) % n];
        ensure(b != c, "repeated contour point")?;
        if counts[b] == 1 {
            let ab = [&b[0] - &a[0], &b[1] - &a[1]];
            let bc = [&c[0] - &b[0], &c[1] - &b[1]];
            ensure(&ab[0] * &bc[1] != &ab[1] * &bc[0], "redundant contour point")?;
        }
        area = &area + &(&(&b[0] * &c[1]) - &(&b[1] * &c[0]));
        if area.bit_size() > limits.exact.max_bits.saturating_mul(4) {
            return Err(Limit);
        }
    }
    ensure(!area.is_zero() && area.is_negative() == hole, "contour winding")?;
    drop(counts);
    Ok(vertices)
}

// Compare competing rotations in linear time even at a repeated minimum.
fn minimal_start(points: &[Point]) -> usize {
    let (mut i, mut j, mut matched) = (0, 1, 0);
    let n = points.len();
    while i < n && j < n && matched < n {
        let left = &points[(i + matched) % n];
        let right = &points[(j + matched) % n];
        if left == right {
            matched += 1;
            continue;
        }
        if left > right {
            i += matched + 1;
            if i == j {
                i += 1;
            }
        } else {
            j += matched + 1;
            if i == j {
                j += 1;
            }
        }
        matched = 0;
    }
    i.min(j)
}
