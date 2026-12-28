//! Two evaluations of the same graph algorithm. Only subtraction swaps endpoints.
use super::*;
use laylark_geom::{ContentEnvelope, LayerItem};
use rules::Node;

#[derive(Clone, Debug)]
pub struct Block {
    pub conductor: usize,
    pub area: Region,
    pub bbox: Box2,
    pub component: usize,
}
#[derive(Clone, Debug)]
pub struct Join {
    pub rule: usize,
    pub via: Region,
    pub blocks: Vec<usize>,
}
#[derive(Clone, Debug)]
pub struct Component {
    pub blocks: Vec<usize>,
    pub bbox: Box2,
    pub labels: Vec<String>,
    /// Geometric counterpart with identical conductor blocks at the other bound.
    pub counterpart: Option<usize>,
    /// A participating conductor occurs in an unevaluable rule.
    pub incomplete: bool,
}
#[derive(Clone, Debug)]
pub struct Attachment {
    pub components: Vec<usize>,
    pub certain: bool,
}
#[derive(Clone, Default, Debug)]
pub struct Graph {
    pub(crate) items: Vec<LayerItem>,
    pub blocks: Vec<Block>,
    pub components: Vec<Component>,
    pub joins: Vec<Join>,
    pub attachments: Vec<Attachment>,
    pub skipped_conductors: Vec<usize>,
    pub skipped_rules: Vec<usize>,
    pub(crate) affected: Vec<bool>,
}
#[derive(Debug)]
pub struct Connectivity {
    pub(crate) positive: Vec<Vec<usize>>,
    pub known: Graph,
    pub optimistic: Graph,
    pub missing_rules: bool,
    pub uncertain_sources: Vec<u64>,
}
impl Connectivity {
    pub fn unresolved(&self) -> bool {
        self.missing_rules
            || [&self.known, &self.optimistic].iter().any(|g| {
                !g.skipped_conductors.is_empty()
                    || !g.skipped_rules.is_empty()
                    || g.components.iter().any(|k| k.counterpart.is_none())
                    || g.attachments.iter().any(|a| !a.certain)
            })
    }
}

#[derive(Clone)]
struct Interval {
    lo: Region,
    // None denotes the whole plane as a conservative upper bound.
    hi: Option<Region>,
    unavailable: bool,
}
impl Interval {
    fn exact(r: Region) -> Self {
        Self { lo: r.clone(), hi: Some(r), unavailable: false }
    }
    fn same_bounds(&self) -> bool {
        self.hi.as_ref().is_some_and(|h| self.lo.ptr_eq(h))
    }
    fn is_exact(&self) -> bool {
        !self.unavailable && self.same_bounds()
    }
    fn cut(&self, c: &mut GeomContext, b: &Self) -> Result<Self> {
        let unavailable = self.unavailable || b.unavailable;
        if self.same_bounds() && b.same_bounds() {
            let r = self.lo.difference(c, &b.lo)?;
            return Ok(Self { lo: r.clone(), hi: Some(r), unavailable });
        }
        Ok(Self {
            lo: match &b.hi {
                Some(h) => self.lo.difference(c, h)?,
                None => Region::default(),
            },
            hi: self.hi.as_ref().map(|h| h.difference(c, &b.lo)).transpose()?,
            unavailable,
        })
    }
    fn combine(&self, c: &mut GeomContext, b: &Self, and: bool) -> Result<Self> {
        let op = if and { Region::intersection } else { Region::union };
        let unavailable = self.unavailable || b.unavailable;
        if self.same_bounds() && b.same_bounds() {
            let r = op(&self.lo, c, &b.lo)?;
            return Ok(Self { lo: r.clone(), hi: Some(r), unavailable });
        }
        Ok(Self {
            lo: op(&self.lo, c, &b.lo)?,
            hi: match (&self.hi, &b.hi) {
                (Some(a), Some(b)) => Some(op(a, c, b)?),
                (a, b) if and => a.clone().or_else(|| b.clone()),
                _ => None,
            },
            unavailable,
        })
    }
    fn endpoint(&self, upper: bool) -> Option<&Region> {
        if self.unavailable {
            None
        } else if upper {
            self.hi.as_ref()
        } else {
            Some(&self.lo)
        }
    }
}
// A declared but unused derived layer must not trigger a geometry failure
// or make an unrelated opaque layer part of the electrical uncertainty.
// Only 0 (unused), 1 (linear) and >=2 (shared) matter.
fn dependencies(c: &mut GeomContext, r: &Rules) -> Result<Vec<u8>> {
    c.work(r.nodes.len() as u64)?;
    let mut active = vec_for(r.nodes.len())?;
    active.resize(r.nodes.len(), 0u8);
    for &id in r.conductors.iter().chain(r.cuts.iter().flatten()) {
        active[id] = active[id].saturating_add(1)
    }
    for v in &r.vias {
        active[v.via] = active[v.via].saturating_add(1);
        for id in [v.stop, v.within].into_iter().flatten() {
            active[id] = active[id].saturating_add(1)
        }
    }
    for (i, n) in r.nodes.iter().enumerate().rev() {
        if active[i] == 0 {
            continue;
        }
        match *n {
            Node::And(a, b) | Node::Or(a, b) | Node::Not(a, b) => {
                active[a] = active[a].saturating_add(1);
                active[b] = active[b].saturating_add(1)
            }
            Node::Named(_, a) | Node::Size { input: a, .. } => {
                active[a] = active[a].saturating_add(1)
            }
            Node::Raw(_) | Node::Chip => {}
        }
    }
    Ok(active)
}
struct Evaluation {
    sources: Vec<u64>,
    values: Vec<Interval>,
    positive: Vec<Vec<usize>>,
}
fn evaluate(c: &mut GeomContext, r: &Rules, s: &Scene) -> Result<Evaluation> {
    let active = dependencies(c, r)?;
    let mut sources = Vec::new();
    let mut values: Vec<Interval> = vec_for(r.nodes.len())?;
    let mut positive: Vec<Vec<usize>> = vec_for(r.nodes.len())?;
    for (i, n) in r.nodes.iter().enumerate() {
        c.work(1)?;
        if active[i] == 0 {
            values.push(Interval::exact(Region::default()));
            positive.push(Vec::new());
            continue;
        }
        let mut src = Vec::new();
        let mut inherit = |a: usize| -> Result<()> {
            c.work(positive[a].len() as u64)?;
            for &id in &positive[a] {
                push(&mut src, id)?
            }
            Ok(())
        };
        let mut v = match n {
            Node::Raw(layer) => {
                push(&mut src, i)?;
                let mut lo = Vec::new();
                let mut hi = Vec::new();
                for a in &s.areas {
                    c.work(1)?;
                    if a.layer == *layer {
                        if let Some(source) = a.source {
                            push(&mut sources, source)?
                        }
                        push(
                            if a.source.is_none() { &mut lo } else { &mut hi },
                            a.geometry.clone(),
                        )?
                    }
                }
                let lo = Region::union_regions(c, &lo)?;
                c.work(s.unknown.len() as u64)?;
                let mut infinite = false;
                for u in &s.unknown {
                    if u.layer == *layer {
                        infinite = true;
                        push(&mut sources, u.source)?
                    }
                }
                let hi = if infinite {
                    None
                } else if hi.is_empty() {
                    Some(lo.clone())
                } else {
                    push(&mut hi, lo.clone())?;
                    Some(Region::union_regions(c, &hi)?)
                };
                Interval { lo, hi, unavailable: false }
            }
            Node::Named(_, a) => {
                inherit(*a)?;
                values[*a].clone()
            }
            Node::Chip => match &s.bounds {
                Bounds::Known(b) => Interval::exact(Region::from_box(c, b.clone())?),
                Bounds::Empty => Interval::exact(Region::default()),
                Bounds::Unknown => Interval { unavailable: true, lo: Region::default(), hi: None },
            },
            Node::Size { grow, input, x, y } => {
                inherit(*input)?;
                let a = &values[*input];
                let op = if *grow { Region::grow } else { Region::shrink };
                if a.same_bounds() {
                    let r = op(&a.lo, c, x, Some(y))?;
                    Interval { lo: r.clone(), hi: Some(r), unavailable: a.unavailable }
                } else {
                    Interval {
                        lo: op(&a.lo, c, x, Some(y))?,
                        hi: a.hi.as_ref().map(|r| op(r, c, x, Some(y))).transpose()?,
                        unavailable: a.unavailable,
                    }
                }
            }
            Node::And(a, b) | Node::Or(a, b) => {
                inherit(*a)?;
                inherit(*b)?;
                values[*a].combine(c, &values[*b], matches!(n, Node::And(..)))?
            }
            Node::Not(a, b) => {
                inherit(*a)?;
                values[*a].cut(c, &values[*b])?
            }
        };
        // I-04 union is lazy. At a DAG fork store a single canonical leaf
        // instead of carrying every path to its descendants into each user.
        // Difference with the empty region materializes contours without overlay.
        if active[i] > 1 {
            if v.same_bounds() {
                v.lo = v.lo.difference(c, &Region::default())?;
                v.hi = Some(v.lo.clone());
            } else {
                v.lo = v.lo.difference(c, &Region::default())?;
                v.hi = v.hi.map(|a| a.difference(c, &Region::default())).transpose()?;
            }
        }
        src.sort_unstable();
        src.dedup();
        positive.push(src);
        values.push(v)
    }
    sources.sort_unstable();
    sources.dedup();
    Ok(Evaluation { values, positive, sources })
}
fn root(c: &mut GeomContext, parents: &mut [usize], mut n: usize) -> Result<usize> {
    while parents[n] != n {
        c.work(1)?;
        parents[n] = parents[parents[n]];
        n = parents[n]
    }
    Ok(n)
}
pub(crate) fn hull(c: &mut GeomContext, a: &Box2, b: &Box2) -> Result<Box2> {
    Ok(Box2::new(
        c,
        Point::new(a.x0().min(b.x0()).clone(), a.y0().min(b.y0()).clone()),
        Point::new(a.x1().max(b.x1()).clone(), a.y1().max(b.y1()).clone()),
    )?)
}
fn partition(
    c: &mut GeomContext,
    blocks: &mut [Block],
    components: &mut Vec<Component>,
    parents: &mut [usize],
) -> Result<()> {
    let mut ids = vec_for(parents.len())?;
    ids.resize(parents.len(), None);
    for (i, b) in blocks.iter().enumerate() {
        let p = root(c, parents, i)?;
        let k = ids[p].get_or_insert(components.len());
        if *k == components.len() {
            push(
                components,
                Component {
                    blocks: Vec::new(),
                    bbox: b.bbox.clone(),
                    labels: Vec::new(),
                    counterpart: None,
                    incomplete: false,
                },
            )?;
        }
        let comp = &mut components[*k];
        comp.bbox = hull(c, &comp.bbox, &b.bbox)?;
        push(&mut comp.blocks, i)?;
    }
    components.sort_unstable_by(|a, b| {
        let key = |k: &Component| {
            let b = &k.bbox;
            (b.x0().clone(), b.y0().clone(), b.x1().clone(), b.y1().clone(), k.blocks[0])
        };
        key(a).cmp(&key(b))
    });
    for (i, k) in components.iter().enumerate() {
        for &b in &k.blocks {
            blocks[b].component = i
        }
    }
    Ok(())
}
pub(crate) fn meets(c: &mut GeomContext, r: &Region, site: &Site, upper: bool) -> Result<bool> {
    Ok(match site {
        Site::Point(p) => r.contains_point(c, p)?,
        Site::Area(a) => r.intersects(c, a)?,
        _ if !upper => false,
        Site::PossibleArea(a) => r.intersects(c, a)?,
        Site::PossiblePoint(b) if b.lower_left() == b.upper_right() => {
            r.contains_point(c, b.lower_left())?
        }
        Site::PossiblePoint(b) if b.is_degenerate() => {
            r.segment_coverage(c, (b.lower_left(), b.upper_right()))?.intersects
        }
        Site::PossiblePoint(b) => {
            let a = Region::from_box(c, b.clone())?;
            r.intersects(c, &a)? || r.touches(c, &a)?
        }
        Site::Unbounded => true,
    })
}
fn construct(
    c: &mut GeomContext,
    r: &Rules,
    s: &Scene,
    e: &Evaluation,
    upper: bool,
) -> Result<Graph> {
    let mut g = Graph { affected: vec_for(r.conductors.len())?, ..Graph::default() };
    g.affected.resize(r.conductors.len(), false);
    let mut parents = Vec::new();
    for (i, &id) in r.conductors.iter().enumerate() {
        let mut v = e.values[id].clone();
        if let Some(mask) = r.cuts[i] {
            v = v.cut(c, &e.values[mask])?
        }
        let Some(a) = v.endpoint(upper) else {
            push(&mut g.skipped_conductors, i)?;
            continue;
        };
        for area in a.components(c)? {
            let bbox = area.bbox(c)?.ok_or(Invalid("empty component"))?;
            push(&mut parents, g.blocks.len())?;
            push(
                &mut g.items,
                LayerItem {
                    ordinal: g.blocks.len() as u64,
                    content_envelope: ContentEnvelope::Known(bbox.clone()),
                },
            )?;
            push(&mut g.blocks, Block { conductor: i, area, bbox, component: 0 })?;
        }
    }
    let mut indexer = laylark_geom::LayerIndex::new(&g.items);
    for (i, rule) in r.vias.iter().enumerate() {
        c.work(rule.joins.len() as u64 + 1)?;
        if std::iter::once(&rule.to)
            .chain(&rule.joins)
            .any(|t| g.skipped_conductors.binary_search(t).is_ok())
        {
            push(&mut g.skipped_rules, i)?;
            continue;
        }
        let mut v = e.values[rule.via].clone();
        if let Some(mask) = rule.within {
            v = v.combine(c, &e.values[mask], true)?
        }
        if let Some(mask) = rule.stop {
            v = v.cut(c, &e.values[mask])?
        }
        let Some(a) = v.endpoint(upper) else {
            push(&mut g.skipped_rules, i)?;
            continue;
        };
        for via in a.components(c)? {
            let Some(window) = via.bbox(c)? else { continue };
            let mut blocks = Vec::new();
            let mut has_target = false;
            for n in indexer.query(c, Some(&window))? {
                c.work(rule.joins.len() as u64 + 1)?;
                let j = index(n)?;
                let b = &g.blocks[j];
                if (b.conductor == rule.to || rule.joins.contains(&b.conductor))
                    && b.area.intersects(c, &via)?
                {
                    has_target |= b.conductor == rule.to;
                    push(&mut blocks, j)?;
                }
            }
            if !has_target {
                continue;
            }
            blocks.sort_unstable();
            blocks.dedup();
            if let Some((&first, other)) = blocks.split_first() {
                for &j in other {
                    let a = root(c, &mut parents, first)?;
                    let b = root(c, &mut parents, j)?;
                    parents[a.max(b)] = a.min(b);
                }
                if !other.is_empty() {
                    push(&mut g.joins, Join { rule: i, via, blocks })?
                }
            }
        }
    }
    partition(c, &mut g.blocks, &mut g.components, &mut parents)?;
    for &t in &g.skipped_conductors {
        g.affected[t] = true
    }
    for &id in &g.skipped_rules {
        let rule = &r.vias[id];
        c.work(rule.joins.len() as u64 + 1)?;
        for &t in std::iter::once(&rule.to).chain(&rule.joins) {
            g.affected[t] = true
        }
    }
    for b in &g.blocks {
        g.components[b.component].incomplete |= g.affected[b.conductor];
    }
    let mut affected = Vec::new();
    for (i, &flag) in g.affected.iter().enumerate() {
        if flag {
            push(&mut affected, i)?
        }
    }
    for d in &s.declarations {
        c.work(r.pins.len() as u64 + 1)?;
        let targets = r.pins.iter().find(|(l, _)| d.kind == DeclarationKind::Pin && *l == d.layer);
        let accepts = |c: &mut GeomContext, t: usize| -> Result<bool> {
            let src = &e.positive[r.conductors[t]];
            if let Some((_, ids)) = targets {
                c.work(ids.len() as u64)?;
                Ok(ids.contains(&t))
            } else {
                c.work(src.len() as u64 + 1)?;
                Ok(src.iter().any(|&id| matches!(&r.nodes[id],Node::Raw(l) if *l==d.layer)))
            }
        };
        let mut certain = !r.conductors.is_empty();
        for &t in &affected {
            if accepts(c, t)? {
                certain = false;
                break;
            }
        }
        let mut components = Vec::new();
        let window = match &d.site {
            Site::Area(a) | Site::PossibleArea(a) => a.bbox(c)?,
            Site::Point(p) => Some(Box2::new(c, p.clone(), p.clone())?),
            Site::PossiblePoint(b) => Some(b.clone()),
            Site::Unbounded => None,
        };
        for n in indexer.query(c, window.as_ref())? {
            let b = &g.blocks[index(n)?];
            if accepts(c, b.conductor)? && meets(c, &b.area, &d.site, upper)? {
                certain &= !g.components[b.component].incomplete;
                push(&mut components, b.component)?
            }
        }
        components.sort_unstable();
        components.dedup();
        for &k in &components {
            c.work(d.name.len() as u64)?;
            push(&mut g.components[k].labels, text(&d.name)?)?
        }
        push(&mut g.attachments, Attachment { components, certain })?;
    }
    for k in &mut g.components {
        k.labels.sort_unstable();
        k.labels.dedup()
    }
    Ok(g)
}
fn pair(c: &mut GeomContext, s: &Scene, lo: &mut Graph, hi: &mut Graph) -> Result<()> {
    // Canonical order is local to each conductor, independent of other islands.
    for (i, k) in lo.components.iter_mut().enumerate() {
        let key = |b: &Box2| (b.x0().clone(), b.y0().clone(), b.x1().clone(), b.y1().clone());
        let start = hi.components.partition_point(|h| key(&h.bbox) < key(&k.bbox));
        for (j, h) in hi.components.iter_mut().enumerate().skip(start) {
            if k.bbox != h.bbox {
                break;
            }
            c.work(1)?;
            if k.blocks.len() != h.blocks.len() {
                continue;
            }
            let mut same = true;
            for (&a, &b) in k.blocks.iter().zip(&h.blocks) {
                let (a, b) = (&lo.blocks[a], &hi.blocks[b]);
                if a.conductor != b.conductor
                    || a.bbox != b.bbox
                    || !a.area.xor(c, &b.area)?.is_empty(c)?
                {
                    same = false;
                    break;
                }
            }
            if same {
                k.counterpart = Some(j);
                h.counterpart = Some(i);
                break;
            }
        }
    }
    for ((a, b), d) in lo.attachments.iter_mut().zip(&mut hi.attachments).zip(&s.declarations) {
        let exact = matches!(d.site, Site::Area(_) | Site::Point(_))
            && a.certain
            && b.certain
            && a.components.len() == b.components.len()
            && a.components.iter().all(|&i| {
                lo.components[i].counterpart.is_some_and(|j| b.components.binary_search(&j).is_ok())
            });
        a.certain = exact;
        b.certain = exact;
    }
    Ok(())
}
pub fn extract_scene(c: &mut GeomContext, r: &Rules, s: &Scene) -> Result<Connectivity> {
    let e = evaluate(c, r, s)?;
    let all_exact = r.conductors.iter().all(|&id| e.values[id].is_exact())
        && r.cuts.iter().flatten().all(|&id| e.values[id].is_exact())
        && r.vias.iter().all(|v| {
            e.values[v.via].is_exact()
                && v.within.is_none_or(|id| e.values[id].is_exact())
                && v.stop.is_none_or(|id| e.values[id].is_exact())
        })
        && s.declarations.iter().all(|d| matches!(d.site, Site::Area(_) | Site::Point(_)));
    let (known, optimistic) = if all_exact {
        let mut known = construct(c, r, s, &e, false)?;
        if !r.conductors.is_empty() {
            for (i, k) in known.components.iter_mut().enumerate() {
                k.counterpart = Some(i);
            }
        }
        let optimistic = known.clone();
        (known, optimistic)
    } else {
        let mut known = construct(c, r, s, &e, false)?;
        let mut optimistic = construct(c, r, s, &e, true)?;
        if !r.conductors.is_empty() {
            pair(c, s, &mut known, &mut optimistic)?
        }
        (known, optimistic)
    };
    let uncertain_sources = e.sources;
    Ok(Connectivity {
        positive: e.positive,
        known,
        optimistic,
        missing_rules: r.conductors.is_empty(),
        uncertain_sources,
    })
}
