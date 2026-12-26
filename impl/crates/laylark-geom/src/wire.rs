//! Compact Appendix E.1 envelopes in I-04 field order.
mod record;

use crate::meter::count;
use crate::{GeomContext, GeomResult, GeometryRef, PathFields, Point, XyKind};
use laylark_num::Num;

struct Writer<'a> {
    ctx: &'a mut GeomContext,
    out: String,
}

pub(crate) fn encode(ctx: &mut GeomContext, input: GeometryRef<'_>) -> GeomResult<String> {
    ctx.with_scratch(0, |ctx| {
        let mut w = Writer { ctx, out: String::new() };
        let kind = match input {
            GeometryRef::Number(_) => "number",
            GeometryRef::Point(_) => "point",
            GeometryRef::Points(_) => "points",
            GeometryRef::Box(_) => "box",
            GeometryRef::Polygon(_) => "polygon",
            GeometryRef::Path(_) => "path",
            GeometryRef::Text(_) => "text",
            GeometryRef::Transform(_) => "transform",
            GeometryRef::Region(_) => "region",
            GeometryRef::Record(r) => match r.xy_kind() {
                None => "text_rec",
                Some(XyKind::Boundary) => "boundary_rec",
                Some(XyKind::Box) => "box_rec",
                Some(XyKind::Node) => "node_rec",
                Some(XyKind::Path(_)) => "path_rec",
            },
        };
        w.put(r#"{"schema":"laylark-geometry","schema_version":"1.0-draft","kind":""#)?;
        w.put(kind)?;
        w.put(r#"","value":"#)?;
        match input {
            GeometryRef::Number(n) => w.number(n)?,
            GeometryRef::Point(p) => w.point(p)?,
            GeometryRef::Points(p) => w.points(p)?,
            GeometryRef::Box(b) => {
                w.put("[")?;
                w.point(b.lower_left())?;
                w.put(",")?;
                w.point(b.upper_right())?;
                w.put("]")?;
            }
            GeometryRef::Polygon(p) => w.points(p.points())?,
            GeometryRef::Path(p) => {
                w.put(r#"{"pts":"#)?;
                w.points(p.points())?;
                w.path_fields(p.fields())?;
                w.put("}")?;
            }
            GeometryRef::Text(t) => {
                w.put(r#"{"pos":"#)?;
                w.point(t.position())?;
                w.put(r#","string":"#)?;
                w.string(t.text())?;
                if let Some(h) = t.height() {
                    w.put(r#","height":"#)?;
                    w.number(h)?;
                }
                if let Some(a) = t.angle() {
                    w.put(r#","angle":"#)?;
                    w.number(a)?;
                }
                if let Some(al) = t.align() {
                    w.put(r#","align":"#)?;
                    w.string(al.as_str())?;
                }
                if t.reflect() {
                    w.put(r#","reflect":true"#)?;
                }
                w.put("}")?;
            }
            GeometryRef::Region(r) => {
                let c = r.contours(w.ctx)?;
                w.put("[")?;
                for (i, block) in c.components().enumerate() {
                    w.comma(i)?;
                    w.put(r#"{"outer":"#)?;
                    w.points(block.outer)?;
                    w.put(r#","holes":["#)?;
                    for (j, hole) in block.holes().enumerate() {
                        w.comma(j)?;
                        w.points(hole)?;
                    }
                    w.put("]}")?;
                }
                w.put("]")?;
            }
            GeometryRef::Record(r) => w.record(r)?,
            GeometryRef::Transform(t) => {
                w.put(r#"{"orient":""#)?;
                w.put(&format!("{:?}", t.orient))?;
                w.put(r#"","offset":"#)?;
                w.point(&t.offset)?;
                w.put("}")?;
            }
        }
        w.put("}")?;
        Ok(w.out)
    })
}

impl Writer<'_> {
    fn put(&mut self, s: &str) -> GeomResult<()> {
        self.ctx.work(count(s.len()))?;
        self.ctx.scratch_items(s.len(), 1)?;
        self.out.try_reserve(s.len()).map_err(|_| GeomContext::capacity_error())?;
        self.out.push_str(s);
        Ok(())
    }

    fn comma(&mut self, i: usize) -> GeomResult<()> {
        if i > 0 {
            self.put(",")?;
        }
        Ok(())
    }

    fn number(&mut self, n: &Num) -> GeomResult<()> {
        let bits = n.bit_size();
        self.ctx.bits(bits)?;
        // Covers E.1 digit strings and the compact field, including the copy into the
        // envelope. Even a terminating decimal uses at most bit_size denominator places.
        let bytes = bits
            .checked_mul(8)
            .and_then(|b| b.checked_add(96))
            .ok_or_else(GeomContext::capacity_error)?;
        let field = self.ctx.with_scratch(bytes, |ctx| {
            ctx.work(bits)?;
            let e = n.to_exact();
            Ok(format!(r#"{{"num":"{}","den":"{}","text":"{}"}}"#, e.num, e.den, e.text))
        })?;
        self.put(&field)
    }

    fn point(&mut self, p: &Point) -> GeomResult<()> {
        self.put("[")?;
        self.number(&p.x)?;
        self.put(",")?;
        self.number(&p.y)?;
        self.put("]")
    }

    fn points(&mut self, pts: &[Point]) -> GeomResult<()> {
        self.put("[")?;
        for (i, p) in pts.iter().enumerate() {
            self.comma(i)?;
            self.point(p)?;
        }
        self.put("]")
    }

    fn string(&mut self, s: &str) -> GeomResult<()> {
        self.ctx.work(count(s.len()))?;
        self.put("\"")?;
        let mut start = 0;
        for (i, b) in s.bytes().enumerate() {
            let escape = match b {
                b'"' => "\\\"",
                b'\\' => "\\\\",
                8 => "\\b",
                12 => "\\f",
                b'\n' => "\\n",
                b'\r' => "\\r",
                b'\t' => "\\t",
                0..=31 => "",
                _ => continue,
            };
            self.put(&s[start..i])?;
            if escape.is_empty() {
                self.put(&format!("\\u{b:04x}"))?;
            } else {
                self.put(escape)?;
            }
            start = i + 1;
        }
        self.put(&s[start..])?;
        self.put("\"")
    }

    fn opt_num(&mut self, n: &Option<Num>) -> GeomResult<()> {
        if let Some(n) = n { self.number(n) } else { self.put("null") }
    }

    fn scalar(&mut self, v: Option<impl std::fmt::Display>) -> GeomResult<()> {
        if let Some(n) = v { self.put(&n.to_string()) } else { self.put("null") }
    }

    fn path_fields(&mut self, fields: &PathFields) -> GeomResult<()> {
        self.put(r#","width":"#)?;
        self.opt_num(&fields.width)?;
        self.put(r#","pathtype":"#)?;
        self.scalar(fields.pathtype.map(|t| t as u8))?;
        self.put(r#","bgnext":"#)?;
        self.opt_num(&fields.bgnext)?;
        self.put(r#","endext":"#)?;
        self.opt_num(&fields.endext)
    }
}
