//! Record placement with optional exact L2 translations.
use super::*;
use emit::call;
use laylark_gds::real8::Real8;
use laylark_syntax::{
    BuildArgument::{self as Arg, Named as Kw, Positional as Pos},
    BuildExpr as Expr, BuildStmt, FragmentBuilder as Ast,
};
use readable::{Delta, coordinate};

pub(super) struct Element<'a> {
    kind: Option<K>,
    fields: [Option<&'a [u8]>; 64],
    props: Vec<(u16, &'a [u8])>,
    datatype: u16,
}
impl Default for Element<'_> {
    fn default() -> Self {
        Self { kind: None, fields: [None; 64], props: Vec::new(), datatype: 0 }
    }
}
fn long(b: &[u8]) -> Result<i64> {
    Ok(i64::from(i32::from_be_bytes(b.try_into().map_err(|_| Error::InvalidRecord)?)))
}
pub(super) fn point(b: &[u8]) -> Result<[i64; 2]> {
    let (x, y) = b.split_at_checked(4).ok_or(Error::InvalidRecord)?;
    Ok([long(x)?, long(y)?])
}
pub(super) fn fractional_pitch(counts: &[u8], xy: &[u8]) -> Result<bool> {
    let mut points = xy.chunks_exact(8);
    let origin = point(points.next().ok_or(Error::InvalidRecord)?)?;
    for (b, end) in counts.chunks_exact(2).zip(points) {
        let n = i64::from(short(b)?);
        // I-03 has checked positive counts. Differences of two i32 values fit i64.
        if point(end)?.into_iter().zip(origin).any(|(v, u)| (v - u) % n != 0) {
            return Ok(true);
        }
    }
    Ok(false)
}
pub(super) fn scaled(a: &mut Ast, n: i64, dbu: &Num) -> Result<Expr> {
    Ok(a.number(&(&Num::from(n) * dbu))?)
}
fn literal(a: &mut Ast, b: &[u8]) -> Result<Expr> {
    Ok(match std::str::from_utf8(b) {
        Ok(s) if !s.contains('\0') => a.string(s)?,
        _ => a.bytes(b)?,
    })
}
impl<'a> Element<'a> {
    pub(super) fn field(&mut self, k: K, b: &'a [u8]) -> Result {
        match k {
            K::Boundary | K::Path | K::Node | K::Text | K::Box | K::SRef | K::ARef => {
                self.kind = Some(k)
            }
            K::DataType | K::TextType | K::BoxType | K::NodeType => self.datatype = short(b)?,
            K::PropertyValue => {
                let id = short(self.get(K::PropertyAttribute)?)?;
                push(&mut self.props, (id, logical(b)))?;
            }
            K::BeginStructure | K::StructureName => {}
            _ => {
                *self.fields.get_mut(k as usize).ok_or(Error::InvalidRecord)? = Some(b);
            }
        }
        Ok(())
    }
    fn get(&self, k: K) -> Result<&'a [u8]> {
        self.fields.get(k as usize).copied().flatten().ok_or(Error::InvalidRecord)
    }
    fn optional(&self, k: K) -> Option<&'a [u8]> {
        self.fields.get(k as usize).copied().flatten()
    }
    pub(super) fn layer(&self) -> Result<Option<Layer>> {
        self.optional(K::Layer).map(|b| Ok((short(b)?, self.datatype))).transpose()
    }
    fn common(&self, a: &mut Ast, args: &mut Vec<Arg<'static>>) -> Result {
        if let Some(b) = self.optional(K::ElementFlags) {
            push(args, Kw("elflags", a.int(&Num::from(i64::from(short(b)?)))?))?;
        }
        if let Some(b) = self.optional(K::Plex) {
            push(args, Kw("plex", a.int(&Num::from(long(b)?))?))?;
        }
        if !self.props.is_empty() {
            let mut pairs = Vec::new();
            for &(id, value) in &self.props {
                let fields = [a.int(&Num::from(i64::from(id)))?, literal(a, value)?];
                push(&mut pairs, a.tuple(&fields)?)?;
            }
            push(args, Kw("props", a.list(&pairs)?))?;
        }
        Ok(())
    }
    pub(super) fn translation(&self, other: &Self) -> Result<Option<Delta>> {
        if self.kind != other.kind
            || matches!(self.kind, Some(K::ARef | K::Text))
            || self.datatype != other.datatype
            || self.props != other.props
            || self
                .fields
                .iter()
                .zip(&other.fields)
                .enumerate()
                .any(|(i, (x, y))| i != K::Xy as usize && x != y)
        {
            return Ok(None);
        }
        let (left, right) = (self.get(K::Xy)?, other.get(K::Xy)?);
        if left.len() != right.len() {
            return Ok(None);
        }
        let mut delta = None;
        for (a, b) in left.chunks_exact(8).zip(right.chunks_exact(8)) {
            let (a, b) = (point(a)?, point(b)?);
            let d = [b[0] - a[0], b[1] - a[1]];
            if delta.is_some_and(|v| v != d) {
                return Ok(None);
            }
            delta = Some(d);
        }
        Ok(delta.filter(|d| *d != [0, 0]))
    }

    fn orientation(&self) -> Result<Option<&'static str>> {
        let flags = self.optional(K::Transform).map(short).transpose()?.unwrap_or(0);
        let real = |k, default| -> Result<Option<i64>> {
            let Some(b) = self.optional(k) else { return Ok(Some(default)) };
            Ok(Real8::from_bytes(b.try_into().map_err(|_| Error::InvalidRecord)?)?
                .to_num()?
                .to_i64())
        };
        if flags & 6 != 0 || real(K::Magnification, 1)? != Some(1) {
            return Ok(None);
        }
        // Do not reduce modulo 360: W06 compares the original ANGLE field.
        let names = if flags & 0x8000 == 0 {
            ["R0", "R90", "R180", "R270"]
        } else {
            ["MX", "MXR90", "MY", "MYR90"]
        };
        Ok(match real(K::Angle, 0)? {
            Some(0) => Some(names[0]),
            Some(90) => Some(names[1]),
            Some(180) => Some(names[2]),
            Some(270) => Some(names[3]),
            _ => None,
        })
    }

    fn transform(&self, a: &mut Ast, args: &mut Vec<Arg<'static>>) -> Result {
        let bits = self.optional(K::Transform).map(short).transpose()?.unwrap_or(0);
        for (flag, name) in [(0x8000, "reflect"), (4, "abs_mag"), (2, "abs_angle")] {
            if bits & flag != 0 {
                push(args, Kw(name, a.boolean(true)?))?;
            }
        }
        for (k, name) in [(K::Magnification, "mag"), (K::Angle, "angle")] {
            if let Some(raw) = self.optional(k) {
                let n = Real8::from_bytes(raw.try_into().map_err(|_| Error::InvalidRecord)?)?
                    .to_num()?;
                push(args, Kw(name, a.num(&n)?))?;
            }
        }
        Ok(())
    }
    fn reference(
        &self,
        a: &mut Ast,
        p: &Plan<'_>,
        is_array: bool,
        l2: bool,
        step: Delta,
    ) -> Result<Expr> {
        let id = p.ids.get(logical(self.get(K::ReferenceName)?)).ok_or(Error::MissingTarget)?;
        let mut xy = self.get(K::Xy)?.chunks_exact(8);
        let origin = point(xy.next().ok_or(Error::InvalidRecord)?)?;
        let mut args = vec![
            Pos(a.name(&format!("child_{id}"))?),
            Kw("x", coordinate(a, origin[0], step[0], &p.dbu)?),
            Kw("y", coordinate(a, origin[1], step[1], &p.dbu)?),
        ];
        if is_array {
            let counts = self.get(K::ColumnsRows)?.chunks_exact(2);
            for ((axis, step), raw) in
                [("cols", "col_step"), ("rows", "row_step")].into_iter().zip(counts)
            {
                let n = i64::from(short(raw)?);
                push(&mut args, Kw(axis, a.int(&Num::from(n))?))?;
                let end = point(xy.next().ok_or(Error::InvalidRecord)?)?;
                let delta = |i: usize| -> Result<Num> {
                    // Both operands are widened signed 32-bit coordinates.
                    Ok(&Num::ratio(end[i] - origin[i], n).map_err(|_| Error::InvalidRecord)?
                        * &p.dbu)
                };
                let pair = [a.number(&delta(0)?)?, a.number(&delta(1)?)?];
                push(&mut args, Kw(step, a.tuple(&pair)?))?;
            }
        }
        if l2 && let Some(name) = self.orientation()? {
            push(&mut args, Kw("orient", a.string(name)?))?;
        } else {
            self.transform(a, &mut args)?;
        }
        self.common(a, &mut args)?;
        call(a, "place", &args)
    }

    fn shape(
        &self,
        a: &mut Ast,
        p: &Plan<'_>,
        kind: K,
        o: &Options<'_>,
        step: Delta,
    ) -> Result<Expr> {
        let layer = (short(self.get(K::Layer)?)?, self.datatype);
        let plain = self.optional(K::Plex).is_none() && self.optional(K::ElementFlags).is_none();
        let xy = self.get(K::Xy)?;
        let rect = if o.level == Level::L2 && kind == K::Boundary && plain {
            readable::rectangle(xy)?
        } else {
            None
        };
        let mut points = Vec::new();
        let mut add = |[x, y]: Delta| -> Result {
            let pair = [coordinate(a, x, step[0], &p.dbu)?, coordinate(a, y, step[1], &p.dbu)?];
            push(&mut points, a.tuple(&pair)?)
        };
        if let Some([lo, hi]) = rect {
            add(lo)?;
            add(hi)?;
        } else {
            for raw in xy.chunks_exact(8) {
                add(point(raw)?)?;
            }
        }
        let width = self.optional(K::Width).map(long).transpose()?;
        let mut args = Vec::new();
        let name = if kind == K::Text {
            let text = logical(self.get(K::String)?);
            push(&mut args, Pos(*points.first().ok_or(Error::InvalidRecord)?))?;
            push(&mut args, Pos(literal(a, text)?))?;
            self.transform(a, &mut args)?;
            if plain
                && self.props.is_empty()
                && args.len() == 2
                && self.optional(K::Transform).is_none()
                && width.is_none()
                && self.optional(K::Presentation).is_none()
                && self.optional(K::PathType).is_none()
                && std::str::from_utf8(text).is_ok()
                && !text.contains(&0)
            {
                "text"
            } else {
                "text_rec"
            }
        } else if rect.is_some() {
            for p in points {
                push(&mut args, Pos(p))?;
            }
            "box"
        } else {
            push(&mut args, Pos(a.list(&points)?))?;
            match kind {
                K::Boundary if plain => "polygon",
                K::Boundary => "boundary_rec",
                K::Path if plain && width.unwrap_or(0) >= 0 => "path",
                K::Path => "path_rec",
                K::Box => "box_rec",
                K::Node => "node_rec",
                _ => return Err(Error::InvalidRecord),
            }
        };
        if width.is_some() || name == "path" {
            push(&mut args, Kw("width", scaled(a, width.unwrap_or(0), &p.dbu)?))?;
        }
        for (k, key) in [(K::Presentation, "presentation"), (K::PathType, "pathtype")] {
            if let Some(raw) = self.optional(k) {
                push(&mut args, Kw(key, a.int(&Num::from(i64::from(short(raw)?)))?))?;
            }
        }
        for (k, key) in [(K::BeginExtension, "bgnext"), (K::EndExtension, "endext")] {
            if let Some(raw) = self.optional(k) {
                push(&mut args, Kw(key, scaled(a, long(raw)?, &p.dbu)?))?;
            }
        }
        let record = name.ends_with("_rec");
        if record {
            self.common(a, &mut args)?;
        }
        let shape = call(a, name, &args)?;
        let symbol = &p.layers[&layer];
        let ld = if o.bound(layer) {
            let tech = call(a, "tech", &[])?;
            a.attribute(tech, symbol)?
        } else {
            a.name(symbol)?
        };
        let mut placement = vec![Pos(shape), Kw("layer", ld)];
        if !record {
            self.common(a, &mut placement)?;
        }
        call(a, "place", &placement)
    }
    pub(super) fn place(
        &self,
        a: &mut Ast,
        p: &Plan<'_>,
        o: &Options<'_>,
        step: Delta,
    ) -> Result<BuildStmt> {
        let kind = self.kind.ok_or(Error::InvalidRecord)?;
        let value = match kind {
            K::SRef | K::ARef => {
                self.reference(a, p, kind == K::ARef, o.level == Level::L2, step)?
            }
            _ => self.shape(a, p, kind, o, step)?,
        };
        Ok(a.expression_statement(value)?)
    }
}
