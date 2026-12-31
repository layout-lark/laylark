//! I-08 placement, declarations and readback. Builders and stores are
//! private to the current job until Assembly::write completes.
use super::*;
use domain::{bind, load_page, part, phase};
use g::{Point, Transform};
use l::{Anchor, Direction, Pin, PinUse, Readback, Shape};
use laylark_geom as g;
use laylark_layout as l;
mod external;
mod values;
fn placement_fields(e: EvalError) -> EvalError {
    match &e {
        EvalError::Diagnostic(d) if d.kind == laylark_diag::Kind::Error => bad_place(),
        _ => e,
    }
}
fn bad_place() -> EvalError {
    error(codes::E8_10, "incompatible placement fields")
}
fn bad_pin() -> EvalError {
    error(codes::E13_2, "invalid pin or interface declaration")
}
fn bad_binding() -> EvalError {
    error(codes::E14_4, "invalid parent-side netlist binding")
}
fn missing() -> EvalError {
    error(codes::E2_11, "unknown attribute")
}
fn device_error() -> EvalError {
    error(codes::E13_3, "invalid device declaration")
}
fn get(kw: &[Kw<'_>], name: &str) -> Option<Id> {
    kw.iter().find(|x| x.0 == name).map(|x| x.1)
}
fn builder(job: &mut domain::Job) -> Result<&mut l::CellBuilder> {
    job.active.last_mut().and_then(|ac| ac.builder.as_deref_mut()).ok_or_else(phase)
}
impl Engine<'_, '_> {
    pub(super) fn layout_call(
        &mut self,
        n: &str,
        a: &[Id],
        kw: &[Kw<'_>],
        span: Span,
    ) -> Result<Id> {
        self.layout_call_mode(n, a, kw, span, false)
    }

    pub(super) fn layout_call_mode(
        &mut self,
        n: &str,
        a: &[Id],
        kw: &[Kw<'_>],
        span: Span,
        discard: bool,
    ) -> Result<Id> {
        match n {
            "arg_hash" => {
                bind([], 0, a, kw)?;
                return self.arg_hash();
            }
            "tech" => {
                bind([], 0, a, kw)?;
                let job = &self.run.job;
                let bound =
                    job.bound.ok_or_else(|| error(codes::E3_11, "tech outside evaluation"))?;
                let declared =
                    job.active.last().map_or_else(|| Arc::from([]), |ac| ac.tech.clone());
                return self.domain(Domain::Tech(bound, declared));
            }
            "pin" => return self.pin(a, kw),
            "netlist" => {
                let [name] = bind(["name"], 1, a, kw)?;
                let job = &self.run.job;
                if !job.active.is_empty()
                    || job.frames.len() != 1
                    || job.defaults != 0
                    || job.read_only_before.is_some()
                    || job.bound.is_none()
                {
                    return Err(bad_binding());
                }
                let view = job
                    .nets
                    .get(self.string(name.ok_or_else(signature)?)?)
                    .ok_or_else(bad_binding)?;
                return self.domain(Domain::Net(Box::new(view.clone())));
            }
            "region" | "texts" => return self.readback(None, n, a, kw),
            "gds_file" => return self.mount(a, kw, span),
            "place" => {
                if a.len() + usize::from(get(kw, "obj").is_some()) != 1 {
                    return Err(signature());
                }
                let obj = a.first().copied().or_else(|| get(kw, "obj")).ok_or_else(signature)?;
                let filtered;
                let args: &[Kw<'_>] = if get(kw, "obj").is_some() {
                    filtered = kw.iter().filter(|(k, _)| k != "obj").cloned().collect::<Vec<_>>();
                    &filtered
                } else {
                    kw
                };
                if self.run.job.grid.is_none()
                    || self.run.job.defaults != 0
                    || self.run.job.read_only_before.is_some()
                    || self.run.job.naming.is_some()
                {
                    return Err(phase());
                }
                if self.run.job.active.is_empty() {
                    self.submit_at(obj, args, self.location(span))?
                } else {
                    return self.place(obj, args, span, discard);
                }
            }
            _ => {
                if self.run.job.active.is_empty()
                    || self.run.job.defaults != 0
                    || self.run.job.read_only_before.is_some()
                    || self.run.job.naming.is_some()
                {
                    return Err(phase());
                }
                match n {
                    "set_bbox" => {
                        let [b] = bind(["box"], 1, a, kw)?;
                        let Shape::Box(b) =
                            self.shape(b.ok_or_else(signature)?).map_err(|_| bad_pin())?
                        else {
                            return Err(bad_pin());
                        };
                        let loc = self.location(span);
                        let warning =
                            builder(&mut self.run.job)?.set_bbox(b.clone(), loc.clone())?;
                        if !self.run.job.light_trace {
                            let boxes =
                                &mut self.run.job.active.last_mut().ok_or_else(phase)?.marks.boxes;
                            boxes.try_reserve(1).map_err(|_| limit("memory"))?;
                            boxes.push((b, loc));
                        }
                        if let Some(w) = warning {
                            self.warn(w)
                        }
                    }
                    "anchor" => {
                        let [k, v] = bind(["name", "target"], 2, a, kw)?;
                        let name = self
                            .string(k.ok_or_else(signature)?)
                            .map_err(|_| bad_pin())?
                            .to_owned();
                        let id = v.ok_or_else(signature)?;
                        if matches!(self.data(id), Data::List(_)) {
                            return Err(invalid());
                        }
                        let target = match self.shape(id) {
                            Ok(Shape::Record(_)) => return Err(bad_pin()),
                            Ok(shape) => Anchor::Shape(shape),
                            Err(_) => Anchor::Point(self.point(id).map_err(|_| bad_pin())?),
                        };
                        let (cell, ctx) = self.active_builder()?;
                        cell.anchor(ctx, name, target)?;
                    }
                    "obstruction" => {
                        let [k, v] = bind(["layer", "shape"], 2, a, kw)?;
                        let layer = self.layer(k.ok_or_else(signature)?).map_err(|_| bad_pin())?;
                        let s = self.shape(v.ok_or_else(signature)?).map_err(|_| bad_pin())?;
                        let (cell, ctx) = self.active_builder()?;
                        cell.obstruction(ctx, layer, &s)?;
                    }
                    "device" => self.device(a, kw, span)?,
                    _ => return Err(EvalError::NotImplemented("assertions and waivers")),
                }
            }
        }
        self.alloc(Data::None)
    }

    fn array_count(&self, id: Id) -> Result<u16> {
        self.integer(id)?
            .to_i64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| (1..=32767).contains(n))
            .ok_or_else(|| error(codes::E10_5, "invalid array dimension"))
    }
    pub(super) fn active_builder(&mut self) -> Result<(&mut l::CellBuilder, &mut g::GeomContext)> {
        let job = &mut self.run.job;
        Ok((
            job.active.last_mut().and_then(|ac| ac.builder.as_deref_mut()).ok_or_else(phase)?,
            &mut job.geom,
        ))
    }
    pub(super) fn submit(&mut self, id: Id, kw: &[Kw<'_>]) -> Result<()> {
        self.submit_at(id, kw, Loc::File(self.program.cst.source().path().clone()))
    }
    fn submit_at(&mut self, id: Id, kw: &[Kw<'_>], loc: Loc) -> Result<()> {
        let bad = || error(codes::E5_5, "entry place requires a structure");
        let v = self.dv(id).map_err(|_| bad())?;
        let Domain::Structure(cell, n) = v.as_ref() else { return Err(bad()) };
        if kw.iter().any(|(k, _)| k == "render_pin") {
            return Err(signature());
        }
        if kw.iter().any(|(k, _)| !matches!(k.as_ref(), "subckt" | "netmap" | "devmap")) {
            return Err(bad());
        }
        if self.run.job.roots.iter().any(|(i, _, _)| i == n) {
            return Err(error(codes::E5_6, "duplicate output root"));
        }
        let binding = self.binding(kw, true, || loc.clone())?;
        self.run.job.roots.push((*n, cell.clone(), binding));
        Ok(())
    }
    fn binding(
        &mut self,
        kw: &[Kw<'_>],
        root: bool,
        loc: impl FnOnce() -> Loc,
    ) -> Result<Option<delivery::Binding>> {
        let key = if root { "subckt" } else { "inst" };
        let mut bytes = vec![];
        let bad =
            || if root { bad_binding() } else { error(codes::E13_4, "invalid correspondence") };
        let target = self.opt(get(kw, key)).map(|i| self.dv(i)).transpose().map_err(|_| bad())?;
        let mut has_missing = false;
        let target = match target.as_deref() {
            Some(Domain::Net(net)) => {
                if root && net.kind() != "subckt"
                    || !root && (!net.binding || !matches!(net.kind(), "subckt" | "device"))
                {
                    return Err(bad_binding());
                }
                if net.is_missing() {
                    has_missing = true;
                }
                part(&mut bytes, &net.identity()?)?;
                Some(net)
            }
            Some(_) => return Err(bad()),
            None => None,
        };
        for name in ["netmap", "devmap"] {
            let Some(id) = self.opt(get(kw, name)) else { continue };
            if root && target.is_none() {
                return Err(bad_binding());
            }
            let mut entries = BTreeMap::new();
            let mut indexed = vec![];
            for &(k, v) in self.dict(id).map_err(|_| bad())? {
                if let Some(pair) = self.data(k).tuple_slice()
                    && !root
                    && name == "netmap"
                {
                    let &[x, y] = pair else { return Err(bad()) };
                    let (c, r) = (
                        self.narrow::<u16>(x).map_err(|_| bad())?,
                        self.narrow::<u16>(y).map_err(|_| bad())?,
                    );
                    if c >= self.array_count(get(kw, "cols").ok_or_else(bad)?)?
                        || r >= self.array_count(get(kw, "rows").ok_or_else(bad)?)?
                    {
                        return Err(bad());
                    }
                    indexed.push(((c, r), v));
                    continue;
                }
                let local = self.string(k).map_err(|_| bad())?;
                if local.is_empty() {
                    return Err(bad());
                }
                let value = match self.data(v) {
                    Data::Str(s) if !s.is_empty() => {
                        if let Some(t) = target
                            && !t.is_missing()
                            && ((root && !t.has_target(s, name == "devmap")?)
                                || (!root && name == "netmap" && !t.agrees(local, s)?))
                        {
                            return Err(bad());
                        }
                        s.as_bytes().to_vec()
                    }
                    Data::Domain(view) if name == "devmap" => {
                        let Domain::Net(net) = view.as_ref() else { return Err(bad()) };
                        if net.is_missing() {
                            has_missing = true;
                        }
                        if !net.binding
                            || net.kind() != "device"
                            || (root
                                && !has_missing
                                && !target.ok_or_else(bad_binding)?.parent_of(net)?)
                        {
                            return Err(bad_binding());
                        }
                        net.identity()?
                    }
                    _ => return Err(bad()),
                };
                entries.insert(local.to_owned(), value);
            }
            part(&mut bytes, name.as_bytes())?;
            for (k, v) in &entries {
                part(&mut bytes, k.as_bytes())?;
                part(&mut bytes, v)?
            }
            indexed.sort_by_key(|p| p.0);
            for ((c, r), v) in indexed {
                let mut pairs = self.named(v).map_err(|_| bad())?;
                pairs.sort_by(|p, q| p.0.cmp(&q.0));
                part(&mut bytes, &c.to_le_bytes())?;
                part(&mut bytes, &r.to_le_bytes())?;
                for (k, val) in pairs {
                    let s = self.string(val).map_err(|_| bad())?;
                    if k.is_empty()
                        || s.is_empty()
                        || entries.get(&k).is_some_and(|x| x != s.as_bytes())
                        || matches!(target, Some(t) if !t.is_missing() && !t.agrees(&k, s)?)
                    {
                        return Err(bad());
                    }
                    part(&mut bytes, k.as_bytes())?;
                    part(&mut bytes, s.as_bytes())?
                }
            }
        }
        if bytes.is_empty() || has_missing {
            if has_missing && root {
                let root_idx = self.run.job.roots.len();
                self.run.job.missing_binding_roots.insert(root_idx);
            }
            return Ok(None);
        }
        let hcell = match target {
            Some(t) if t.kind() == "subckt" => Some((t.subckt()?, loc())),
            _ => None,
        };
        let row = self.capture_binding(kw, root)?;
        delivery::charge(&mut self.run.budget, &row)?;
        self.run.budget.reserve(bytes.len() as u64)?;
        Ok(Some(delivery::Binding { key: bytes.into(), row, hcell }))
    }
    pub(super) fn record_place_site(&mut self, span: Span) -> Result<()> {
        let site_key = (self.program.module_id, self.anchor.unwrap_or(span));
        if self.run.job.light_trace {
            let new_run = {
                let active = self.run.job.active.last_mut().ok_or_else(phase)?;
                active.light_sites_len =
                    active.light_sites_len.checked_add(1).ok_or_else(|| limit("steps"))?;
                if let Some(last) = active.light_sites.last_mut()
                    && last.0 == site_key
                {
                    last.1 = active.light_sites_len;
                    false
                } else {
                    active.light_sites.try_reserve(1).map_err(|_| limit("memory"))?;
                    active.light_sites.push((site_key, active.light_sites_len));
                    true
                }
            };
            if new_run {
                self.run.budget.reserve(16)?;
            }
            return Ok(());
        }
        let program = self.program;
        let anchor = self.anchor;
        let (stack_unique_len, stack_new_run, site_new_unique, site_new_run) = {
            let job = &mut self.run.job;
            let active = job.active.last_mut().ok_or_else(phase)?;
            let (stack_unique_len, stack_new_run) = if job.recording {
                let frames = job.frames.get(active.marks.frame_start..).ok_or_else(phase)?;
                active.marks.stacks.push_frames(frames.iter().filter_map(|f| f.loc.as_ref()))?
            } else {
                (0, false)
            };
            let (site_new_unique, site_new_run) = active.sites.push_lazy(site_key, || {
                let eff = anchor.unwrap_or(span);
                let source = program.cst.source();
                let text = std::str::from_utf8(source.bytes()).expect("checked UTF-8");
                TextLoc::of(program.path().clone(), text, &program.lines, eff).into()
            })?;
            (stack_unique_len, stack_new_run, site_new_unique, site_new_run)
        };
        if stack_unique_len > 0 {
            self.run.budget.reserve(
                (stack_unique_len as u64).checked_mul(96).ok_or_else(|| limit("memory"))?,
            )?;
        }
        if stack_new_run {
            self.run.budget.reserve(16)?;
        }
        if site_new_unique {
            self.run.budget.reserve(128)?;
        }
        if site_new_run {
            self.run.budget.reserve(16)?;
        }
        Ok(())
    }
    pub(super) fn place(&mut self, id: Id, kw: &[Kw<'_>], span: Span, discard: bool) -> Result<Id> {
        let obj = self.dv(id)?;
        let k = |name| get(kw, name);
        if k("subckt").is_some() {
            return Err(bad_place());
        }
        for (name, _) in kw {
            if !matches!(
                name.as_ref(),
                "layer"
                    | "x"
                    | "y"
                    | "orient"
                    | "props"
                    | "net"
                    | "cols"
                    | "rows"
                    | "col_step"
                    | "row_step"
                    | "reflect"
                    | "abs_mag"
                    | "abs_angle"
                    | "mag"
                    | "angle"
                    | "inst"
                    | "netmap"
                    | "devmap"
                    | "plex"
                    | "elflags"
                    | "flatten"
                    | "render_pin"
            ) {
                return Err(signature());
            }
        }
        if k("render_pin").is_some() && !matches!(obj.as_ref(), Domain::Pin(_)) {
            return Err(signature());
        }
        if self.run.job.query.is_some() {
            self.capture_place(id, kw)?;
        }
        self.record_place_site(span)?;
        let program = self.program;
        let anchor = self.anchor;
        match obj.as_ref() {
            Domain::Shape(s) => {
                if kw.iter().any(|(k, _)| {
                    !matches!(k.as_ref(), "layer" | "x" | "y" | "orient" | "props" | "net")
                }) {
                    return Err(bad_place());
                }
                let layer = self.layer(k("layer").ok_or_else(signature)?)?;
                let t = Transform::new(
                    self.orient(k("orient"))?,
                    self.scalar(k("x"))?,
                    self.scalar(k("y"))?,
                );
                let s = s.transformed(&mut self.run.job.geom, &t)?;
                let net = self
                    .opt(k("net"))
                    .map(|i| self.string(i).map(str::to_owned))
                    .transpose()
                    .map_err(|_| error(codes::E13_1, "invalid net"))?;
                let fields =
                    self.record_fields(None, None, k("props")).map_err(placement_fields)?;
                let needs_mark_shape = !self.run.job.light_trace
                    && (layer.kind() == l::LayerKind::Negative
                        || layer.kind() == l::LayerKind::Special
                        || net.is_some()
                        || matches!(s, Shape::Polygon(_) | Shape::Path(_) | Shape::Record(_)));
                if needs_mark_shape {
                    self.run.budget.reserve(256)?;
                    let ac = self.run.job.active.last_mut().ok_or_else(phase)?;
                    let seq = ac.builder.as_ref().ok_or_else(phase)?.next_sequence();
                    ac.marks.shapes.insert(
                        l::PlacementId { place_seq: seq, flatten_copy: None, member: None },
                        s.clone(),
                    );
                }
                let (cell, ctx) = self.active_builder()?;
                cell.place_with_fields(ctx, layer, s, net, fields)?;
            }
            Domain::Structure(s, occurrence) => {
                if k("net").is_some() || k("layer").is_some() {
                    return Err(bad_place());
                }
                let origin = Point::new(self.scalar(k("x"))?, self.scalar(k("y"))?);
                let native = ["abs_mag", "abs_angle", "reflect", "mag", "angle"]
                    .iter()
                    .any(|name| k(name).is_some());
                if native && self.opt(k("orient")).is_some() {
                    return Err(bad_place());
                }
                let pose = if native {
                    l::Pose {
                        origin,
                        reflect: self.flag(k("reflect"))?,
                        abs_mag: self.flag(k("abs_mag"))?,
                        abs_angle: self.flag(k("abs_angle"))?,
                        angle: self.optional_number(k("angle"))?,
                        mag: self.optional_number(k("mag"))?,
                        ..Default::default()
                    }
                } else {
                    l::Pose::new(self.orient(k("orient"))?, origin)
                };
                if self.flag(k("flatten"))? {
                    if [
                        "cols", "rows", "col_step", "row_step", "elflags", "plex", "props", "inst",
                        "netmap", "devmap",
                    ]
                    .iter()
                    .any(|n| self.opt(k(n)).is_some())
                    {
                        return Err(bad_place());
                    }
                    self.track_read(&obj, laylark_record::graph::ReadKind::Flatten)?;
                    let job = &mut self.run.job;
                    let mut load = |h| load_page(&job.pages, &job.blobs, h);
                    let ac = job
                        .active
                        .last_mut()
                        .and_then(|ac| ac.builder.as_deref_mut())
                        .ok_or_else(phase)?;
                    let seq = ac.flatten_arc(
                        &mut l::ReadContext::new(&mut job.geom, &mut load),
                        s.clone(),
                        &pose,
                    )?;
                    let t = laylark_geom::Transform::new(
                        pose.orient().ok_or_else(bad_place)?,
                        pose.origin.x,
                        pose.origin.y,
                    );
                    job.active
                        .last_mut()
                        .ok_or_else(phase)?
                        .marks
                        .donors
                        .insert(seq, (*occurrence, t));
                } else {
                    let array =
                        match ["cols", "rows", "col_step", "row_step"].map(|n| self.opt(k(n))) {
                            [None, None, None, None] => None,
                            [Some(c), Some(r), Some(x), Some(y)] => Some(l::Array {
                                cols: self.array_count(c)?,
                                rows: self.array_count(r)?,
                                col_step: self.point(x)?,
                                row_step: self.point(y)?,
                            }),
                            _ => return Err(bad_place()),
                        };
                    let fields = self
                        .record_fields(k("elflags"), k("plex"), k("props"))
                        .map_err(placement_fields)?;
                    let binding = self.binding(kw, false, || {
                        let eff = anchor.unwrap_or(span);
                        let source = program.cst.source();
                        let text = std::str::from_utf8(source.bytes()).expect("checked UTF-8");
                        TextLoc::of(program.path().clone(), text, &program.lines, eff).into()
                    })?;
                    let spec = l::Reference {
                        pose,
                        array,
                        fields,
                        correspondence: binding.as_ref().map(|b| b.key.clone()),
                        occurrence: Some(*occurrence),
                    };
                    let (cell, ctx) = self.active_builder()?;
                    let handle = cell.place_ref(ctx, s.clone(), spec)?;
                    if let Some(binding) = binding {
                        let active = self.run.job.active.last_mut().ok_or_else(phase)?;
                        active.marks.bindings.insert(handle.id(), binding);
                    }
                    if discard {
                        return self.alloc(Data::None);
                    }
                    return self.domain(Domain::Placement(Box::new(handle)));
                }
            }
            Domain::Pin(pin) => {
                if kw.iter().any(|(k, _)| k != "render_pin") {
                    return Err(bad_place());
                }
                let should_render = match k("render_pin") {
                    None => true,
                    Some(v) => match self.data(v) {
                        Data::Bool(b) => *b,
                        _ => return Err(invalid()),
                    },
                };
                if should_render {
                    self.render_pin((**pin).clone(), id, span)?
                } else {
                    self.register_unrendered_pin((**pin).clone())?
                }
            }
            _ => return Err(invalid()),
        }
        self.alloc(Data::None)
    }

    // W11 keeps the transaction open while the language renderer calls
    // back into this same builder and the job's one geometry context.
    fn render_pin(&mut self, pin: Pin, id: Id, span: Span) -> Result<()> {
        let tech = self.run.job.bound.ok_or_else(phase)?;
        let render = self.class_read(tech, "render_pin")?;
        self.with_roots(|vm| {
            vm.root_temp(render);
            vm.root_temp(id);
            vm.with_pin_fence(|vm| {
                let ac = vm.run.job.active.last_mut().ok_or_else(phase)?;
                if ac.rendering {
                    return Err(bad_pin());
                }
                ac.rendering = true;
                let mut cell = ac.builder.take().ok_or_else(phase)?;
                let mut ctx = std::mem::take(&mut vm.run.job.geom);
                let result = cell.place_pin::<EvalError>(&mut ctx, pin, |_, pending, geom| {
                    let grid = vm.run.job.grid.clone().ok_or_else(phase)?;
                    let stub = l::CellInfo {
                        name: String::new(),
                        cell_source: None,
                        check_flatten: false,
                    };
                    let mut holder = Box::new(l::CellBuilder::new(stub, grid, Default::default()));
                    std::mem::swap(pending, &mut holder);
                    vm.run.job.active.last_mut().ok_or_else(phase)?.builder = Some(holder);
                    std::mem::swap(geom, &mut vm.run.job.geom);
                    let result = vm.callback(render, id, span);
                    std::mem::swap(geom, &mut vm.run.job.geom);
                    std::mem::swap(pending, builder(&mut vm.run.job)?);
                    result.map(|_| ())
                });
                vm.run.job.geom = ctx;
                let ac = vm.run.job.active.last_mut().ok_or_else(phase)?;
                ac.builder = Some(cell);
                ac.rendering = false;
                result?;
                Ok(())
            })
        })
    }
    fn register_unrendered_pin(&mut self, pin: Pin) -> Result<()> {
        let ac = self.run.job.active.last_mut().ok_or_else(phase)?;
        if ac.rendering {
            return Err(bad_pin());
        }
        let cell = ac.builder.as_mut().ok_or_else(phase)?;
        let seq = cell.place_pin::<EvalError>(&mut self.run.job.geom, pin, |_, _, _| Ok(()))?;
        if !self.run.job.light_trace {
            self.run.job.active.last_mut().ok_or_else(phase)?.marks.unrendered_pins.insert(seq);
        }
        Ok(())
    }
    fn pin(&mut self, a: &[Id], kw: &[Kw<'_>]) -> Result<Id> {
        let [name, layer, shape, label, direction, usage, from] = bind(
            ["name", "layer?", "shape?", "label_pos?", "direction?", "use?", "from_pin?"],
            1,
            a,
            kw,
        )?;
        let src = self.opt(from).map(|i| self.dv(i)).transpose().map_err(|_| bad_pin())?;
        let src = match src.as_deref() {
            None => None,
            Some(Domain::Pin(p)) => Some(p.as_ref()),
            _ => return Err(bad_pin()),
        };
        let name = self.string(name.ok_or_else(signature)?).map_err(|_| bad_pin())?.to_owned();
        let layer = self
            .opt(layer)
            .map(|i| self.layer(i))
            .transpose()
            .map_err(|_| bad_pin())?
            .or_else(|| src.map(|p| p.layer().clone()))
            .ok_or_else(bad_pin)?;
        let shape = self
            .opt(shape)
            .map(|i| self.shape(i))
            .transpose()
            .map_err(|_| bad_pin())?
            .or_else(|| src.and_then(|p| p.shape().cloned()));
        let pos = self
            .opt(label)
            .map(|i| self.point(i))
            .transpose()
            .map_err(|_| bad_pin())?
            .or_else(|| src.and_then(|p| p.label_pos().cloned()));
        let field = |v| self.opt(v).map(|i| self.string(i)).transpose().map_err(|_| bad_pin());
        let direction = match field(direction)? {
            None => src.and_then(Pin::direction),
            Some("input") => Some(Direction::Input),
            Some("output") => Some(Direction::Output),
            Some("inout") => Some(Direction::Inout),
            Some("tristate") => Some(Direction::Tristate),
            Some("feedthru") => Some(Direction::Feedthru),
            _ => return Err(bad_pin()),
        };
        let usage = match field(usage)? {
            None => src.and_then(Pin::pin_use),
            Some("signal") => Some(PinUse::Signal),
            Some("ground") => Some(PinUse::Ground),
            Some("power") => Some(PinUse::Power),
            Some("clock") => Some(PinUse::Clock),
            Some("analog") => Some(PinUse::Analog),
            _ => return Err(bad_pin()),
        };
        let pin = Pin::new(&mut self.run.job.geom, name, layer, shape, pos, direction, usage)?;
        self.domain(Domain::Pin(Box::new(pin)))
    }

    fn check_device_params(&self, id: Id) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![id];
        while let Some(i) = pending.pop() {
            if !seen.insert(i) {
                continue;
            }
            match self.data(i) {
                Data::Function(_) | Data::Method(..) | Data::Builtin(_) | Data::Bound(_) => {
                    return Err(device_error());
                }
                Data::Pair(xs) => pending.extend(xs),
                Data::Tuple(xs) | Data::List(xs) | Data::Set(xs) => pending.extend(xs),
                Data::Dict(xs) => {
                    for &(k, v) in xs {
                        pending.extend([k, v])
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn device(&mut self, a: &[Id], kw: &[Kw<'_>], span: Span) -> Result<()> {
        let slots = bind(
            ["name", "cls", "region?", "terminals?", "body?", "params?", "netlist_dev?"],
            7,
            a,
            kw,
        )?;
        let text = |v| {
            self.string(v)
                .ok()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(device_error)
        };
        let name = text(slots[0].ok_or_else(signature)?)?;
        text(slots[1].ok_or_else(signature)?)?;
        if let Some(i) = self.opt(slots[2])
            && !matches!(self.data(i).kind(), "box" | "region" | "polygon")
        {
            return Err(device_error());
        }
        if let Some(i) = self.opt(slots[3]) {
            for &(k, v) in self.dict(i).map_err(|_| device_error())? {
                let role = text(k)?;
                let net = text(v)?;
                if role == "b"
                    && let Some(body) = self.opt(slots[4])
                    && text(body)? != net
                {
                    return Err(device_error());
                }
            }
        }
        if let Some(i) = self.opt(slots[4]) {
            text(i)?;
        }
        if let Some(i) = self.opt(slots[5]) {
            self.dict(i).map_err(|_| device_error())?;
            self.check_device_params(i)?;
        }
        if let Some(v) = self.opt(slots[6]) {
            let values = match self.data(v) {
                Data::List(xs) => xs.as_slice(),
                _ => std::slice::from_ref(&v),
            };
            if values.is_empty() {
                return Err(device_error());
            }
            for &i in values {
                match self.data(i) {
                    Data::Str(s) if !s.is_empty() => {}
                    Data::Domain(d) if matches!(d.as_ref(),Domain::Net(n) if n.kind()=="device"&&n.binding) =>
                        {}
                    Data::Domain(d) if matches!(d.as_ref(), Domain::Net(_)) => {
                        return Err(bad_binding());
                    }
                    _ => return Err(device_error()),
                }
            }
        }
        self.capture_device(slots, span)?;
        let mut data = b"device".to_vec();
        for item in slots {
            if let Some(i) = self.opt(item) {
                if let Data::Domain(v) = self.data(i)
                    && let Domain::Net(n) = v.as_ref()
                {
                    if !n.binding || n.kind() != "device" {
                        return Err(bad_binding());
                    }
                    part(&mut data, &n.identity()?)?;
                } else {
                    part(&mut data, self.display(i, true)?.as_bytes())?
                }
            } else {
                part(&mut data, b"")?
            }
        }
        if !self.run.job.active.last_mut().ok_or_else(phase)?.devices.insert(name) {
            return Err(device_error());
        }
        builder(&mut self.run.job)?.annotate(data.into())?;
        Ok(())
    }
    pub(super) fn cut_warning(&mut self, code: &'static str, seq: u64) -> Result<()> {
        let code = laylark_diag::OtherCode::new(code)
            .map_err(|_| EvalError::Internal("cut warning code"))?;
        let mut d = laylark_diag::Diagnostic::warning(code, "placement affected by negative layer")
            .with_extra("place_seq", &Num::from(seq));
        d.loc = usize::try_from(seq).ok().and_then(|i| self.active_site_loc(i));
        self.warn(d);
        Ok(())
    }
    fn readback(
        &mut self,
        receiver: Option<&Domain>,
        n: &str,
        a: &[Id],
        kw: &[Kw<'_>],
    ) -> Result<Id> {
        let [layer, window] = bind(["layer", "window?"], 2, a, kw)?;
        if self.run.job.defaults != 0 || (receiver.is_none() && self.run.job.active.is_empty()) {
            return Err(phase());
        }
        let layer = self
            .layer(layer.ok_or_else(signature)?)
            .map_err(|_| error(codes::E9_4, "invalid readback layer"))?;
        if let Some(target) = receiver
            && self.run.job.recording
        {
            let layers =
                layer.physical().map(|(l, d)| laylark_record::Layer(l, d)).into_iter().collect();
            self.track_read(target, laylark_record::graph::ReadKind::Geometry(layers))?;
        }
        let bad = || error(codes::E9_3, "invalid window");
        let window = self.opt(window).map(|i| self.shape(i)).transpose().map_err(|_| bad())?;
        let window = match &window {
            None => l::Window::All,
            Some(Shape::Box(b)) => l::Window::Box(b),
            Some(Shape::Region(r)) => l::Window::Region(r),
            _ => return Err(bad()),
        };
        let job = &mut self.run.job;
        let mut load = |h| load_page(&job.pages, &job.blobs, h);
        let mut ctx = l::ReadContext::new(&mut job.geom, &mut load);
        let target: &dyn Readback = match receiver {
            Some(Domain::Structure(s, _)) => s.as_ref(),
            Some(Domain::Placement(p)) => p.as_ref(),
            None => job.active.last().and_then(|ac| ac.builder.as_deref()).ok_or_else(phase)?,
            _ => return Err(invalid()),
        };
        if n == "region" {
            let r = target.region(&mut ctx, &layer, window)?;
            return self.shape_value(Shape::Region(r));
        }
        let labels = target.texts(&mut ctx, &layer, window)?;
        let mut out = vec![];
        for label in labels {
            let pos = self.point_value(&label.position)?;
            let value = self.alloc(if let Some(s) = label.utf8() {
                Data::Str(s.into())
            } else {
                Data::Bytes(label.text)
            })?;
            out.push(self.alloc(Data::pair(pos, value))?)
        }
        self.alloc(Data::List(out))
    }
}
