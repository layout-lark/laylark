use super::*;
use std::fmt::Write;

fn transforms(
    text: &mut String,
    reflect: bool,
    am: bool,
    aa: bool,
    mag: Option<&Num>,
    angle: Option<&Num>,
) {
    for (bit, flag) in [(reflect, "reflect"), (am, "abs_mag"), (aa, "abs_angle")] {
        if bit {
            text.push_str(&format!(", {flag}=True"))
        }
    }
    if let Some(m) = mag {
        text.push_str(&format!(", mag={m}"))
    }
    if let Some(a) = angle {
        text.push_str(&format!(", angle={a}"))
    }
}
fn point(p: &Point) -> String {
    format!("({}, {})", p.x, p.y)
}
fn points(v: &[Point]) -> String {
    format!("[{}]", v.iter().map(point).collect::<Vec<_>>().join(", "))
}
fn incomparable() -> EvalError {
    error(codes::E2_5, "not comparable")
}
fn shape_eq(ctx: &mut g::GeomContext, a: &Shape, b: &Shape) -> Result<bool> {
    Ok(match (a, b) {
        (Shape::Box(x), Shape::Box(y)) => x == y,
        (Shape::Text(x), Shape::Text(y)) => x == y,
        (Shape::Path(x), Shape::Path(y)) => x == y,
        (Shape::Polygon(x), Shape::Polygon(y)) => x == y,
        (Shape::Record(x), Shape::Record(y)) => x == y,
        (Shape::Region(x), Shape::Region(y)) => x.xor(ctx, y)?.is_empty(ctx)?,
        _ => false,
    })
}
impl Engine<'_, '_> {
    pub(in crate::engine) fn frozen_dict(&mut self, pairs: Vec<(Id, Id)>) -> Result<Id> {
        let id = self.alloc(Data::Dict(pairs))?;
        self.run.objects[id].frozen = true;
        Ok(id)
    }
    pub(in crate::engine) fn domain_equal(
        &mut self,
        a: Arc<Domain>,
        b: Arc<Domain>,
    ) -> Result<bool> {
        use Domain::*;
        Ok(match (a.as_ref(), b.as_ref()) {
            (Shape(x), Shape(y)) => shape_eq(&mut self.run.job.geom, x, y)?,
            (Layer(x), Layer(y)) => x == y,
            (Rule(k, x), Rule(l, y)) => k == l && x == y,
            (Derived(x), Derived(y)) => x == y,
            (Map(x), Map(y)) => x == y,
            (Pin(x), Pin(y)) => {
                x.name() == y.name()
                    && x.layer() == y.layer()
                    && x.label_pos() == y.label_pos()
                    && x.direction() == y.direction()
                    && x.pin_use() == y.pin_use()
                    && match (x.shape(), y.shape()) {
                        (None, None) => true,
                        (Some(l), Some(r)) => shape_eq(&mut self.run.job.geom, l, r)?,
                        _ => false,
                    }
            }
            (Tech(..) | Net(_) | Structure(..) | Placement(_), _)
            | (_, Tech(..) | Net(_) | Structure(..) | Placement(_)) => return Err(incomparable()),
            _ => false,
        })
    }
    fn shape_text(&mut self, s: &Shape) -> Result<String> {
        Ok(match s {
            Shape::Box(b) => format!("box({}, {})", point(b.lower_left()), point(b.upper_right())),
            Shape::Polygon(p) => {
                let mut pts = p.points().to_vec();
                if let Some(first) = pts.first()
                    && pts.last() == Some(first)
                {
                    pts.push(first.clone())
                }
                format!("polygon({})", points(&pts))
            }
            Shape::Path(p) => {
                let f = p.fields();
                let pt = f.pathtype.ok_or_else(invalid)? as i32;
                let tail = if pt == 4 {
                    format!(
                        ", bgnext={}, endext={}",
                        f.bgnext.as_ref().ok_or_else(invalid)?,
                        f.endext.as_ref().ok_or_else(invalid)?
                    )
                } else {
                    String::new()
                };
                format!(
                    "path({}, width={}, pathtype={pt}{tail})",
                    points(p.points()),
                    f.width.as_ref().ok_or_else(invalid)?
                )
            }
            Shape::Text(t) => {
                let id = self.alloc(Data::Str(t.text().into()))?;
                let mut out = format!("text({}, {}", point(t.position()), self.display(id, true)?);
                if let Some(h) = t.height() {
                    write!(out, ", height={h}").expect("writing to a string");
                }
                if let Some(a) = t.angle() {
                    write!(out, ", angle={a}").expect("writing to a string");
                }
                if let Some(al) = t.align() {
                    write!(out, ", align=\"{}\"", al.as_str()).expect("writing to a string");
                }
                if t.reflect() {
                    out.push_str(", reflect=True");
                }
                out.push(')');
                out
            }
            Shape::Region(r) => {
                let c = r.contours(&mut self.run.job.geom)?;
                let items = c
                    .components()
                    .map(|c| {
                        format!(
                            "({}, [{}])",
                            points(c.outer),
                            c.holes().map(points).collect::<Vec<_>>().join(", ")
                        )
                    })
                    .collect::<Vec<_>>();
                format!("region([{}])", items.join(", "))
            }
            Shape::Record(r) => self.record_text(r)?,
            _ => return Err(invalid()),
        })
    }
    fn field_text(&mut self, body: &mut String, f: &g::RecordFields) -> Result<()> {
        if let Some(x) = f.elflags() {
            body.push_str(&format!(", elflags={x}"))
        }
        if let Some(x) = f.plex() {
            body.push_str(&format!(", plex={x}"))
        }
        if let Some(props) = f.props() {
            let mut pairs = vec![];
            for (k, v) in props.as_slice() {
                let id =
                    self.alloc(v.as_text().map_or_else(
                        || Data::Bytes(v.as_bytes().to_vec()),
                        |s| Data::Str(s.into()),
                    ))?;
                pairs.push(format!("({k}, {})", self.display(id, true)?));
            }
            body.push_str(&format!(", props=[{}]", pairs.join(", ")))
        }
        Ok(())
    }
    fn record_text(&mut self, r: &g::RecordShape) -> Result<String> {
        let kind = match r.xy_kind() {
            Some(g::XyKind::Box) => "box",
            Some(g::XyKind::Node) => "node",
            Some(g::XyKind::Boundary) => "boundary",
            Some(g::XyKind::Path(_)) => "path",
            None => "text",
        };
        let mut body = if let Some((v, _)) = r.text() {
            let id = self.alloc(
                v.as_text()
                    .map_or_else(|| Data::Bytes(v.as_bytes().into()), |s| Data::Str(s.into())),
            )?;
            format!("{}, {}", point(&r.points()[0]), self.display(id, true)?)
        } else {
            points(r.points())
        };
        if let Some(g::XyKind::Path(p)) = r.xy_kind() {
            if let Some(x) = &p.width {
                body.push_str(&format!(", width={x}"))
            }
            if let Some(x) = p.pathtype {
                body.push_str(&format!(", pathtype={}", x as i32))
            }
            if let Some(x) = &p.bgnext {
                body.push_str(&format!(", bgnext={x}"))
            }
            if let Some(x) = &p.endext {
                body.push_str(&format!(", endext={x}"))
            }
        }
        if let Some((_, t)) = r.text() {
            if let Some(p) = t.presentation {
                body.push_str(&format!(", presentation={p}"))
            }
            if let Some(p) = t.pathtype {
                body.push_str(&format!(", pathtype={}", p as i32))
            }
            if let Some(w) = &t.width {
                body.push_str(&format!(", width={w}"))
            }
            transforms(
                &mut body,
                t.reflect,
                t.abs_mag,
                t.abs_angle,
                t.mag.as_ref(),
                t.angle.as_ref(),
            );
        }
        self.field_text(&mut body, r.fields())?;
        Ok(format!("{kind}_rec({body})"))
    }
    pub(in crate::engine) fn domain_text(&mut self, d: Arc<Domain>, repr: bool) -> Result<String> {
        Ok(match d.as_ref() {
            Domain::Access(..) => return Err(EvalError::Internal("unresolved interface entry")),
            Domain::Sel => "<sel>".into(),
            Domain::Selection(..) => "<selection>".into(),
            Domain::Rule(k, _) => format!("<{k}>"),
            Domain::Derived(_) => "<derived_layer>".into(),
            Domain::Layer(l) => l.to_string(),
            Domain::Net(_) => "<netlist_view>".into(),
            Domain::Tech(id, _) => format!("<tech {}>", self.class(*id).name),
            Domain::Map(m) => format!(
                "layer_map({{{}}})",
                m.iter()
                    .map(|((l, d), v)| format!(
                        "({l}, {d}): {}",
                        v.as_ref().map_or_else(|| "None".into(), ToString::to_string)
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Domain::Shape(s) => self.shape_text(s)?,
            Domain::Structure(s, _) => {
                if repr {
                    let name = self.alloc(Data::Str(s.info().name.clone()))?;
                    format!("structure({})", self.display(name, true)?)
                } else {
                    s.info().name.clone()
                }
            }
            Domain::Placement(p) => {
                let spec = p.reference();
                let name = self.alloc(Data::Str(p.target().info().name.clone()))?;
                let mut v = self.display(name, true)?;
                if let Some(a) = &spec.array {
                    for pt in a.native_points(p.pos()) {
                        v.push_str(&format!(", {}", point(&pt)))
                    }
                    v.push_str(&format!(", {}, {}", a.cols, a.rows))
                } else {
                    v.push_str(&format!(", {}", point(p.pos())))
                }
                if let Some(o) = spec.pose.orient() {
                    v.push_str(&format!(", \"{o:?}\""))
                } else {
                    let p = &spec.pose;
                    transforms(
                        &mut v,
                        p.reflect,
                        p.abs_mag,
                        p.abs_angle,
                        p.mag.as_ref(),
                        p.angle.as_ref(),
                    )
                }
                self.field_text(&mut v, &spec.fields)?;
                format!("{}({v})", if spec.array.is_some() { "aref" } else { "placement" })
            }
            Domain::Pin(p) => {
                let name = self.alloc(Data::Str(p.name().into()))?;
                let mut out = format!("pin({}, layer={}", self.display(name, true)?, p.layer());
                for k in ["shape", "label_pos", "direction", "use"] {
                    let value = self.pin_attr(p, k)?;
                    if !matches!(self.data(value), Data::None) {
                        write!(out, ", {k}={}", self.display(value, true)?)
                            .map_err(|_| invalid())?
                    }
                }
                out.push(')');
                out
            }
        })
    }
    fn pin_attr(&mut self, p: &Pin, n: &str) -> Result<Id> {
        let data = match n {
            "name" => Data::Str(p.name().into()),
            "layer" => return self.domain(Domain::Layer(p.layer().clone())),
            "shape" => {
                if let Some(s) = p.shape() {
                    return self.shape_value(s.clone());
                } else {
                    Data::None
                }
            }
            "label_pos" => {
                if let Some(pos) = p.label_pos() {
                    return self.point_value(pos);
                } else {
                    Data::None
                }
            }
            "direction" => {
                p.direction().map_or(Data::None, |d| Data::Str(format!("{d:?}").to_lowercase()))
            }
            "use" => p.pin_use().map_or(Data::None, |d| Data::Str(format!("{d:?}").to_lowercase())),
            _ => return Err(missing()),
        };
        self.alloc(data)
    }
    pub(in crate::engine) fn materialize_interface_entry(
        &mut self,
        parent: &Domain,
        name: &str,
        pins: bool,
    ) -> Result<Data> {
        if pins {
            let items = match parent {
                Domain::Placement(p) => p.pins(&mut self.run.job.geom, name)?,
                Domain::Structure(s, _) => s.pins(name).ok_or_else(bounds)?.to_vec(),
                _ => return Err(invalid()),
            };
            let ids = items
                .into_iter()
                .map(|p| self.domain(Domain::Pin(Box::new(p))))
                .collect::<Result<Vec<_>>>()?;
            Ok(Data::tuple_from_vec(ids))
        } else {
            let anchor = match parent {
                Domain::Placement(p) => p.anchor(&mut self.run.job.geom, name)?,
                Domain::Structure(s, _) => s.anchor(name).ok_or_else(bounds)?.clone(),
                _ => return Err(invalid()),
            };
            Ok(match anchor {
                Anchor::Shape(s) => Data::Domain(Arc::new(Domain::Shape(s))),
                Anchor::Point(p) => {
                    let x = self.alloc(Data::Num(p.x))?;
                    let y = self.alloc(Data::Num(p.y))?;
                    Data::pair(x, y)
                }
            })
        }
    }
    // A nonorthogonal placement can have both exact and irrational
    // entries. Merely enumerating its keys must not project any value.
    pub(in crate::engine) fn resolve_entry(&mut self, id: Id) -> Result<Id> {
        let Data::Domain(d) = self.data(id) else { return Ok(id) };
        let Domain::Access(owner, name, pins) = d.as_ref() else { return Ok(id) };
        let owner = *owner;
        let name = name.clone();
        let pins = *pins;
        self.with_roots(|vm| {
            vm.root_temp(id);
            vm.root_temp(owner);
            vm.with_pin_fence(|vm| {
                let parent = vm.dv(owner)?;
                let value = vm.materialize_interface_entry(parent.as_ref(), &name, pins)?;
                vm.set_object_data(id, value)?;
                Ok(id)
            })
        })
    }
    fn interface(&mut self, owner: Id, cell: &l::FrozenCell, pins: bool) -> Result<Id> {
        let names = if pins {
            cell.pin_names().collect::<Vec<_>>()
        } else {
            cell.anchors().iter().map(|(n, _)| n.as_str()).collect()
        };
        let mut pairs = vec![];
        for name in names {
            let key = self.alloc(Data::Str(name.into()))?;
            let id = self.domain(Domain::Access(owner, name.into(), pins))?;
            self.run.objects[id].frozen = true;
            pairs.push((key, id))
        }
        self.frozen_dict(pairs)
    }
    pub(in crate::engine) fn domain_attr(&mut self, id: Id, d: Arc<Domain>, n: &str) -> Result<Id> {
        if matches!(n, "pins" | "anchors") {
            self.track_read(
                &d,
                if n == "pins" {
                    laylark_record::graph::ReadKind::Pins
                } else {
                    laylark_record::graph::ReadKind::Anchors
                },
            )?;
        }
        match d.as_ref() {
            Domain::Sel if assertions::selector(n).is_some() => {
                self.alloc(Data::Builtin(Arc::from(format!("sel.{n}"))))
            }
            Domain::Derived(_) if matches!(n, "grow" | "shrink") => {
                self.alloc(Data::Method(id, n.into()))
            }
            Domain::Shape(s) => self.geo_attr(id, s, n),
            Domain::Layer(l) if n == "neg" => self.domain(Domain::Layer(l.negative()?)),
            Domain::Net(view) => self.net_attr(id, view, n),
            Domain::Tech(t, declared) => {
                if !declared.is_empty()
                    && !declared.iter().any(|&c| self.class(c).declares(&self.run.objects, n))
                {
                    return Err(error(codes::E18_12, format!("undeclared technology member {n}")));
                }
                let value = self.class_read(*t, n)?;
                if !declared.is_empty() && matches!(self.data(value), Data::Bound(_)) {
                    let gates = declared
                        .iter()
                        .filter(|&&id| {
                            !declared
                                .iter()
                                .any(|&other| other != id && self.class(other).mro.contains(&id))
                        })
                        .filter_map(|&id| self.class(id).contract(&self.run.objects, n))
                        .filter_map(|id| {
                            if let Data::Function(f) = self.data(id) {
                                Some(f.closure.clone())
                            } else {
                                None
                            }
                        })
                        .collect();
                    self.run.job.gates.insert(value, gates);
                }
                Ok(value)
            }
            Domain::Pin(p) => self.pin_attr(p, n),
            Domain::Placement(p) if n == "pos" => self.point_value(p.pos()),
            Domain::Placement(p) if n == "x" || n == "y" => {
                self.alloc(Data::Num(if n == "x" { p.pos().x.clone() } else { p.pos().y.clone() }))
            }
            Domain::Placement(p) if n == "pins" || n == "anchors" => {
                if p.reference().array.is_some() {
                    return Err(error(codes::E13_5, "select an array element"));
                }
                self.interface(id, p.target(), n == "pins")
            }
            Domain::Structure(s, _) if n == "pins" || n == "anchors" => {
                self.interface(id, s, n == "pins")
            }
            Domain::Placement(_) | Domain::Structure(..)
                if matches!(n, "bbox" | "region" | "texts") =>
            {
                self.alloc(Data::Method(id, n.into()))
            }
            Domain::Map(_) if matches!(n, "keys" | "items" | "values") => {
                self.alloc(Data::Method(id, n.into()))
            }
            _ => Err(missing()),
        }
    }
    pub(in crate::engine) fn domain_method(
        &mut self,
        d: Arc<Domain>,
        n: &str,
        a: &[Id],
        kw: &[Kw<'_>],
        span: Span,
    ) -> Result<Id> {
        if n == "bbox" {
            self.track_read(&d, laylark_record::graph::ReadKind::Bounds)?;
        }
        match d.as_ref() {
            Domain::Shape(s) => self.geo_method(s, n, a, kw, span),
            Domain::Net(v) if kw.is_empty() => self.net_method(v, n, a),
            Domain::Structure(..) | Domain::Placement(_) if n != "bbox" => {
                self.readback(Some(&d), n, a, kw)
            }
            Domain::Structure(s, _) => {
                bind([], 0, a, kw)?;
                self.box_value(s.bbox()?.cloned())
            }
            Domain::Placement(p) => {
                bind([], 0, a, kw)?;
                let b = p.bbox(&mut self.run.job.geom)?;
                self.box_value(b)
            }
            Domain::Map(_) => {
                bind([], 0, a, kw)?;
                let mut values = self.domain_items(d.clone())?;
                if n != "keys" {
                    for key in &mut values {
                        let v = self.domain_read(d.clone(), *key)?;
                        *key = if n == "items" { self.alloc(Data::pair(*key, v))? } else { v };
                    }
                }
                self.alloc(Data::List(values))
            }
            _ => Err(signature()),
        }
    }
    pub(in crate::engine) fn domain_len(&self, id: Id) -> Result<usize> {
        match self.dv(id)?.as_ref() {
            Domain::Map(m) => Ok(m.len()),
            Domain::Net(v) if v.kind() == "iterated" => Ok(v.indices()?.len()),
            Domain::Net(v) if v.kind() == "collection" => Ok(v.field_names()?.len()),
            _ => Err(invalid()),
        }
    }
    pub(in crate::engine) fn domain_items(&mut self, d: Arc<Domain>) -> Result<Vec<Id>> {
        match d.as_ref() {
            Domain::Map(m) => m
                .keys()
                .map(|&(l, d)| {
                    let x = self.alloc(Data::Int(Num::from(u32::from(l))))?;
                    let y = self.alloc(Data::Int(Num::from(u32::from(d))))?;
                    self.alloc(Data::pair(x, y))
                })
                .collect(),
            Domain::Net(v) => self.net_items(v),
            _ => Err(invalid()),
        }
    }
    pub(in crate::engine) fn domain_has(&mut self, d: Arc<Domain>, key: Id) -> Result<bool> {
        match d.as_ref() {
            Domain::Map(m) => Ok(self.layer_pair(key).is_ok_and(|pair| m.contains_key(&pair))),
            Domain::Net(v) if v.kind() == "collection" => v.has(self.string(key)?),
            _ => Err(invalid()),
        }
    }
    pub(in crate::engine) fn domain_read(&mut self, d: Arc<Domain>, key: Id) -> Result<Id> {
        match d.as_ref() {
            Domain::Net(v) => self.net_read(v, key),
            Domain::Map(m) => {
                match m.get(&self.layer_pair(key).map_err(|_| bounds())?).ok_or_else(bounds)? {
                    Some(l) => self.domain(Domain::Layer(l.clone())),
                    None => self.alloc(Data::None),
                }
            }
            Domain::Placement(p) => {
                let &[x, y] = self.seq(key)? else { return Err(invalid()) };
                let i = p.member(
                    self.narrow(x).map_err(|_| bounds())?,
                    self.narrow(y).map_err(|_| bounds())?,
                )?;
                self.domain(Domain::Placement(Box::new(i)))
            }
            _ => Err(invalid()),
        }
    }
}
