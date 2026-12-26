use std::collections::BTreeMap;

use super::faces::{Boundary, Faces};
use super::{Angle, Atom};
use crate::canonical::{Group, least_rotation, pack};
use crate::{
    CanonicalRegion, GeomContext, GeomResult, Point, exact::cross_wide as cross,
    exact::signed_double_area_wide as signed_double_area,
};

/// Keep each visit to a self-contact even if that particular visit goes straight through.
fn simplify(ctx: &mut GeomContext, ring: &[Point]) -> GeomResult<Vec<Point>> {
    let mut seen = BTreeMap::new();
    for p in ring {
        seen.entry(p).and_modify(|repeated| *repeated = true).or_insert(false);
    }
    let n = ring.len();
    let mut result = Vec::with_capacity(n);
    for (i, b) in ring.iter().enumerate() {
        let a = &ring[(i + n - 1) % n];
        let c = &ring[(i + 1) % n];
        if !seen[b] && ((a < b && b < c) || (a > b && b > c)) && cross(ctx, a, b, c)?.is_zero() {
            continue;
        }
        result.push(b.clone());
    }
    least_rotation(&mut result);
    Ok(result)
}

pub(super) fn assemble(
    ctx: &mut GeomContext,
    atoms: &[Atom],
    boundary: &[Boundary],
    faces: &mut Faces,
) -> GeomResult<CanonicalRegion> {
    ctx.sort_work(boundary.len(), 5)?;
    let mut outgoing: BTreeMap<&Point, Vec<(Angle, usize)>> = BTreeMap::new();
    let mut directed = Vec::with_capacity(boundary.len());
    for (i, e) in boundary.iter().enumerate() {
        let a = &atoms[e.atom];
        let (p, q, angle, back) = if e.forward {
            (&a.a, &a.b, a.angle.clone(), a.angle.reverse())
        } else {
            (&a.b, &a.a, a.angle.reverse(), a.angle.clone())
        };
        outgoing.entry(p).or_default().push((angle, i));
        directed.push((p, q, back));
    }
    for rays in outgoing.values_mut() {
        rays.sort_unstable();
    }
    let mut next = Vec::with_capacity(boundary.len());
    for (i, (_, q, back)) in directed.iter().enumerate() {
        let rays = &outgoing[q];
        let end = rays.partition_point(|(angle, _)| angle < back);
        let j = rays[if end == 0 { rays.len() - 1 } else { end - 1 }].1;
        next.push(j);
        faces.join(boundary[i].face, boundary[j].face);
    }
    let mut used = vec![false; boundary.len()];
    let mut groups: BTreeMap<usize, Group> = BTreeMap::new();
    for i in 0..boundary.len() {
        if used[i] {
            continue;
        }
        let mut walk = Vec::new();
        let mut j = i;
        loop {
            debug_assert!(!used[j]);
            used[j] = true;
            walk.push(directed[j].0.clone());
            j = next[j];
            if j == i {
                break;
            }
        }
        let ring = simplify(ctx, &walk)?;
        let area = signed_double_area(ctx, &ring)?;
        let g = groups.entry(faces.root(boundary[i].face)).or_default();
        if area.is_positive() {
            debug_assert!(g.outer.is_empty());
            g.outer = ring;
        } else {
            debug_assert!(area.is_negative());
            g.holes.push(ring);
        }
    }
    pack(ctx, groups.into_values())
}
