//! Iterative evaluation of the E.3 selection algebra.
use super::*;
use upper::Upper;

use sources::{Origin, Sources};

#[derive(Default)]
pub(super) struct Geo {
    pub sources: Sources,
    pub lo: Region,
    pub hi: Upper,
    pub hidden: bool,
    pub issue: bool,
    pub(super) hidden_area: Region,
}
impl Geo {
    pub(super) fn exact(area: Region) -> Self {
        Self { lo: area.clone(), hi: Upper::Finite(area), ..Self::default() }
    }
    pub(super) fn delta(&self, c: &mut GeomContext) -> Result<Region> {
        Ok(self.hi.finite()?.difference(c, &self.lo)?)
    }
    fn simplify(mut self, c: &mut GeomContext) -> Result<Self> {
        if self.issue && !self.hi.infinite() && self.delta(c)?.is_empty(c)? {
            self.issue = false;
        }
        Ok(self)
    }
    pub(super) fn count(&self, c: &mut GeomContext) -> Result<Selected> {
        Ok(if self.hi.infinite() || self.issue || self.hidden || !self.delta(c)?.is_empty(c)? {
            Selected::Unknown
        } else {
            count(self.lo.components(c)?.len())
        })
    }
    fn combine(self, c: &mut GeomContext, op: &str, b: Self) -> Result<Self> {
        let held = self.sources.combined(&b.sources)?;
        let (lo, hi, hidden_area) = sources::scoped(c, held, |c| {
            let (lo, hi) = match op {
                "&" => (self.lo.intersection(c, &b.lo)?, self.hi.intersection(c, b.hi)?),
                "|" => (self.lo.union(c, &b.lo)?, self.hi.union(c, b.hi)?),
                "-" => (
                    match b.hi {
                        Upper::Finite(r) => self.lo.difference(c, &r)?,
                        Upper::AllExcept(r) => self.lo.intersection(c, &r)?,
                    },
                    self.hi.difference(c, Upper::Finite(b.lo))?,
                ),
                _ => return Err(Invalid("selection operator")),
            };
            Ok((lo, hi, self.hidden_area.union(c, &b.hidden_area)?))
        })?;
        let result = Self {
            lo,
            hi,
            hidden_area,
            sources: self.sources.merge(c, b.sources)?,
            hidden: self.hidden || b.hidden,
            issue: self.issue || b.issue,
        };
        sources::scoped(c, result.sources.resident()?, |c| result.simplify(c))
    }
    pub(super) fn clip(mut self, c: &mut GeomContext, w: &Region) -> Result<Self> {
        if self.hidden && !self.hi.infinite() && !self.issue && !self.hidden_area.is_empty(c)? {
            self.hidden = self.hidden_area.intersects(c, w)?;
        }
        self.lo = self.lo.intersection(c, w)?;
        self.hi = self.hi.intersection(c, Upper::Finite(w.clone()))?;
        if self.hi.finite()?.is_empty(c)? {
            self.hidden = false
        }
        self.simplify(c)
    }
}

pub(super) fn sort_unique<T: Ord>(c: &mut GeomContext, items: &mut Vec<T>) -> Result<()> {
    let n = items.len() as u64;
    let passes = u64::from(u64::BITS - n.leading_zeros()) + 1;
    c.work(n.checked_mul(passes).ok_or(Error::limit("limit:selection-sort"))?)?;
    items.sort_unstable();
    items.dedup();
    Ok(())
}

#[derive(Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Key {
    Pin(usize),
    Device(usize, usize),
    Net(String),
}
#[derive(Default)]
pub(super) struct Objects {
    pub sources: Sources,
    // Keep membership and its hidden dependency on the same candidate.
    pub items: Vec<(Key, bool, bool)>,
    pub hidden: bool,
}
impl Objects {
    fn add(&mut self, key: Key, must: bool, hidden: bool) -> Result<()> {
        self.hidden |= hidden;
        push(&mut self.items, (key, must, hidden))
    }
    pub(super) fn count(&self) -> Selected {
        let hi = self.items.len() as u64;
        let lo = self.items.iter().filter(|x| x.1).count() as u64;
        if lo == hi { Selected::Exact(lo) } else { Selected::Interval(lo, hi) }
    }
    fn combine(self, c: &mut GeomContext, op: &str, b: Self) -> Result<Self> {
        let mut out = Self::default();
        let mut x = self.items.into_iter().peekable();
        let mut y = b.items.into_iter().peekable();
        while x.peek().is_some() || y.peek().is_some() {
            c.work(1)?;
            let (k, l, r, hidden) = match (x.peek(), y.peek()) {
                (Some(a), Some(b)) if a.0 == b.0 => {
                    let (k, l, hidden) = x.next().ok_or(Invalid("selection"))?;
                    let (_, r, other) = y.next().ok_or(Invalid("selection"))?;
                    (k, Some(l), Some(r), hidden || other)
                }
                (Some(a), b) if b.is_none_or(|b| a.0 < b.0) => {
                    let (k, l, hidden) = x.next().ok_or(Invalid("selection"))?;
                    (k, Some(l), None, hidden)
                }
                _ => {
                    let (k, r, hidden) = y.next().ok_or(Invalid("selection"))?;
                    (k, None, Some(r), hidden)
                }
            };
            let must = match op {
                "&" if l.is_some() && r.is_some() => l == Some(true) && r == Some(true),
                "|" => l == Some(true) || r == Some(true),
                "-" if l.is_some() && r != Some(true) => l == Some(true) && r.is_none(),
                _ => continue,
            };
            out.add(k, must, hidden)?
        }
        out.sources = self.sources.merge(c, b.sources)?;
        Ok(out)
    }
}
pub(super) enum Selection {
    Geometry(Geo),
    Objects(Objects),
}
impl Selection {
    pub(super) fn count(self, c: &mut GeomContext) -> Result<Outcome> {
        let selected = match self {
            Self::Geometry(g) => g.count(c)?,
            Self::Objects(o) if o.hidden => Selected::Unknown,
            Self::Objects(o) => o.count(),
        };
        let mut out = Outcome::new(selected);
        if !matches!(selected, Selected::Exact(_)) {
            out.unchecked = Some("uncertain selection")
        }
        Ok(out)
    }
    fn geo(self) -> Result<Geo> {
        if let Self::Geometry(g) = self { Ok(g) } else { Err(Invalid("geometry selection")) }
    }
    pub(super) fn objects(self) -> Result<Objects> {
        if let Self::Objects(o) = self { Ok(o) } else { Err(Invalid("object selection")) }
    }
}
fn opt_layer(v: &Value) -> Result<Option<Layer>> {
    present(Some(v)).map(layer).transpose()
}
fn matches(want: &Value, actual: Option<&str>) -> bool {
    matches!(want, Value::Null) || want.as_str() == actual
}
impl Context<'_> {
    pub(super) fn raw(&self, c: &mut GeomContext, l: &Layer, scope: &str) -> Result<Geo> {
        self.raw_layer(c, l, scope, false)
    }
    pub(super) fn raw_layer(
        &self,
        c: &mut GeomContext,
        l: &Layer,
        scope: &str,
        track: bool,
    ) -> Result<Geo> {
        let mut g = Geo::default();
        for (i, e) in self.trace.entries.iter().enumerate() {
            c.work(1)?;
            let select = match scope {
                "own" => i == self.at,
                "self" => self.inside(i),
                "outside" => !self.inside(i),
                "global" | "final" => true,
                _ => return Err(Invalid("scope")),
            };
            if !select {
                continue;
            }
            let next = self.trace.entries.get(i + 1);
            let end = next.map_or(self.scene.areas.len(), |e| e.start);
            for (id, a) in
                (e.start..end).zip(self.scene.areas.get(e.start..end).ok_or(Invalid("area range"))?)
            {
                c.work(1)?;
                if &a.layer == l {
                    if track && a.source.is_some() {
                        g.sources.add(c, Origin::Area(id), || Upper::Finite(a.geometry.clone()))?;
                    }
                    sources::scoped(c, g.sources.resident()?, |c| {
                        if a.source.is_none() {
                            g.lo = g.lo.union(c, &a.geometry)?
                        }
                        g.hi = std::mem::take(&mut g.hi)
                            .union(c, Upper::Finite(a.geometry.clone()))?;
                        g.hidden |= e.boundary;
                        if e.boundary {
                            g.hidden_area = g.hidden_area.union(c, &a.geometry)?
                        }
                        Ok(())
                    })?;
                }
            }
            let end = next.map_or(self.scene.unknown.len(), |e| e.unknown);
            for (id, a) in (e.unknown..end)
                .zip(self.scene.unknown.get(e.unknown..end).ok_or(Invalid("unknown range"))?)
            {
                c.work(1)?;
                if &a.layer == l {
                    if track {
                        g.sources.add(c, Origin::Unknown(id), Upper::all)?;
                    }
                    g.hi = Upper::all();
                    g.hidden |= e.boundary
                }
            }
        }
        Ok(g)
    }
    pub(super) fn geometry(&self, c: &mut GeomContext, v: &Value, scope: &str) -> Result<Geo> {
        if v.get("selection").is_some() {
            self.select(c, v)?.geo()
        } else {
            self.raw(c, &layer(v)?, scope)
        }
    }
    fn network(
        &self,
        c: &mut GeomContext,
        name: &str,
        l: Option<&Layer>,
        track: bool,
    ) -> Result<Geo> {
        let mut out = Geo::default();
        if self.net.missing_rules {
            out.issue = true;
            out.hi = Upper::all();
            return Ok(out);
        }
        let raw = l.map(|l| self.raw(c, l, "final")).transpose()?;
        for (upper, g) in [(false, &self.net.known), (true, &self.net.optimistic)] {
            let mut area = Region::default();
            for k in &g.components {
                c.work(1)?;
                if k.labels.binary_search_by(|s| s.as_str().cmp(name)).is_err() {
                    continue;
                }
                out.issue |= k.incomplete;
                for &b in &k.blocks {
                    c.work(1)?;
                    let b = g.blocks.get(b).ok_or(Invalid("network block"))?;
                    if let Some(l) = l {
                        let src = &self.net.positive[self.rules.conductors[b.conductor]];
                        c.work(src.len() as u64)?;
                        if !src
                            .iter()
                            .any(|&i| matches!(&self.rules.nodes[i],rules::Node::Raw(k) if k==l))
                        {
                            continue;
                        }
                    }
                    area = area.union(c, &b.area)?;
                }
            }
            if let Some(raw) = &raw
                && !(upper && raw.hi.infinite())
            {
                area = area.intersection(c, if upper { raw.hi.finite()? } else { &raw.lo })?
            }
            if upper { out.hi = Upper::Finite(area) } else { out.lo = area }
        }
        for (d, a) in self.scene.declarations.iter().zip(&self.net.known.attachments) {
            c.work(1)?;
            if d.name == name
                && !a.certain
                && (!self.net.optimistic.skipped_rules.is_empty()
                    || !self.net.optimistic.skipped_conductors.is_empty())
            {
                out.issue = true
            }
        }
        // A skipped endpoint supplies no finite upper bound. In particular,
        // subtraction must not turn a possible pin into a required pin.
        out.hidden = self.hidden_electrical(c, false)?;
        if out.issue || out.hidden {
            out.hi = Upper::all();
        }
        if track {
            self.network_sources(c, name, &mut out)?;
        }
        Ok(out)
    }
    pub(super) fn device_site(&self, c: &mut GeomContext, id: usize, i: usize) -> Result<Site> {
        c.work(1)?;
        let dev = &arr(field(self.cell(id).row, "devices")?)?[i];
        let cell = self.cell(id);
        let local = if let Some(v) = present(dev.get("region")) {
            let v = v.get("region").unwrap_or(v);
            if arr(v)?.is_empty() {
                return Ok(Site::Unbounded);
            }
            region(c, v)?
        } else {
            // Section 13.3.2 uses sealed bounds, then only local terminal
            // declarations, before any occurrence transform or net renaming.
            let b = cell.row.get("bounds").or_else(|| cell.row.get("declared_bbox"));
            let mut area = match b.map(|b| bounds(c, b)).transpose()? {
                Some(Bounds::Known(b)) if !b.is_degenerate() => Region::from_box(c, b)?,
                _ => Region::default(),
            };
            if area.is_empty(c)? {
                let nets = field(dev, "terminals")?.as_object().ok_or(Invalid("terminals"))?;
                for d in &cell.decls {
                    c.work(nets.len() as u64 + 1)?;
                    if d.kind == DeclarationKind::Net
                        && nets.values().any(|n| n.as_str() == Some(d.name.as_str()))
                        && let Site::Area(a) = &d.site
                    {
                        area = area.union(c, a)?;
                    }
                }
            }
            area
        };
        let entry = &self.trace.entries[id];
        let area = entry.effect.region(c, &local, self.dbu, &mut false)?;
        if entry.opaque {
            let Some(b) = area.bbox(c)? else { return Ok(Site::Unbounded) };
            return Ok(Site::PossibleArea(Region::from_box(c, b)?));
        }
        Ok(if area.is_empty(c)? { Site::Unbounded } else { Site::Area(area) })
    }
    fn declarations(&self, c: &mut GeomContext, op: &str, args: &[Value]) -> Result<Objects> {
        let mut out = Objects::default();
        let rename = |c: &mut GeomContext, v: &Value| {
            v.as_str().map(|n| self.rename(c, self.at, n)).transpose()
        };
        match (op, args) {
            ("self_devices", [cls, body, net]) => {
                let body = rename(c, body)?;
                let net = rename(c, net)?;
                for id in self.at..self.entry().end {
                    c.work(1)?;
                    let hidden =
                        self.trace.entries.get(id).ok_or(Invalid("device occurrence"))?.hidden;
                    for (i, dev) in arr(field(self.cell(id).row, "devices")?)?.iter().enumerate() {
                        c.work(1)?;
                        let class = optional(dev, "cls").filter(|s| !s.is_empty());
                        let unknown = hidden && cls.as_str().is_some() && class.is_none();
                        if !unknown && !matches(cls, class) {
                            continue;
                        }
                        let b = optional(dev, "body").map(|x| self.rename(c, id, x)).transpose()?;
                        if body.is_some() && body != b {
                            continue;
                        }
                        if let Some(name) = &net
                            && b.as_ref() != Some(name)
                        {
                            let mut found = false;
                            for v in field(dev, "terminals")?
                                .as_object()
                                .ok_or(Invalid("terminals"))?
                                .values()
                            {
                                if self.rename(c, id, string(v)?)? == *name {
                                    found = true;
                                    break;
                                }
                            }
                            if !found {
                                continue;
                            }
                        }
                        let filtered =
                            !matches!(cls, Value::Null) || body.is_some() || net.is_some();
                        out.add(Key::Device(id, i), !unknown, hidden && filtered)?;
                    }
                }
            }
            ("self_nets", [name]) => {
                let name = rename(c, name)?;
                for d in &self.scene.declarations {
                    c.work(1)?;
                    if self.inside(index(d.occurrence)?)
                        && matches!(d.site, Site::Area(_) | Site::PossibleArea(_))
                        && name.as_ref().is_none_or(|n| *n == d.name)
                    {
                        c.work(d.name.len() as u64)?;
                        out.add(Key::Net(text(&d.name)?), true, false)?
                    }
                }
                sort_unique(c, &mut out.items)?
            }
            ("self_pins", [name, l, direction, usage, own]) => {
                let wanted = opt_layer(l)?;
                for (i, d) in self.scene.declarations.iter().enumerate() {
                    c.work(1)?;
                    let id = index(d.occurrence)?;
                    if d.kind != DeclarationKind::Pin
                        || !self.inside(id)
                        || matches!(own, Value::Bool(true)) && id != self.at
                    {
                        continue;
                    }
                    let pin = self.cell(id).sites[i - self.trace.entries[id].decl];
                    if matches(name, optional(pin, "pin_name"))
                        && matches(direction, optional(pin, "direction"))
                        && matches(usage, optional(pin, "use"))
                        && wanted.as_ref().is_none_or(|l| *l == d.layer)
                    {
                        out.add(Key::Pin(i), true, false)?
                    }
                }
            }
            _ => return Err(Invalid("object selector")),
        }
        Ok(out)
    }
    fn within(&self, c: &mut GeomContext, g: Geo, pins: bool, mode: &str) -> Result<Objects> {
        // An uncertain window changes membership, not the finite candidate list.
        let mut out = Objects::default();
        if !g.hi.infinite() && g.hi.finite()?.is_empty(c)? {
            return Ok(out);
        }
        out.sources = g.sources;
        let mut add = |c: &mut GeomContext, key, site: &Site, hidden: bool| -> Result<()> {
            let must = match site {
                Site::Area(a) if mode == "inside" => g.lo.contains(c, a)?,
                Site::PossiblePoint(b) if b.is_degenerate() => {
                    g.lo.segment_coverage(c, (b.lower_left(), b.upper_right()))?.contained
                }
                Site::PossiblePoint(b) => {
                    let r = Region::from_box(c, b.clone())?;
                    g.lo.contains(c, &r)?
                }
                _ => graph::meets(c, &g.lo, site, false)?,
            };
            let may = g.hi.meets(c, site, mode == "inside")?;
            if may {
                c.work(1)?;
                out.add(key, must, hidden || g.hidden)?
            }
            Ok(())
        };
        if pins {
            for (i, d) in self.scene.declarations.iter().enumerate() {
                c.work(1)?;
                if d.kind == DeclarationKind::Pin && self.inside(index(d.occurrence)?) {
                    add(c, Key::Pin(i), &d.site, false)?
                }
            }
        } else {
            for id in self.at..self.entry().end {
                c.work(1)?;
                let hidden = self.trace.entries.get(id).ok_or(Invalid("device occurrence"))?.hidden;
                for i in 0..arr(field(self.cell(id).row, "devices")?)?.len() {
                    let site = self.device_site(c, id, i)?;
                    add(c, Key::Device(id, i), &site, hidden)?;
                }
            }
        }
        Ok(out)
    }
    fn regions(
        &self,
        c: &mut GeomContext,
        o: Objects,
        l: Option<Layer>,
        track: bool,
    ) -> Result<Geo> {
        let mut out = Geo { hidden: o.hidden, sources: o.sources, ..Geo::default() };
        for (k, must, _) in o.items {
            c.work(1)?;
            let mut part = match k {
                Key::Net(name) => sources::scoped(c, out.sources.resident()?, |c| {
                    self.network(c, &name, l.as_ref(), track)
                })?,
                _ => {
                    let device;
                    let site = match k {
                        Key::Pin(i) => {
                            let d = &self.scene.declarations[i];
                            if l.as_ref().is_some_and(|l| *l != d.layer) {
                                continue;
                            }
                            &d.site
                        }
                        Key::Device(id, i) => {
                            if l.is_some() {
                                continue;
                            }
                            out.hidden |= self.trace.entries[id].hidden;
                            device = sources::scoped(c, out.sources.resident()?, |c| {
                                self.device_site(c, id, i)
                            })?;
                            &device
                        }
                        _ => return Err(Invalid("object kind")),
                    };
                    match site {
                        Site::Area(a) => Geo::exact(a.clone()),
                        Site::PossibleArea(a) => {
                            Geo { hi: Upper::Finite(a.clone()), ..Geo::default() }
                        }
                        Site::Unbounded => Geo { hi: Upper::all(), ..Geo::default() },
                        _ => continue,
                    }
                }
            };
            if !must {
                part.lo = Region::default()
            }
            out = out.combine(c, "|", part)?;
        }
        Ok(out)
    }
    pub(super) fn ring_geometry(&self, c: &mut GeomContext, v: &Value) -> Result<Geo> {
        if v.get("selection").is_some() {
            self.evaluate_selection(c, v, true).map_err(|e| e.with_stage("selection"))?.geo()
        } else {
            let mut g = self.raw_layer(c, &layer(v)?, "final", true)?;
            g.track(c, false)?;
            Ok(g)
        }
    }
    pub(super) fn select(&self, c: &mut GeomContext, v: &Value) -> Result<Selection> {
        self.evaluate_selection(c, v, false).map_err(|e| e.with_stage("selection"))
    }
    pub(super) fn ring_devices(&self, c: &mut GeomContext, v: &Value) -> Result<Objects> {
        self.evaluate_selection(c, v, true).map_err(|e| e.with_stage("selection"))?.objects()
    }
    fn evaluate_selection(&self, c: &mut GeomContext, v: &Value, ring: bool) -> Result<Selection> {
        let reduce = |c: &mut GeomContext,
                      op: &str,
                      args: &[Value],
                      results: &mut Vec<Selection>|
         -> Result<Selection> {
            let mut pop = || results.pop().ok_or(Invalid("selection operands"));
            let mut result = match (op, args) {
                ("&" | "|" | "-", [_, _]) => {
                    let b = pop()?;
                    let a = pop()?;
                    match (a, b) {
                        (Selection::Geometry(a), Selection::Geometry(b)) => {
                            Selection::Geometry(a.combine(c, op, b)?)
                        }
                        (Selection::Objects(a), Selection::Objects(b)) => {
                            Selection::Objects(a.combine(c, op, b)?)
                        }
                        _ => return Err(Invalid("mixed selection kinds")),
                    }
                }
                ("region", [r]) => Selection::Geometry(Geo::exact(self.local(c, self.at, r)?)),
                ("own" | "self" | "final", [l, w]) | ("net", [_, l, w]) => {
                    let mut g = if op == "net" {
                        let name = self.rename(c, self.at, string(&args[0])?)?;
                        self.network(c, &name, opt_layer(l)?.as_ref(), ring)?
                    } else {
                        self.raw_layer(c, &layer(l)?, op, ring)?
                    };
                    if !matches!(w, Value::Null) {
                        g = sources::scoped(c, g.sources.resident()?, |c| {
                            let window = self.local(c, self.at, w)?;
                            g.clip(c, &window)
                        })?;
                    }
                    Selection::Geometry(g)
                }
                ("self_pins" | "self_devices" | "self_nets", _) => {
                    Selection::Objects(self.declarations(c, op, args)?)
                }
                ("fill_holes", [_]) => {
                    let mut g = pop()?.geo()?;
                    Selection::Geometry(sources::scoped(c, g.sources.resident()?, |c| {
                        g.lo = g.lo.fill_holes(c)?;
                        g.hi = g.hi.fill_holes(c)?;
                        g.simplify(c)
                    })?)
                }
                ("devices_in" | "pins_in", [_, mode]) => {
                    let g = pop()?.geo()?;
                    Selection::Objects(sources::scoped(c, g.sources.resident()?, |c| {
                        self.within(c, g, op == "pins_in", string(mode)?)
                    })?)
                }
                ("region_of", [_, l]) => {
                    Selection::Geometry(self.regions(c, pop()?.objects()?, opt_layer(l)?, ring)?)
                }
                _ => return Err(Invalid("selection operation")),
            };
            if ring {
                match &mut result {
                    Selection::Geometry(g) => {
                        g.track(c, matches!(op, "fill_holes" | "region_of"))?
                    }
                    Selection::Objects(o) if !o.sources.is_empty() => {
                        c.work(o.items.len() as u64)?;
                        if o.items.iter().all(|item| item.1) {
                            o.sources = Sources::default();
                        }
                    }
                    _ => {}
                }
            }
            Ok(result)
        };
        let mut todo = Vec::new();
        let mut results: Vec<Selection> = Vec::new();
        // Each frame remembers the storage of already evaluated siblings.
        // The reduction accounts for its own inputs and releases them on return.
        let mut live = 0u64;
        push(&mut todo, (v, None))?;
        while let Some((node, saved)) = todo.pop() {
            c.work(1)?;
            let sel = field(node, "selection")?;
            let op = string(field(sel, "op")?)?;
            let args = arr(field(sel, "args")?)?;
            let Some(siblings) = saved else {
                push(&mut todo, (node, Some(live)))?;
                for a in args.iter().rev() {
                    if a.get("selection").is_some() {
                        push(&mut todo, (a, None))?
                    }
                }
                continue;
            };
            let result = sources::scoped(c, siblings, |c| reduce(c, op, args, &mut results))?;
            let held = match &result {
                Selection::Geometry(g) => &g.sources,
                Selection::Objects(o) => &o.sources,
            };
            live =
                siblings.checked_add(held.resident()?).ok_or(Error::limit("limit:check-memory"))?;
            push(&mut results, result)?
        }
        results.pop().ok_or(Invalid("empty selection"))
    }
}
