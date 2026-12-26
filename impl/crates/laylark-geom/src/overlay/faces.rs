//! Propagate exact windings from the unbounded slab. Join filled open strips and the two
//! sides of an internal atom; sharing only a vertex never joins two filled faces.

use super::{Atom, Rule, Weight, active::Active, rings};
use crate::{CanonicalRegion, GeomContext, GeomError, GeomResult};
use laylark_diag::codes;

pub(super) struct Faces {
    parent: Vec<usize>,
    size: Vec<usize>,
}
impl Faces {
    fn new(n: usize) -> Self {
        Self { parent: (0..n).collect(), size: vec![1; n] }
    }
    pub(super) fn root(&mut self, mut a: usize) -> usize {
        while self.parent[a] != a {
            self.parent[a] = self.parent[self.parent[a]];
            a = self.parent[a];
        }
        a
    }
    pub(super) fn join(&mut self, a: usize, b: usize) {
        let (mut a, mut b) = (self.root(a), self.root(b));
        if a != b {
            if self.size[a] < self.size[b] {
                std::mem::swap(&mut a, &mut b);
            }
            self.parent[b] = a;
            self.size[a] += self.size[b];
        }
    }
}

pub(super) struct Boundary {
    pub atom: usize,
    pub forward: bool,
    pub face: usize,
}

pub(super) fn classify(
    ctx: &mut GeomContext,
    atoms: Vec<Atom>,
    rule: Rule,
) -> GeomResult<(CanonicalRegion, bool)> {
    let n = atoms.len();
    ctx.sort_work(n, 8)?;
    let mut events = Vec::with_capacity(2 * n);
    for (i, e) in atoms.iter().enumerate() {
        events.push((&e.a, true, i));
        events.push((&e.b, false, i));
    }
    events.sort_unstable_by(|a, b| {
        a.0.cmp(b.0)
            .then(a.1.cmp(&b.1))
            .then_with(|| atoms[a.2].angle.cmp(&atoms[b.2].angle))
            .then(a.2.cmp(&b.2))
    });
    let mut active = Active::default();
    let mut above = vec![[0, 0]; n];
    let mut faces = Faces::new(2 * n);
    let mut boundary = Vec::new();
    let mut signs = (0, 0);
    let mut contact = false;
    for event in events.chunk_by(|a, b| a.0 == b.0) {
        if matches!(rule, Rule::Intersection) && !contact {
            contact = event.iter().any(|e| atoms[e.2].delta[0] != 0)
                && event.iter().any(|e| atoms[e.2].delta[1] != 0);
        }
        let p = event[0].0;
        // Cutting made all ending atoms contiguous through p. Their replacement is in
        // increasing outgoing slope, the status order immediately to the right of p.
        let rank = active.locate(ctx, p, &atoms)?;
        let ends = event.partition_point(|e| !e.1);
        for _ in 0..ends {
            active.remove(rank);
        }
        let mut below = rank.checked_sub(1).and_then(|r| active.at(r));
        let upper = active.at(rank);
        // Side 2*i is below atom i, side 2*i+1 above it in the sheared coordinates.
        // Record each newly adjacent occupied strip once, including a gap left by removal.
        let mut w: Weight = below.map_or([0, 0], |id| above[id]);
        for (k, &(_, _, id)) in event[ends..].iter().enumerate() {
            let inside_below = rule.inside(w);
            if inside_below && let Some(low) = below {
                faces.join(2 * low + 1, 2 * id);
            }
            let d = atoms[id].delta;
            w = [w[0] + d[0], w[1] + d[1]];
            above[id] = w;
            if matches!(rule, Rule::Validate) {
                signs = (signs.0.min(w[0]), signs.1.max(w[0]));
                if signs.0 < -1 || signs.1 > 1 || (signs.0 < 0 && signs.1 > 0) {
                    return Err(GeomError::invalid(
                        codes::E6_1,
                        "invalid polygon winding: mixed signs or magnitude greater than one",
                    ));
                }
            }
            let inside_above = rule.inside(w);
            if inside_below && inside_above {
                faces.join(2 * id, 2 * id + 1);
            }
            if inside_below != inside_above {
                boundary.push(Boundary {
                    atom: id,
                    forward: inside_above,
                    face: 2 * id + usize::from(inside_above),
                });
            }
            active.insert(rank + k, id);
            below = Some(id);
        }
        if rule.inside(w)
            && let (Some(lo), Some(hi)) = (below, upper)
        {
            faces.join(2 * lo + 1, 2 * hi);
        }
    }
    Ok((rings::assemble(ctx, &atoms, &boundary, &mut faces)?, contact))
}
