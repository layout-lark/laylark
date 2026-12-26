use std::collections::BTreeSet;

use laylark_diag::{Diagnostic, codes};
use laylark_gds::{real8::Real8, units::Units};
use laylark_geom::{Box2, GeomContext, Point, Region};
use laylark_num::Num;

use crate::{LayoutError, Result, Shape};

/// Entry UNITS modes 1 and 2 (10.2.6). Both explicit forms preserve the first field.
#[derive(Clone, Debug, Default)]
pub enum UnitSpec {
    #[default]
    Generated,
    Raw([u8; 16]),
    Exact(Num, Num),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    dbu: Num,
    step: Num,
    units: Units,
}

impl Grid {
    pub fn new(dbu: Num, step: Num, spec: UnitSpec) -> Result<Self> {
        if !dbu.is_positive()
            || !step.is_positive()
            || !step.div(&dbu).is_ok_and(|v| v.is_integer())
        {
            return Err(Diagnostic::error(
                codes::E5_4,
                "grid must be a positive integer multiple of a positive dbu",
            )
            .with_extra("dbu", &dbu)
            .with_extra("grid", &step)
            .into());
        }
        let invalid =
            |_| LayoutError::invalid(codes::E5_4, "expected two positive exact REAL8 fields");
        let explicit = !matches!(spec, UnitSpec::Generated);
        let units = match spec {
            UnitSpec::Generated => Units::from_dbu_um(&dbu).map_err(|_| {
                LayoutError::invalid(codes::E10_7, "generated UNITS outside REAL8 range")
            })?,
            UnitSpec::Raw(bytes) => Units::from_bytes(bytes).map_err(invalid)?,
            UnitSpec::Exact(user, metres) => Units::from_values(
                Real8::encode_exact(&user).map_err(invalid)?,
                Real8::encode_exact(&metres).map_err(invalid)?,
            )
            .map_err(invalid)?,
        };
        // Mode 2 measures the error relative to the declared dbu, unlike mode 3.
        if explicit {
            let actual = &units.values()?.1 * &Num::from(1_000_000);
            if &(&actual - &dbu).abs() * &Num::from(1_i64 << 50) > dbu {
                return Err(Diagnostic::error(codes::E5_4, "UNITS disagree with entry dbu")
                    .with_extra("dbu", &dbu)
                    .with_extra("actual", &actual)
                    .into());
            }
        }
        Ok(Self { dbu, step, units })
    }
    pub fn dbu(&self) -> &Num {
        &self.dbu
    }
    pub fn step(&self) -> &Num {
        &self.step
    }
    pub fn units(&self) -> Units {
        self.units
    }

    pub(crate) fn on_grid(&self, n: &Num) -> bool {
        n.div(&self.step).is_ok_and(|v| v.is_integer())
    }
    pub(crate) fn encode(&self, n: &Num) -> Result<i32> {
        n.div(&self.dbu)
            .ok()
            .and_then(|v| v.to_i64())
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| {
                Diagnostic::error(codes::E8_2, "coordinate outside signed 32-bit DBU range")
                    .with_extra("value", n)
                    .with_extra("dbu", &self.dbu)
                    .into()
            })
    }
    pub fn xy(&self, p: &Point) -> Result<[i32; 2]> {
        Ok([self.encode(&p.x)?, self.encode(&p.y)?])
    }

    pub(crate) fn outward(&self, ctx: &mut GeomContext, b: &Box2) -> Result<Box2> {
        let floor = |n: &Num| n.floor_to(&self.step).expect("positive grid");
        let ceil = |n: &Num| n.ceil_to(&self.step).expect("positive grid");
        Ok(Box2::new(
            ctx,
            Point::new(floor(b.x0()), floor(b.y0())),
            Point::new(ceil(b.x1()), ceil(b.y1())),
        )?)
    }

    pub(crate) fn validate(&self, ctx: &mut GeomContext, shape: &Shape) -> Result<()> {
        match shape {
            Shape::Box(b) => self.fields([
                (b.x0(), "xmin", 0),
                (b.y0(), "ymin", 0),
                (b.x1(), "xmax", 0),
                (b.y1(), "ymax", 0),
            ]),
            Shape::Polygon(p) => self.fields(p.points().iter().enumerate().flat_map(|(i, p)| {
                let index = i as u64;
                [(&p.x, "x", index), (&p.y, "y", index)]
            })),
            Shape::Path(p) => {
                let f = p.fields();
                let widths = [(&f.width, "width"), (&f.bgnext, "bgnext"), (&f.endext, "endext")];
                self.fields(
                    p.points()
                        .iter()
                        .enumerate()
                        .flat_map(|(i, p)| [(&p.x, "x", i as u64), (&p.y, "y", i as u64)])
                        .chain(
                            widths.into_iter().filter_map(|(n, k)| n.as_ref().map(|v| (v, k, 0))),
                        ),
                )
            }
            Shape::Record(r) => {
                let mut extra = [None; 3];
                if let Some(laylark_geom::XyKind::Path(f)) = r.xy_kind() {
                    extra = [
                        f.width.as_ref().map(|v| (v, "width", 0)),
                        f.bgnext.as_ref().map(|v| (v, "bgnext", 0)),
                        f.endext.as_ref().map(|v| (v, "endext", 0)),
                    ];
                } else if let Some((_, t)) = r.text() {
                    extra[0] = t.width.as_ref().map(|v| (v, "width", 0));
                }
                self.fields(
                    r.points()
                        .iter()
                        .enumerate()
                        .flat_map(|(i, p)| [(&p.x, "x", i as u64), (&p.y, "y", i as u64)])
                        .chain(extra.into_iter().flatten()),
                )
            }
            Shape::Text(t) => self.fields([(&t.position().x, "x", 0), (&t.position().y, "y", 0)]),
            Shape::Region(r) => self.vertices(ctx, r, false),
        }
    }

    // Spec 8.2.5. A later off-grid field takes precedence over any earlier overflow.
    fn fields<'a>(
        &self,
        fields: impl IntoIterator<Item = (&'a Num, &'static str, u64)>,
    ) -> Result<()> {
        self.check_fields(fields, true)
    }
    pub(crate) fn reference(&self, p: &Point, array: Option<&crate::Array>) -> Result<()> {
        let fields = [(&p.x, "x", 0), (&p.y, "y", 0)];
        if let Some(a) = array {
            let steps = [
                (&a.col_step.x, "col_step_x", 0),
                (&a.col_step.y, "col_step_y", 0),
                (&a.row_step.x, "row_step_x", 0),
                (&a.row_step.y, "row_step_y", 0),
            ];
            self.check_fields(fields.into_iter().chain(steps), false)?;
            for q in a.native_points(p) {
                self.xy(&q)?;
            }
        } else {
            self.fields(fields)?;
        }
        Ok(())
    }
    fn check_fields<'a>(
        &self,
        fields: impl IntoIterator<Item = (&'a Num, &'static str, u64)>,
        range_check: bool,
    ) -> Result<()> {
        let mut first = None;
        let mut count = 0_u64;
        let mut range = Ok(());
        for field in fields {
            if !self.on_grid(field.0) {
                first = Some(first.map_or(field, |prev| field.min(prev)));
                count += 1;
            } else if range_check && range.is_ok() {
                range = self.encode(field.0).map(|_| ());
            }
        }
        if let Some((value, field, index)) = first {
            return Err(Diagnostic::error(codes::E8_1, "off-grid scalar")
                .with_extra("value", value)
                .with_extra("field", field)
                .with_extra("index", &Num::from(index))
                .with_extra("count", &Num::from(count))
                .into());
        }
        range
    }

    pub(crate) fn vertices(&self, ctx: &mut GeomContext, r: &Region, cut: bool) -> Result<()> {
        let contours = r.contours(ctx)?;
        let mut bad = BTreeSet::new();
        let mut range = Ok(());
        for (p, _) in contours.edges() {
            if !self.on_grid(&p.x) || !self.on_grid(&p.y) {
                bad.insert(p);
            } else if range.is_ok() {
                range = self.xy(p).map(|_| ());
            }
        }
        if let Some(p) = bad.first() {
            let code = if cut { codes::E8_3 } else { codes::E8_1 };
            return Err(Diagnostic::error(code, "off-grid contour vertex")
                .with_extra("x", &p.x)
                .with_extra("y", &p.y)
                .with_extra("count", &Num::from(bad.len() as u64))
                .into());
        }
        range
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec 8.2.1–2. A representable DBU coordinate may still be off grid.
    #[test]
    fn grid_and_encoding_are_independent() -> Result<()> {
        let dbu = Num::ONE.div(&Num::from(1000)).unwrap();
        let step = &dbu * &Num::from(5);
        let g = Grid::new(dbu.clone(), step, UnitSpec::Generated)?;
        assert!(!g.on_grid(&dbu));
        assert_eq!(g.encode(&dbu)?, 1);
        for n in [i32::MIN, i32::MAX] {
            assert_eq!(g.encode(&(&dbu * &Num::from(n)))?, n);
        }
        Ok(())
    }

    // Spec 10.2.6 mode 2. The tolerance is inclusive and relative to the target.
    #[test]
    fn explicit_units_tolerance_boundary() -> Result<()> {
        let dbu = Num::from(1_000_000);
        let epsilon = Num::ONE.div(&Num::from(1_i64 << 50)).unwrap();
        let check = |metres| Grid::new(dbu.clone(), dbu.clone(), UnitSpec::Exact(Num::ONE, metres));
        check(&Num::ONE - &epsilon)?;
        check(&Num::ONE + &epsilon)?;
        let bad = check(&Num::ONE + &(&epsilon * &Num::from(2))).unwrap_err();
        assert_eq!(bad.diagnostic().unwrap().code.as_str(), "E5-4");
        Ok(())
    }
}
