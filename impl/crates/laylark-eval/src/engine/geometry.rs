use super::*;
use domain::{Mapping, bind};
use g::{GeomContext, Point, Region};
use laylark_geom as g;
use laylark_layout::{Layer, Shape};

fn bad_measure() -> EvalError {
    error(codes::E6_5, "invalid measurement arguments")
}
fn bad_shape() -> EvalError {
    error(codes::E6_3, "invalid geometry")
}
fn bad_record() -> EvalError {
    error(codes::E6_6, "invalid record fields")
}
fn bad_map() -> EvalError {
    error(codes::E12_5, "invalid layer map")
}
fn missing(name: &str) -> EvalError {
    error(codes::E2_11, format!("no attribute {name}"))
}

pub(super) fn region(ctx: &mut GeomContext, s: &Shape) -> Result<Region> {
    Ok(match s {
        Shape::Box(b) => Region::from_box(ctx, b.clone())?,
        Shape::Region(r) => r.clone(),
        Shape::Polygon(p) => Region::from_polygon(ctx, p)?,
        Shape::Path(p) => Region::from_path(ctx, p)?,
        Shape::Record(r) => Region::from_record(ctx, r)?,
        _ => return Err(error(codes::E6_4, "area geometry required")),
    })
}
impl Engine<'_, '_> {
    pub(super) fn point(&self, id: Id) -> Result<Point> {
        let &[x, y] = self.seq(id).map_err(|_| bad_shape())? else { return Err(bad_shape()) };
        Ok(Point::new(
            self.number(x).map_err(|_| bad_shape())?,
            self.number(y).map_err(|_| bad_shape())?,
        ))
    }
    fn pair(&self, id: Id) -> Result<Point> {
        if let Some(n) = self.data(id).number() {
            Ok(Point::new(n.clone(), n.clone()))
        } else {
            self.point(id).map_err(|_| bad_measure())
        }
    }
    pub(super) fn points(&mut self, id: Id) -> Result<Vec<Point>> {
        let n = self.seq(id)?.len();
        self.run.budget.reserve(n as u64 * 96)?;
        let mut points = Vec::new();
        points.try_reserve_exact(n).map_err(|_| limit("memory"))?;
        for &v in self.seq(id)? {
            points.push(self.point(v)?)
        }
        Ok(points)
    }
    pub(super) fn point_value(&mut self, p: &Point) -> Result<Id> {
        let x = self.alloc(Data::Num(p.x.clone()))?;
        let y = self.alloc(Data::Num(p.y.clone()))?;
        self.alloc(Data::pair(x, y))
    }
    fn points_value(&mut self, points: &[Point]) -> Result<Id> {
        let v = points.iter().map(|p| self.point_value(p)).collect::<Result<Vec<_>>>()?;
        self.alloc(Data::tuple_from_vec(v))
    }
    pub(super) fn layer(&self, id: Id) -> Result<Layer> {
        match self.dv(id)?.as_ref() {
            Domain::Layer(l) => Ok(l.clone()),
            _ => {
                Err(invalid_msg(format!("expected Layer, got {}", type_name(self.data(id).kind()))))
            }
        }
    }
    pub(super) fn shape(&self, id: Id) -> Result<Shape> {
        match self.dv(id)?.as_ref() {
            Domain::Shape(s) => Ok(s.clone()),
            _ => {
                Err(invalid_msg(format!("expected Shape, got {}", type_name(self.data(id).kind()))))
            }
        }
    }
    pub(super) fn area_shape(&mut self, id: Id) -> Result<Region> {
        let s = self.shape(id)?;
        if let Shape::Record(r) = &s
            && matches!(r.xy_kind(), Some(g::XyKind::Boundary | g::XyKind::Path(_)))
        {
            return Err(invalid());
        }
        region(&mut self.run.job.geom, &s)
    }
    pub(super) fn shape_value(&mut self, s: Shape) -> Result<Id> {
        self.domain(Domain::Shape(s))
    }
    pub(super) fn box_value(&mut self, b: Option<g::Box2>) -> Result<Id> {
        if let Some(b) = b { self.shape_value(Shape::Box(b)) } else { self.alloc(Data::None) }
    }
    pub(super) fn tagged(&mut self, items: Vec<Id>, ty: Ty) -> Result<Id> {
        let id = self.alloc(Data::List(items))?;
        self.run.objects[id].tag = Some(Arc::new(Ty::Generic("list", Arc::new([ty]))));
        Ok(id)
    }
    pub(super) fn narrow<T: TryFrom<i64>>(&self, id: Id) -> Result<T> {
        self.integer(id)?.to_i64().and_then(|x| T::try_from(x).ok()).ok_or_else(bad_record)
    }
    pub(super) fn mapping(&self, id: Id) -> Result<Mapping> {
        if let Data::Domain(d) = self.data(id)
            && let Domain::Map(m) = d.as_ref()
        {
            return Ok(m.clone());
        }
        let mut m = Mapping::new();
        for &(k, v) in self.dict(id).map_err(|_| bad_map())? {
            let pair = self.layer_pair(k)?;
            let value =
                self.opt(Some(v)).map(|i| self.layer(i)).transpose().map_err(|_| bad_map())?;
            if value.as_ref().is_some_and(|l| l.datatype() < 0) {
                return Err(bad_map());
            }
            m.insert(pair, value);
        }
        Ok(m)
    }
    pub(super) fn layer_pair(&self, id: Id) -> Result<(u16, u16)> {
        let Some(p) = self.data(id).tuple_slice() else { return Err(bad_map()) };
        let &[l, d] = p else { return Err(bad_map()) };
        Ok((self.narrow(l).map_err(|_| bad_map())?, self.narrow(d).map_err(|_| bad_map())?))
    }
    fn record_string(&mut self, id: Id) -> Result<g::RecordString> {
        Ok(match &self.run.objects[id].data {
            Data::Str(s) => {
                self.run.budget.reserve(s.len() as u64)?;
                g::RecordString::utf8(&mut self.run.job.geom, s)?
            }
            Data::Bytes(b) => {
                self.run.budget.reserve(b.len() as u64)?;
                g::RecordString::bytes(&mut self.run.job.geom, b)?
            }
            _ => return Err(bad_record()),
        })
    }
    pub(super) fn record_fields(
        &mut self,
        e: Option<Id>,
        p: Option<Id>,
        props: Option<Id>,
    ) -> Result<g::RecordFields> {
        let props = if let Some(id) = self.opt(props) {
            let n = self.seq(id)?.len();
            self.run.budget.reserve((n as u64).checked_mul(64).ok_or_else(|| limit("memory"))?)?;
            let mut pairs = Vec::new();
            pairs.try_reserve_exact(n).map_err(|_| limit("memory"))?;
            for i in 0..n {
                let item = self.seq(id)?[i];
                let &[k, v] = self.seq(item)? else { return Err(bad_record()) };
                pairs.push((self.narrow(k)?, self.record_string(v)?))
            }
            Some(g::Properties::new(&mut self.run.job.geom, &pairs)?)
        } else {
            None
        };
        Ok(g::RecordFields::new(
            self.opt(e).map(|i| self.narrow(i)).transpose()?,
            self.opt(p).map(|i| self.narrow(i)).transpose()?,
            props,
        )?)
    }
    fn path_end(&self, v: Option<Id>) -> Result<Option<g::PathEnd>> {
        self.opt(v).map(|x| Ok(g::PathEnd::from_record(self.narrow(x)?)?)).transpose()
    }
    pub(super) fn optional_number(&self, v: Option<Id>) -> Result<Option<Num>> {
        self.opt(v).map(|i| self.number(i)).transpose()
    }
    fn record(&mut self, n: &str, a: &[Id], kw: &[Kw<'_>]) -> Result<g::RecordShape> {
        if n == "text_rec" {
            let [p, s, pres, pt, w, r, am, aa, mag, ang, e, plex, props] = bind(
                [
                    "pos",
                    "string",
                    "presentation?",
                    "pathtype?",
                    "width?",
                    "reflect?",
                    "abs_mag?",
                    "abs_angle?",
                    "mag?",
                    "angle?",
                    "elflags?",
                    "plex?",
                    "props?",
                ],
                13,
                a,
                kw,
            )?;
            let pos = self.point(p.ok_or_else(signature)?)?;
            let string = self.record_string(s.ok_or_else(signature)?)?;
            let text = g::TextFields {
                presentation: self.opt(pres).map(|i| self.narrow(i)).transpose()?,
                pathtype: self.path_end(pt)?,
                width: self.optional_number(w)?,
                reflect: self.flag(r)?,
                abs_mag: self.flag(am)?,
                abs_angle: self.flag(aa)?,
                mag: self.optional_number(mag)?,
                angle: self.optional_number(ang)?,
            };
            let fields = self.record_fields(e, plex, props)?;
            return Ok(g::RecordShape::from_text(
                &mut self.run.job.geom,
                pos,
                string,
                text,
                fields,
            )?);
        }
        let (kind, points, fields) = if n == "path_rec" {
            let [p, w, pt, b, end, e, x, props] = bind(
                ["pts", "width?", "pathtype?", "bgnext?", "endext?", "elflags?", "plex?", "props?"],
                8,
                a,
                kw,
            )?;
            let fields = g::PathFields {
                width: self.optional_number(w)?,
                pathtype: self.path_end(pt)?,
                bgnext: self.optional_number(b)?,
                endext: self.optional_number(end)?,
            };
            (g::XyKind::Path(fields), p, self.record_fields(e, x, props)?)
        } else {
            let [p, e, x, props] = bind(["pts", "elflags?", "plex?", "props?"], 4, a, kw)?;
            let kind = match n {
                "boundary_rec" => g::XyKind::Boundary,
                "node_rec" => g::XyKind::Node,
                _ => g::XyKind::Box,
            };
            (kind, p, self.record_fields(e, x, props)?)
        };
        let pts = self.points(points.ok_or_else(signature)?)?;
        Ok(g::RecordShape::from_xy(&mut self.run.job.geom, kind, &pts, fields)?)
    }
    pub(super) fn geometry_call(
        &mut self,
        n: &str,
        a: &[Id],
        kw: &[Kw<'_>],
        span: Span,
    ) -> Result<Id> {
        let shape = match n {
            "layer" => {
                let [l, d] = bind(["L", "D"], 2, a, kw)?;
                let component = |id: Option<Id>| {
                    self.integer(id.ok_or_else(signature)?).map_err(|_| {
                        error(codes::E7_1, "layer number and datatype must be integers")
                    })
                };
                let l = Layer::new(component(l)?, component(d)?)?;
                return self.domain(Domain::Layer(l));
            }
            "name_layer" => {
                let [l] = bind(["layer"], 1, a, kw)?;
                let name = self.layer(l.ok_or_else(signature)?)?.name_layer();
                return self.alloc(Data::Str(name));
            }
            "layer_map" => {
                let [d] = bind(["d"], 1, a, kw)?;
                let id = d.ok_or_else(signature)?;
                if self.data(id).kind() == "layer_map" {
                    return Err(bad_map());
                }
                self.dict(id)?;
                return self.domain(Domain::Map(self.mapping(id)?));
            }
            "box" => {
                let [x, y] = bind(["p0", "p1"], 2, a, kw)?;
                let x = self.point(x.ok_or_else(signature)?)?;
                let y = self.point(y.ok_or_else(signature)?)?;
                Shape::Box(g::Box2::new(&mut self.run.job.geom, x, y)?)
            }
            "polygon" => {
                let [p] = bind(["pts"], 1, a, kw)?;
                let pts = self.points(p.ok_or_else(signature)?)?;
                Shape::Polygon(g::Polygon::new(&mut self.run.job.geom, &pts)?)
            }
            "path" => {
                let [p, w, t, b, e] =
                    bind(["pts", "width", "pathtype?", "bgnext?", "endext?"], 5, a, kw)?;
                let pts = self.points(p.ok_or_else(signature)?)?;
                let (width, typ, bgn, end) = (
                    self.scalar(w)?,
                    self.path_end(t)
                        .map_err(|_| bad_shape())?
                        .unwrap_or(g::PathEnd::from_record(0)?),
                    self.scalar(b)?,
                    self.scalar(e)?,
                );
                Shape::Path(g::Path::new(&mut self.run.job.geom, &pts, width, typ, bgn, end)?)
            }
            "text" => {
                let [p, s, h, ang, al, r] =
                    bind(["pos", "string", "height?", "angle?", "align?", "reflect?"], 2, a, kw)?;
                let pos = self.point(p.ok_or_else(signature)?)?;
                let text = self.string(s.ok_or_else(signature)?)?.to_owned();
                let height = self.optional_number(h)?;
                let angle = self.optional_number(ang)?;
                let align = match self.opt(al) {
                    Some(id) => Some(g::TextAlign::parse_align(self.string(id)?)?),
                    None => None,
                };
                let reflect = self.flag(r)?;
                Shape::Text(g::Text::with_options(
                    &mut self.run.job.geom,
                    pos,
                    &text,
                    height,
                    angle,
                    align,
                    reflect,
                )?)
            }
            "region" => {
                if matches!(a,[v,..] if self.data(*v).kind()!="layer")
                    && (!kw.is_empty() || a.len() > 1)
                {
                    return Err(signature());
                }
                if !kw.is_empty() || a.len() > 1 || matches!(a,[v] if self.data(*v).kind()=="layer")
                {
                    return self.layout_call(n, a, kw, span);
                }
                let Some(&v) = a.first() else {
                    return self.shape_value(Shape::Region(Region::default()));
                };
                if matches!(self.data(v), Data::Domain(_)) {
                    let shape = self.shape(v)?;
                    Shape::Region(region(&mut self.run.job.geom, &shape)?)
                } else {
                    let mut r = Region::default();
                    for pair in self.seq(v)?.to_vec() {
                        let &[outer, holes] = self.seq(pair)? else { return Err(bad_shape()) };
                        let outer = self.points(outer)?;
                        let holes = self
                            .seq(holes)?
                            .to_vec()
                            .into_iter()
                            .map(|x| self.points(x))
                            .collect::<Result<Vec<_>>>()?;
                        let rings = holes.iter().map(Vec::as_slice).collect::<Vec<_>>();
                        let one = Region::from_components(
                            &mut self.run.job.geom,
                            &[g::ContourInput { outer: &outer, holes: &rings }],
                        )?;
                        r = r.union(&mut self.run.job.geom, &one)?;
                    }
                    Shape::Region(r)
                }
            }
            "encloses" => {
                let [x, y, d] = bind(["a", "b", "d"], 3, a, kw)?;
                let (x, y, d) = (
                    self.area_shape(x.ok_or_else(signature)?)?,
                    self.area_shape(y.ok_or_else(signature)?)?,
                    self.scalar(d).map_err(|_| bad_measure())?,
                );
                let b = x.encloses(&mut self.run.job.geom, &y, &d)?;
                return self.alloc(Data::Bool(b));
            }
            "grid_sites" => {
                let [r, s, p, o] = bind(["region", "size", "pitch", "origin?"], 4, a, kw)?;
                let r = self.area_shape(r.ok_or_else(signature)?)?;
                let size = self.pair(s.ok_or_else(signature)?)?;
                let pitch = self.pair(p.ok_or_else(signature)?)?;
                let origin =
                    o.map(|i| self.point(i)).transpose()?.unwrap_or_else(|| Point::new(0, 0));
                let boxes = r.grid_sites(&mut self.run.job.geom, &size, &pitch, &origin)?;
                let items = boxes
                    .into_iter()
                    .map(|b| self.shape_value(Shape::Box(b)))
                    .collect::<Result<Vec<_>>>()?;
                return self.tagged(items, Ty::Simple("Box".into()));
            }
            _ => Shape::Record(Box::new(self.record(n, a, kw)?)),
        };
        self.shape_value(shape)
    }
    pub(super) fn domain_binary(&mut self, op: &str, a: Id, b: Id) -> Result<Id> {
        if op == "|" && (self.data(a).kind() == "layer_map" || self.data(b).kind() == "layer_map") {
            let mut out = self.mapping(a)?;
            for (k, v) in self.mapping(b)? {
                if out.insert(k, v.clone()).is_some_and(|old| old != v) {
                    return Err(bad_map());
                }
            }
            return self.domain(Domain::Map(out));
        }
        let (x, y) = (self.area_shape(a)?, self.area_shape(b)?);
        let ctx = &mut self.run.job.geom;
        let result = match op {
            "-" => x.difference(ctx, &y)?,
            "&" => x.intersection(ctx, &y)?,
            "|" => x.union(ctx, &y)?,
            _ => return Err(invalid()),
        };
        self.shape_value(Shape::Region(result))
    }
    pub(super) fn geo_attr(&mut self, id: Id, s: &Shape, n: &str) -> Result<Id> {
        if let Shape::Box(b) = s {
            let ctx = &mut self.run.job.geom;
            let value = match n {
                "x0" => Some(b.x0().clone()),
                "y0" => Some(b.y0().clone()),
                "x1" => Some(b.x1().clone()),
                "y1" => Some(b.y1().clone()),
                "width" => Some(b.width(ctx)?),
                "height" => Some(b.height(ctx)?),
                "cx" => Some(b.cx(ctx)?),
                "cy" => Some(b.cy(ctx)?),
                "lower_left" => return self.point_value(b.lower_left()),
                "upper_right" => return self.point_value(b.upper_right()),
                "center" => {
                    let p = b.center(ctx)?;
                    return self.point_value(&p);
                }
                _ => None,
            };
            if let Some(x) = value {
                return self.alloc(Data::Num(x));
            }
        }
        if n == "points" {
            return match s {
                Shape::Path(p) => self.points_value(p.points()),
                Shape::Polygon(p) => self.points_value(p.points()),
                _ => Err(missing(n)),
            };
        }
        // §6.6.4 exposes these methods on NODE and BOX so calls can
        // report the no-area diagnostic. Other records need explicit conversion.
        let has_region_methods = match s {
            Shape::Record(r) => matches!(r.xy_kind(), Some(g::XyKind::Node | g::XyKind::Box)),
            _ => true,
        };
        if matches!(n, "moved" | "oriented" | "to_local" | "bbox")
            || matches!(s, Shape::Region(_)) && n == "fill_holes"
            || has_region_methods
                && matches!(
                    n,
                    "area"
                        | "components"
                        | "contours"
                        | "edges"
                        | "grow"
                        | "shrink"
                        | "is_empty"
                        | "contains"
                        | "contains_point"
                        | "intersects"
                        | "touches"
                        | "min_distance"
                        | "min_width"
                        | "min_space"
                )
        {
            self.alloc(Data::Method(id, n.into()))
        } else {
            Err(missing(n))
        }
    }
    pub(super) fn orient(&self, id: Option<Id>) -> Result<g::Orient> {
        self.opt(id)
            .map(|id| self.string(id))
            .transpose()?
            .unwrap_or("R0")
            .parse()
            .map_err(|_| bad_shape())
    }
    pub(super) fn geo_method(
        &mut self,
        s: &Shape,
        n: &str,
        a: &[Id],
        kw: &[Kw<'_>],
        span: Span,
    ) -> Result<Id> {
        if matches!(n, "moved" | "oriented" | "to_local") {
            let (x, y, o) = match n {
                "moved" => {
                    let [x, y] = bind(["dx", "dy"], 2, a, kw)?;
                    (x, y, None)
                }
                "oriented" => {
                    let [o] = bind(["orient"], 1, a, kw)?;
                    (None, None, o)
                }
                _ => {
                    let [x, y, o] = bind(["x", "y", "orient?"], 3, a, kw)?;
                    (x, y, o)
                }
            };
            let mut t = g::Transform::new(self.orient(o)?, self.scalar(x)?, self.scalar(y)?);
            if n == "to_local" {
                t = t.inverse(&mut self.run.job.geom)?
            }
            let result = s.transformed(&mut self.run.job.geom, &t)?;
            return self.shape_value(result);
        }
        if n == "bbox" {
            bind([], 0, a, kw)?;
            let ctx = &mut self.run.job.geom;
            let grid = self.run.job.grid.as_ref().map(|g| g.step());
            let b = match s {
                Shape::Box(b) => Some(b.clone()),
                Shape::Polygon(p) => Some(p.bbox(ctx)?),
                Shape::Text(t) => Some(t.bbox(ctx)?),
                Shape::Region(r) => r.bbox(ctx)?,
                Shape::Path(p) => p.bbox(ctx, grid)?,
                Shape::Record(r) => r.bbox(ctx, grid)?,
                _ => return Err(invalid()),
            };
            return self.box_value(b);
        }
        if matches!(n, "grow" | "shrink") {
            let [x, y] = bind(["dx", "dy?"], 2, a, kw)?;
            // Validate the receiver first. A numeric offset of a degenerate box
            // still goes through I-04 so its diagnostic retains dx, dy and bounds.
            let converted = if matches!(s, Shape::Box(_)) {
                None
            } else {
                Some(region(&mut self.run.job.geom, s)?)
            };
            let bad_offset = |_| {
                if matches!(s,Shape::Box(b) if b.is_degenerate()) {
                    error(codes::E6_8, "offset of a zero-area box")
                } else {
                    bad_measure()
                }
            };
            let dx = self.scalar(x).map_err(bad_offset)?;
            let dy = self.optional_number(y).map_err(bad_offset)?;
            let ctx = &mut self.run.job.geom;
            let out = if let Shape::Box(b) = s {
                Shape::Box(if n == "grow" {
                    b.grow(ctx, &dx, dy.as_ref())?
                } else {
                    b.shrink(ctx, &dx, dy.as_ref())?
                })
            } else {
                let r = converted.ok_or_else(invalid)?;
                Shape::Region(if n == "grow" {
                    r.grow(ctx, &dx, dy.as_ref())?
                } else {
                    r.shrink(ctx, &dx, dy.as_ref())?
                })
            };
            return self.shape_value(out);
        }
        let r = region(&mut self.run.job.geom, s)?;
        let data = match n {
            "min_distance" | "min_width" | "min_space" => {
                let (other, grid, rounding) = if n == "min_distance" {
                    let [b, g, r] = bind(["b", "grid?", "rounding?"], 1, a, kw)?;
                    (b, g, r)
                } else {
                    let [g, r] = bind(["grid?", "rounding?"], 0, a, kw)?;
                    (None, g, r)
                };
                let other = other.map(|x| self.area_shape(x)).transpose()?;
                let (grid, rounding) = (self.opt(grid), self.opt(rounding));
                let opts = match (grid, rounding) {
                    (Some(i), Some(j)) => Some((
                        self.number(i).map_err(|_| bad_measure())?,
                        self.string(j).map_err(|_| bad_measure())?.to_owned(),
                    )),
                    (Some(_), None) => return Err(signature()),
                    (None, Some(j)) => {
                        let (grid, _) = self
                            .run
                            .job
                            .options
                            .measurement_default
                            .as_ref()
                            .ok_or_else(signature)?;
                        Some((grid.clone(), self.string(j).map_err(|_| bad_measure())?.to_owned()))
                    }
                    (None, None) => self.run.job.options.measurement_default.clone(),
                };
                let mode = match &opts {
                    Some((g, m)) => g::Measure::from_args(Some(g), Some(m))?,
                    _ => g::Measure::Exact,
                };
                let ctx = &mut self.run.job.geom;
                let result = match other {
                    Some(b) => r.min_distance(ctx, &b, mode)?,
                    None if n == "min_width" => r.min_width(ctx, mode)?,
                    _ => r.min_space(ctx, mode)?,
                };
                if grid.is_none() && opts.is_some() {
                    self.run.budget.reserve(128)?;
                    let site = self.location(span);
                    self.run.job.trace.relaxations.push(delivery::obj([
                        ("kind", delivery::text("measure_global_grid")),
                        ("loc", delivery::loc(&site)),
                    ]));
                }
                result.map_or(Data::None, Data::Num)
            }
            "contains_point" => {
                let [p] = bind(["p"], 1, a, kw)?;
                let point = self.point(p.ok_or_else(signature)?)?;
                Data::Bool(r.contains_point(&mut self.run.job.geom, &point)?)
            }
            "contains" | "intersects" | "touches" => {
                let [other] = bind(["other"], 1, a, kw)?;
                let b = self.area_shape(other.ok_or_else(signature)?)?;
                let ctx = &mut self.run.job.geom;
                Data::Bool(match n {
                    "contains" => r.contains(ctx, &b)?,
                    "intersects" => r.intersects(ctx, &b)?,
                    _ => r.touches(ctx, &b)?,
                })
            }
            _ => {
                bind([], 0, a, kw)?;
                let ctx = &mut self.run.job.geom;
                match n {
                    "area" => Data::Num(r.area(ctx)?),
                    "is_empty" => Data::Bool(r.is_empty(ctx)?),
                    "fill_holes" => {
                        let out = r.fill_holes(ctx)?;
                        return self.shape_value(Shape::Region(out));
                    }
                    "components" => {
                        let out = r
                            .components(ctx)?
                            .into_iter()
                            .map(|c| self.shape_value(Shape::Region(c)))
                            .collect::<Result<Vec<_>>>()?;
                        return self.tagged(out, Ty::Simple("Region".into()));
                    }
                    "edges" | "contours" => {
                        let canonical = r.contours(ctx)?;
                        let mut out = vec![];
                        if n == "edges" {
                            for (p, q) in canonical.edges() {
                                let p = self.point_value(p)?;
                                let q = self.point_value(q)?;
                                out.push(self.alloc(Data::pair(p, q))?)
                            }
                        } else {
                            for c in canonical.components() {
                                let outer = self.points_value(c.outer)?;
                                let holes = c
                                    .holes()
                                    .map(|x| self.points_value(x))
                                    .collect::<Result<Vec<_>>>()?;
                                let holes = self.alloc(Data::tuple_from_vec(holes))?;
                                out.push(self.alloc(Data::pair(outer, holes))?)
                            }
                        }
                        return self.alloc(Data::List(out));
                    }
                    _ => return Err(missing(n)),
                }
            }
        };
        self.alloc(data)
    }
}
