//! Structure-local W16 pages are decoded once per layer, independently of instance count.
use super::*;
use laylark_raster::engine::{Engine, Orientation, Progress};
use laylark_record::graph::{Extent, PlacementElements, PlacementTransform};
use laylark_view::Error;

pub(super) fn unit(s: &impl Scene) -> Result<f64> {
    let header = if let Some(q) = s.query_input() {
        let src = q.record.sidecar_source();
        laylark_record::sidecar::Sidecar::open(&src, MEMORY).map_err(err)?.header
    } else {
        let bytes = s.query_sidecar().ok_or(bad("no scene metadata"))?;
        laylark_record::sidecar::Sidecar::open(&bytes, MEMORY).map_err(err)?.header
    };
    let n = header.dbu_um.ok_or(bad("missing DBU"))?.to_exact();
    let v = n.num.parse::<f64>().map_err(err)? / n.den.parse::<f64>().map_err(err)?;
    if !v.is_finite() || v <= 0. {
        return Err(bad("invalid DBU"));
    }
    Ok(v)
}
type Tool = Option<(String, Vec<u8>)>;
pub(super) fn technology(d: &Design<'_>) -> (Names, Tool) {
    let mut names = Names::new();
    let tool = (|| {
        let q = d.query_input()?;
        let src = q.record.sidecar_source();
        let header = laylark_record::sidecar::Sidecar::open(&src, MEMORY).ok()?.header;
        let laylark_record::sidecar::Json::Object(t) = header.technology.as_ref()? else {
            return None;
        };
        let str_field = |key: &str| match t.get(key)? {
            laylark_record::sidecar::Json::String(s) => Some(s.as_str()),
            _ => None,
        };
        let class = str_field("class")?;
        let root = str_field("root")?;
        let file = str_field("file")?;
        let path = q.config.roots.get(root)?.host_root.join(file).ok()?;
        let project;
        let tech = if let Some(v) =
            q.record.generated().evaluation.module.members().map(|(_, v)| v).find(|v| {
                v.class_name() == Some(class)
                    && v.class_location().and_then(|l| l.path()) == Some(&path)
            }) {
            v
        } else {
            // A mounted implementation need not be imported into the entry namespace.
            let mut cfg = q.config.clone();
            cfg.entry_root = root.into();
            cfg.entry_file = file.into();
            cfg.entry_name = None;
            project = laylark_eval::load(q.host, &cfg).ok()?;
            project.evaluation().module.get(class)?
        };
        let mut alias = |name: String, v: laylark_eval::Value<'_>| {
            if let Some((l, b)) = v.as_layer().and_then(|l| l.physical()) {
                let list = names.entry(Layer(l, b)).or_default();
                if !list.contains(&name) {
                    list.push(name)
                }
            }
        };
        for (name, v) in tech.members() {
            alias(name.into(), v);
            for (i, x) in (0..).map_while(|i| v.item(i)).enumerate() {
                alias(format!("{name}[{i}]"), x)
            }
        }
        for (name, v) in q.record.generated().evaluation.module.members() {
            alias(name.into(), v)
        }
        let attr = tech.attributes().find(|a| a.name == "tool_config")?;
        let dict = attr.value?;
        let name = (0..)
            .map_while(|i| dict.entry(i))
            .find(|(k, _)| k.as_str() == Some("viewer"))?
            .1
            .as_str()?;
        if !name.ends_with(".styles.json") {
            return None;
        }
        let p = attr.loc.path()?.parent()?.resolve(name).ok()?;
        Some((p.rel().into(), d.resource(&p).ok()?))
    })();
    (names, tool)
}
pub(super) fn select(
    s: &PhysicalScene<'_>,
    cell: Option<&str>,
    explicit: bool,
) -> Result<(u32, String, Bounds)> {
    let g = s.graph();
    let label =
        |id| g.node(id).map(|n| String::from_utf8_lossy(n.name).into_owned()).unwrap_or_default();
    let root = if let Some(name) = cell {
        (0..g.node_count() as u32)
            .find(|&n| g.node(n).is_some_and(|v| v.segment.is_some() && v.name == name.as_bytes()))
            .ok_or_else(|| bad(format!("unknown structure {name}")))?
    } else if let [id] = g.roots() {
        *id
    } else {
        return Err(bad(format!(
            "select one top structure with --cell: {}",
            g.roots().iter().copied().map(label).collect::<Vec<_>>().join(", ")
        )));
    };
    let bounds = match g.node(root).unwrap().extent {
        Extent::Known(b) => b,
        _ if explicit => Bounds { min: [0, 0], max: [1, 1] },
        _ => return Err(bad("no finite cell extent; specify --bbox")),
    };
    Ok((root, label(root), bounds))
}
pub(super) type Point = [i64; 2];
type Page = (Layer, u32, u32, bool);
#[derive(Clone, Copy, Default)]
pub(super) struct Instance {
    pub rot: Orientation,
    pub at: Point,
}
impl Instance {
    fn world(self, p: Point) -> laylark_view::Result<Point> {
        self.rot.apply(self.at, p)
    }
    fn visible(self, b: Bounds, v: &View) -> laylark_view::Result<bool> {
        Ok(v.intersects(self.world(b.min)?, self.world(b.max)?))
    }
    pub(super) fn device(self, p: Point, v: &View) -> Result<Point> {
        v.point(self.world(p).map_err(err)?)
    }
}
pub(super) enum Shape {
    Rect(Point, Point, bool),
    Tri([Point; 3]),
    Edge(Point, Point),
    Text(Point, String),
}
#[derive(Default)]
pub(super) struct Group {
    pub items: Vec<Shape>,
    pub instances: Vec<Instance>,
    pub skip_own: BTreeSet<u64>,
}
#[derive(Default)]
pub(super) struct Geometry {
    pub groups: BTreeMap<Page, Group>,
    pub frames: Vec<[Point; 2]>,
}
fn limit() -> io::Error {
    bad("expanded geometry exceeds --max-shapes; narrow --bbox, limit --depth or use PNG")
}
impl Geometry {
    pub(super) fn plan(
        s: &PhysicalScene<'_>,
        root: u32,
        v: &View,
        o: &RenderOptions,
        styles: &Styles,
    ) -> Result<Self> {
        let mut geo = Self::default();
        let mut stack = vec![(root, Instance::default(), 0)];
        let mut work = 0usize;
        let allowed: BTreeSet<_> =
            styles.layers.iter().filter(|l| l.visible).map(|l| l.ld).collect();
        while let Some((node, tr, depth)) = stack.pop() {
            let n = s.graph().node(node).ok_or(bad("missing node"))?;
            if let Extent::Known(b) = n.extent {
                if !tr.visible(b, v).map_err(err)? {
                    continue;
                }
                if o.depth.is_some_and(|max| depth > max) {
                    geo.frames.push([tr.device(b.min, v)?, tr.device(b.max, v)?]);
                    if o.format == RenderFormat::Svg && geo.frames.len() > o.max_shapes {
                        return Err(limit());
                    }
                    continue;
                }
            }
            for (i, p) in s.pages(node).map_err(err)?.iter().enumerate() {
                for l in &p.layer_bounds {
                    if allowed.contains(&l.layer)
                        && (p.uncullable || tr.visible(l.bounds, v).map_err(err)?)
                    {
                        geo.groups
                            .entry((l.layer, node, i as u32, false))
                            .or_default()
                            .instances
                            .push(tr)
                    }
                }
            }
            if !s.graph().virtual_flattens(node).is_empty() {
                collect_virtual_pages(s, node, tr, v, &allowed, &mut geo)?;
            }
            s.references(node, |edge| {
                if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                    return Ok(());
                }
                if let Extent::Known(b) = edge.extent
                    && !tr.visible(b, v)?
                {
                    return Ok(());
                }
                let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                    return Err(Error::Reduce);
                };
                let rot = tr.rot.child(transform)?;
                let dims = array.map_or([1, 1], |a| [a.columns, a.rows]);
                let mut step = [[0; 2]; 2];
                if let Some(a) = array {
                    for i in 0..2 {
                        for (j, x) in step[i].iter_mut().enumerate() {
                            let span = i64::from(a.points[i + 1][j]) - i64::from(origin[j]);
                            if span % i64::from(dims[i]) != 0 {
                                return Err(Error::Unsupported {
                                    ordinal: 0,
                                    reason: "fractional GDS array",
                                });
                            }
                            *x = span / i64::from(dims[i]);
                        }
                    }
                }
                let at = |x: u16, y: u16| {
                    tr.world(std::array::from_fn(|i| {
                        i64::from(origin[i]) + step[0][i] * i64::from(x) + step[1][i] * i64::from(y)
                    }))
                };
                let child = s.graph().node(edge.child).ok_or(Error::Stale)?;
                // Split array rectangles before visiting members so a tiny crop stays cheap.
                let mut blocks = vec![(0, 0, dims[0], dims[1])];
                while let Some((x, y, w, h)) = blocks.pop() {
                    if let Extent::Known(b) = child.extent {
                        let mut lo = [i64::MAX; 2];
                        let mut hi = [i64::MIN; 2];
                        for (i, j) in
                            [(x, y), (x + w - 1, y), (x, y + h - 1), (x + w - 1, y + h - 1)]
                        {
                            let pos = at(i, j)?;
                            for pt in [b.min, b.max] {
                                let p = rot.apply(pos, pt)?;
                                for k in 0..2 {
                                    lo[k] = lo[k].min(p[k]);
                                    hi[k] = hi[k].max(p[k])
                                }
                            }
                        }
                        if !v.intersects(lo, hi) {
                            continue;
                        }
                    }
                    if w > 1 && w >= h {
                        blocks.extend([(x + w / 2, y, w - w / 2, h), (x, y, w / 2, h)])
                    } else if h > 1 {
                        blocks.extend([(x, y + h / 2, w, h - h / 2), (x, y, w, h / 2)])
                    } else {
                        work += 1;
                        if work > 2_000_000 {
                            return Err(Error::Reduce);
                        }
                        stack.push((edge.child, Instance { rot, at: at(x, y)? }, depth + 1))
                    }
                }
                Ok(())
            })
            .map_err(|e| if matches!(e, Error::Reduce) { limit() } else { err(e) })?;
        }
        Ok(geo)
    }
    pub(super) fn load(
        &mut self,
        b: &Budget<'_>,
        s: &mut impl Scene,
        v: &View,
        o: &RenderOptions,
    ) -> Result<()> {
        let mut count = self.frames.len();
        for (&key, g) in &mut self.groups {
            g.items = page(b, s, v.viewport, key, &g.skip_own)?;
            if o.format == RenderFormat::Svg {
                // Bound visible expansion, even when a page spans the whole chip.
                let mut kept = Vec::new();
                for shape in g.items.drain(..) {
                    let (a, b) = match shape {
                        Shape::Text(_, _) if !o.overlays.labels => continue,
                        Shape::Text(a, _) => (a, a),
                        Shape::Rect(a, b, _) | Shape::Edge(a, b) => (a, b),
                        Shape::Tri([a, b, c]) => (
                            std::array::from_fn(|i| a[i].min(b[i]).min(c[i])),
                            std::array::from_fn(|i| a[i].max(b[i]).max(c[i])),
                        ),
                    };
                    let bounds = Bounds {
                        min: std::array::from_fn(|i| a[i].min(b[i])),
                        max: std::array::from_fn(|i| a[i].max(b[i])),
                    };
                    let before = count;
                    for &tr in &g.instances {
                        if tr.visible(bounds, v).map_err(err)? {
                            count += 1;
                            if count > o.max_shapes {
                                return Err(limit());
                            }
                        }
                    }
                    if count > before {
                        kept.push(shape)
                    }
                }
                g.items = kept;
            }
        }
        Ok(())
    }
}
fn collect_virtual_pages(
    s: &PhysicalScene<'_>,
    owner: u32,
    tr: Instance,
    v: &View,
    allowed: &BTreeSet<Layer>,
    geo: &mut Geometry,
) -> Result<()> {
    let graph = s.graph();
    for span in graph.virtual_flattens(owner) {
        if let Extent::Known(b) = span.extent
            && !tr.visible(b, v).map_err(err)?
        {
            continue;
        }
        let [a, b, c, d] = tr.rot.matrix();
        let [e, f, g, h] = laylark_record::graph::d4_matrix(span.orient);
        let rot = Orientation::new([a * e + b * g, a * f + b * h, c * e + d * g, c * f + d * h])
            .map_err(err)?;
        let at = tr.world(span.offset_dbu).map_err(err)?;
        let child_tr = Instance { rot, at };
        let skip_flag = !span.skipped_donor.is_empty();
        for (i, p) in s.pages(span.donor).map_err(err)?.iter().enumerate() {
            for l in &p.layer_bounds {
                if allowed.contains(&l.layer)
                    && (p.uncullable || child_tr.visible(l.bounds, v).map_err(err)?)
                {
                    let group =
                        geo.groups.entry((l.layer, span.donor, i as u32, skip_flag)).or_default();
                    group.instances.push(child_tr);
                    if skip_flag && group.skip_own.is_empty() {
                        for &ord in &span.skipped_donor {
                            if let Some(own) = graph.gds_to_own_ordinal(span.donor, ord) {
                                group.skip_own.insert(own);
                            }
                        }
                    }
                }
            }
        }
        if !graph.virtual_flattens(span.donor).is_empty() {
            collect_virtual_pages(s, span.donor, child_tr, v, allowed, geo)?;
        }
    }
    Ok(())
}

/// Fast bounds-only visibility probe across hierarchy extents and page directories (zero page
/// decoding). Used to pre-size the `--legend` / `--annotate` gutter in a single pass.
pub(super) fn predict_visible_layers(
    s: &PhysicalScene<'_>,
    root: u32,
    v: &View,
    o: &RenderOptions,
    styles: &Styles,
    candidates: &BTreeSet<Layer>,
) -> Result<BTreeSet<Layer>> {
    let mut remaining = candidates.clone();
    let mut found = BTreeSet::new();
    if remaining.is_empty() {
        return Ok(found);
    }
    // Expand the probe window by a conservative stroke+halo margin so thick outlines
    // whose DBU centerlines lie just outside `v.bounds` are still predicted as visible.
    let max_stroke =
        styles.passes.iter().map(|p| v.k.saturating_mul(p.width.max(1))).max().unwrap_or(v.k);
    let pad_px = u64::from(max_stroke.max(3).saturating_add(max_stroke).saturating_add(2));
    let scale = v.viewport.grid.dbu_per_pixel;
    let pad_dbu = i64::try_from(
        (u128::from(pad_px) * u128::from(scale.num.unsigned_abs()))
            .div_ceil(u128::from(scale.den))
            .min(u128::from(i64::MAX.unsigned_abs() / 4)),
    )
    .unwrap_or(i64::MAX / 4);
    let padded = [
        v.bounds[0].saturating_sub(pad_dbu),
        v.bounds[1].saturating_sub(pad_dbu),
        v.bounds[2].saturating_add(pad_dbu),
        v.bounds[3].saturating_add(pad_dbu),
    ];
    let intersects_padded = |a: [i64; 2], b: [i64; 2]| {
        (0..2).all(|i| a[i].min(b[i]) <= padded[i + 2] && a[i].max(b[i]) >= padded[i])
    };
    let visible_padded = |tr: Instance, b: Bounds| -> laylark_view::Result<bool> {
        Ok(intersects_padded(tr.world(b.min)?, tr.world(b.max)?))
    };

    let graph = s.graph();
    let all_layers = graph.layers();
    let mut mask = vec![0u64; all_layers.len().div_ceil(64)];
    for &ld in &remaining {
        if let Ok(idx) = all_layers.binary_search(&ld) {
            mask[idx / 64] |= 1u64 << (idx % 64);
        }
    }
    let clear_bit = |mask: &mut [u64], ld: Layer| {
        if let Ok(idx) = all_layers.binary_search(&ld) {
            mask[idx / 64] &= !(1u64 << (idx % 64));
        }
    };
    let hits = |words: &[u64], mask: &[u64]| words.iter().zip(mask).any(|(a, b)| (a & b) != 0);

    let mut stack = vec![(root, Instance::default(), 0u32)];
    let mut work = 0usize;
    const PROBE_BUDGET: usize = 200_000;

    while let Some((node, tr, depth)) = stack.pop() {
        if remaining.is_empty() {
            break;
        }
        let Some(n) = graph.node(node) else { continue };
        if !hits(n.layer_words, &mask) {
            continue;
        }
        if let Extent::Known(b) = n.extent {
            if !visible_padded(tr, b).map_err(err)? {
                continue;
            }
            if o.depth.is_some_and(|max| depth > max) {
                continue;
            }
        }
        for p in s.pages(node).map_err(err)? {
            for l in &p.layer_bounds {
                if remaining.contains(&l.layer)
                    && (p.uncullable || visible_padded(tr, l.bounds).map_err(err)?)
                {
                    remaining.remove(&l.layer);
                    clear_bit(&mut mask, l.layer);
                    found.insert(l.layer);
                }
            }
            if remaining.is_empty() {
                return Ok(found);
            }
        }
        if !graph.virtual_flattens(node).is_empty() {
            let mut vf_stack = vec![(node, tr)];
            while let Some((owner, owner_tr)) = vf_stack.pop() {
                for span in graph.virtual_flattens(owner) {
                    if remaining.is_empty() {
                        return Ok(found);
                    }
                    if let Extent::Known(b) = span.extent
                        && !visible_padded(owner_tr, b).map_err(err)?
                    {
                        continue;
                    }
                    let [a, b, c, d] = owner_tr.rot.matrix();
                    let [e, f, g, h] = laylark_record::graph::d4_matrix(span.orient);
                    let rot = Orientation::new([
                        a * e + b * g,
                        a * f + b * h,
                        c * e + d * g,
                        c * f + d * h,
                    ])
                    .map_err(err)?;
                    let at = owner_tr.world(span.offset_dbu).map_err(err)?;
                    let child_tr = Instance { rot, at };
                    let pages = match span.flat_segment {
                        Some(flat_h) => s.segment_pages(span.donor, flat_h).map_err(err)?,
                        None => s.pages(span.donor).map_err(err)?,
                    };
                    for p in pages {
                        for l in &p.layer_bounds {
                            if remaining.contains(&l.layer)
                                && (p.uncullable
                                    || visible_padded(child_tr, l.bounds).map_err(err)?)
                            {
                                remaining.remove(&l.layer);
                                clear_bit(&mut mask, l.layer);
                                found.insert(l.layer);
                            }
                        }
                    }
                    if !graph.virtual_flattens(span.donor).is_empty() {
                        vf_stack.push((span.donor, child_tr));
                    }
                }
            }
        }
        let mut budget_hit = false;
        let ref_res = s.references(node, |edge| {
            if remaining.is_empty() || budget_hit {
                return Ok(());
            }
            if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                return Ok(());
            }
            let Some(child) = graph.node(edge.child) else { return Ok(()) };
            if !hits(child.layer_words, &mask) {
                return Ok(());
            }
            if let Extent::Known(b) = edge.extent
                && !visible_padded(tr, b)?
            {
                return Ok(());
            }
            let PlacementTransform::Gds { origin, transform, array } = edge.transform else {
                budget_hit = true;
                return Ok(());
            };
            let Ok(rot) = tr.rot.child(transform) else {
                budget_hit = true;
                return Ok(());
            };
            let dims = array.map_or([1, 1], |a| [a.columns, a.rows]);
            let mut step = [[0; 2]; 2];
            if let Some(a) = array {
                for i in 0..2 {
                    for (j, x) in step[i].iter_mut().enumerate() {
                        let span = i64::from(a.points[i + 1][j]) - i64::from(origin[j]);
                        if span % i64::from(dims[i]) != 0 {
                            budget_hit = true;
                            return Ok(());
                        }
                        *x = span / i64::from(dims[i]);
                    }
                }
            }
            let at = |x: u16, y: u16| {
                tr.world(std::array::from_fn(|i| {
                    i64::from(origin[i]) + step[0][i] * i64::from(x) + step[1][i] * i64::from(y)
                }))
            };
            let mut blocks = vec![(0u16, 0u16, dims[0], dims[1])];
            while let Some((x, y, w, h)) = blocks.pop() {
                if let Extent::Known(b) = child.extent {
                    let mut lo = [i64::MAX; 2];
                    let mut hi = [i64::MIN; 2];
                    for (i, j) in [(x, y), (x + w - 1, y), (x, y + h - 1), (x + w - 1, y + h - 1)] {
                        let pos = at(i, j)?;
                        for pt in [b.min, b.max] {
                            let p = rot.apply(pos, pt)?;
                            for k in 0..2 {
                                lo[k] = lo[k].min(p[k]);
                                hi[k] = hi[k].max(p[k]);
                            }
                        }
                    }
                    if !intersects_padded(lo, hi) {
                        continue;
                    }
                }
                if w > 1 && w >= h {
                    blocks.extend([(x + w / 2, y, w - w / 2, h), (x, y, w / 2, h)]);
                } else if h > 1 {
                    blocks.extend([(x, y + h / 2, w, h - h / 2), (x, y, w, h / 2)]);
                } else {
                    work += 1;
                    if work > PROBE_BUDGET {
                        budget_hit = true;
                        return Ok(());
                    }
                    stack.push((edge.child, Instance { rot, at: at(x, y)? }, depth + 1));
                }
            }
            Ok(())
        });
        if ref_res.is_err() {
            budget_hit = true;
        }
        if budget_hit {
            // Conservatively assume remaining layers may be visible when probe budget trips.
            found.extend(remaining);
            break;
        }
    }
    Ok(found)
}

fn page(
    b: &Budget<'_>,
    s: &mut impl Scene,
    view: Viewport,
    (layer, node, page, _skip_flag): Page,
    skip_own: &BTreeSet<u64>,
) -> Result<Vec<Shape>> {
    let offer = Offer {
        lldb_version: 1,
        vectors: VECTOR_KINDS,
        planes: ALL_PLANES,
        filter_groups: true,
        electrical: Default::default(),
    };

    let key = Key { stamp: Stamp { revision: 1, view: 1 }, request: 1, tx_id: 1 };
    let scope = Scope {
        layer,
        group: 0,
        step: 1,
        covered_box: view.device_box,
        target: Target::Page { node, page, kinds: VECTOR_KINDS },
    };
    let begin = Begin { key, scope, expected: None };
    let (plan, store) = s.prepare(begin, view).map_err(err)?;
    'retry: for _ in 0..32 {
        let mut engine = Engine::open(b, view, offer, offer, Default::default()).map_err(err)?;
        let mut run = engine.start(begin, plan).map_err(err)?;
        loop {
            match run.advance(key, store) {
                Ok(Progress::Pending | Progress::Retry(_)) => (),
                Ok(Progress::Missing(n)) => store.supply(n).map_err(err)?,
                Err(Error::Need(n)) => {
                    store.supply(n).map_err(err)?;
                    continue 'retry;
                }
                Err(e) => return Err(err(e)),
                Ok(Progress::Ready(p)) => {
                    let mut shapes = vec![];
                    let mut counts = BTreeMap::new();
                    for f in p.batch.frames() {
                        let block = DisplayBlock::decode(f.bytes(), MEMORY).map_err(err)?;
                        let Payload::Vectors { kind, count, data, .. } = block.payload else {
                            return Err(bad("missing vectors"));
                        };
                        let stride = match kind {
                            Primitive::Rect | Primitive::Edge => 16,
                            Primitive::Triangle => 24,
                            Primitive::Text => 8,
                        };
                        let (ids, data) = data.split_at(count as usize * 8);
                        let (xy, mut texts) = data.split_at(count as usize * stride);
                        for (id, row) in ids.chunks_exact(8).zip(xy.chunks_exact(stride)) {
                            let id = u64::from_le_bytes(id.try_into().unwrap());
                            if skip_own.contains(&id) {
                                continue;
                            }
                            *counts.entry(id).or_insert(0usize) += 1;
                            let point = |i: usize| {
                                std::array::from_fn(|axis| {
                                    let j = i + 4 * axis;
                                    i64::from(i32::from_le_bytes(row[j..j + 4].try_into().unwrap()))
                                })
                            };
                            let a = point(0);
                            let shape = match kind {
                                Primitive::Rect => Shape::Rect(a, point(8), true),
                                Primitive::Triangle => Shape::Tri([a, point(8), point(16)]),
                                Primitive::Edge => Shape::Edge(a, point(8)),
                                Primitive::Text => {
                                    let n = var(&mut texts);
                                    let (t, tail) = texts.split_at(n);
                                    texts = tail;
                                    Shape::Text(a, String::from_utf8_lossy(t).into_owned())
                                }
                            };
                            shapes.push((id, shape))
                        }
                    }
                    return Ok(shapes
                        .into_iter()
                        .map(|(id, mut x)| {
                            if let Shape::Rect(_, _, whole) = &mut x {
                                *whole = counts[&id] == 1
                            }
                            x
                        })
                        .collect());
                }
            }
        }
    }
    Err(bad("could not load vector page"))
}
/// Validated LLDB unsigned varint.
pub(super) fn var(data: &mut &[u8]) -> usize {
    let mut out = 0;
    let mut shift = 0;
    loop {
        let b = data[0];
        *data = &data[1..];
        out |= usize::from(b & 127) << shift;
        if b < 128 {
            return out;
        }
        shift += 7
    }
}
