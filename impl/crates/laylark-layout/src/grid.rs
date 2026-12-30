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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CheckedBox(pub(crate) [i32; 4]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScalarCheck {
    Ok(i32),
    OffGrid,
    Overflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    dbu: Num,
    step: Num,
    units: Units,
    dbu_small: Option<(i64, u32)>,
    step_small: Option<(i64, u32)>,
    step_in_dbu: Option<i64>,
    dbu_fast_min_bits: u64,
}

impl Grid {
    pub fn new(dbu: Num, step: Num, spec: UnitSpec) -> Result<Self> {
        let step_ratio = step.div(&dbu).ok();
        if !dbu.is_positive()
            || !step.is_positive()
            || !step_ratio.as_ref().is_some_and(Num::is_integer)
        {
            return Err(Diagnostic::error(
                codes::E5_4,
                "grid must be a positive integer multiple of a positive dbu",
            )
            .with_extra("dbu", &dbu)
            .with_extra("grid", &step)
            .into());
        }
        let step_in_dbu = step_ratio.and_then(|v| v.to_i64());
        let dbu_small = dbu.small_parts();
        let step_small = step.small_parts();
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
        let dbu_fast_min_bits = dbu.bit_size().saturating_add(66);
        Ok(Self { dbu, step, units, dbu_small, step_small, step_in_dbu, dbu_fast_min_bits })
    }
    pub(crate) fn dbu_fast_fits(&self, ctx: &GeomContext) -> bool {
        ctx.limits().number_bits >= self.dbu_fast_min_bits
    }
    pub(crate) fn dbu_fast_context(&self) -> GeomContext {
        GeomContext::new(laylark_geom::GeomLimits {
            number_bits: laylark_num::DEFAULT_NUMBER_BITS.max(self.dbu_fast_min_bits),
            ..Default::default()
        })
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
        if let (Some((a, b)), Some((c, d))) = (n.small_parts(), self.step_small) {
            let num = i128::from(a) * i128::from(d);
            let den = i128::from(b) * i128::from(c);
            return num % den == 0;
        }
        n.div(&self.step).is_ok_and(|v| v.is_integer())
    }
    /// Single-pass exact grid divisibility and `i32` DBU range check (E8-1 before E8-2).
    pub(crate) fn check_scalar(&self, n: &Num) -> ScalarCheck {
        if let (Some((a, b)), Some((c, d)), Some(k)) =
            (n.small_parts(), self.dbu_small, self.step_in_dbu)
        {
            let num = i128::from(a) * i128::from(d);
            let den = i128::from(b) * i128::from(c);
            if num % den != 0 {
                return ScalarCheck::OffGrid;
            }
            let dbu_val = num / den;
            if k != 1 && dbu_val % i128::from(k) != 0 {
                return ScalarCheck::OffGrid;
            }
            return match i32::try_from(dbu_val) {
                Ok(v) => ScalarCheck::Ok(v),
                Err(_) => ScalarCheck::Overflow,
            };
        }
        if !self.on_grid(n) {
            ScalarCheck::OffGrid
        } else {
            match self.encode(n) {
                Ok(v) => ScalarCheck::Ok(v),
                Err(_) => ScalarCheck::Overflow,
            }
        }
    }
    pub(crate) fn encode(&self, n: &Num) -> Result<i32> {
        if let (Some((a, b)), Some((c, d))) = (n.small_parts(), self.dbu_small) {
            let num = i128::from(a) * i128::from(d);
            let den = i128::from(b) * i128::from(c);
            if num % den == 0
                && let Ok(v) = i32::try_from(num / den)
            {
                return Ok(v);
            }
            return Err(Diagnostic::error(
                codes::E8_2,
                "coordinate outside signed 32-bit DBU range",
            )
            .with_extra("value", n)
            .with_extra("dbu", &self.dbu)
            .into());
        }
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
    pub(crate) fn encode_i64(&self, n: &Num) -> Option<i64> {
        if let (Some((a, b)), Some((c, d))) = (n.small_parts(), self.dbu_small) {
            let num = i128::from(a) * i128::from(d);
            let den = i128::from(b) * i128::from(c);
            if num % den == 0 {
                return i64::try_from(num / den).ok();
            }
            return None;
        }
        n.div(&self.dbu).ok()?.to_i64()
    }
    pub(crate) fn xy_i64(&self, p: &Point) -> Option<[i64; 2]> {
        Some([self.encode_i64(&p.x)?, self.encode_i64(&p.y)?])
    }
    pub(crate) fn box2_to_dbu(&self, b: &Box2) -> Option<[i64; 4]> {
        Some([
            self.encode_i64(b.x0())?,
            self.encode_i64(b.y0())?,
            self.encode_i64(b.x1())?,
            self.encode_i64(b.y1())?,
        ])
    }
    pub(crate) fn dbu_to_box2(&self, ctx: &mut GeomContext, b: [i64; 4]) -> Result<Box2> {
        let p0 = Point::new(&self.dbu * &Num::from(b[0]), &self.dbu * &Num::from(b[1]));
        let p1 = Point::new(&self.dbu * &Num::from(b[2]), &self.dbu * &Num::from(b[3]));
        Ok(Box2::new(ctx, p0, p1)?)
    }
    pub(crate) fn validate_box(&self, b: &Box2) -> Result<CheckedBox> {
        let items = [
            (b.x0(), "xmin", 0_u64),
            (b.y0(), "ymin", 0_u64),
            (b.x1(), "xmax", 0_u64),
            (b.y1(), "ymax", 0_u64),
        ];
        let mut coords = [0_i32; 4];
        let mut first_off: Option<(&Num, &'static str, u64)> = None;
        let mut off_count = 0_u64;
        let mut first_overflow: Option<&Num> = None;
        for (idx, field) in items.into_iter().enumerate() {
            match self.check_scalar(field.0) {
                ScalarCheck::Ok(v) => coords[idx] = v,
                ScalarCheck::OffGrid => {
                    first_off = Some(first_off.map_or(field, |prev| field.min(prev)));
                    off_count += 1;
                }
                ScalarCheck::Overflow => {
                    first_overflow.get_or_insert(field.0);
                }
            }
        }
        if let Some((value, field, index)) = first_off {
            return Err(Diagnostic::error(codes::E8_1, "off-grid scalar")
                .with_extra("value", value)
                .with_extra("field", field)
                .with_extra("index", &Num::from(index))
                .with_extra("count", &Num::from(off_count))
                .into());
        }
        if let Some(value) = first_overflow {
            return Err(Diagnostic::error(
                codes::E8_2,
                "coordinate outside signed 32-bit DBU range",
            )
            .with_extra("value", value)
            .with_extra("dbu", &self.dbu)
            .into());
        }
        Ok(CheckedBox(coords))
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

    /// Integer DBU equivalent of [`Self::outward`] when `step` is an `i64` multiple of `dbu`.
    pub(crate) fn outward_dbu(&self, b: [i64; 4]) -> Option<[i64; 4]> {
        let k = self.step_in_dbu?;
        if k == 1 {
            return Some(b);
        }
        let floor = |x: i64| x.div_euclid(k).checked_mul(k);
        let ceil = |x: i64| x.checked_neg()?.div_euclid(k).checked_mul(k)?.checked_neg();
        Some([floor(b[0])?, floor(b[1])?, ceil(b[2])?, ceil(b[3])?])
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
        let mut overflow = None;
        for field in fields {
            if range_check {
                match self.check_scalar(field.0) {
                    ScalarCheck::Ok(_) => {}
                    ScalarCheck::OffGrid => {
                        first = Some(first.map_or(field, |prev| field.min(prev)));
                        count += 1;
                    }
                    ScalarCheck::Overflow => {
                        overflow.get_or_insert(field.0);
                    }
                }
            } else if !self.on_grid(field.0) {
                first = Some(first.map_or(field, |prev| field.min(prev)));
                count += 1;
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
        if let Some(value) = overflow {
            return Err(Diagnostic::error(
                codes::E8_2,
                "coordinate outside signed 32-bit DBU range",
            )
            .with_extra("value", value)
            .with_extra("dbu", &self.dbu)
            .into());
        }
        Ok(())
    }

    pub(crate) fn vertices(&self, ctx: &mut GeomContext, r: &Region, cut: bool) -> Result<()> {
        let contours = r.contours(ctx)?;
        let mut bad = BTreeSet::new();
        let mut range = Ok(());
        for (p, _) in contours.edges() {
            match (self.check_scalar(&p.x), self.check_scalar(&p.y)) {
                (ScalarCheck::OffGrid, _) | (_, ScalarCheck::OffGrid) => {
                    bad.insert(p);
                }
                (ScalarCheck::Ok(_), ScalarCheck::Ok(_)) => {}
                (ScalarCheck::Overflow, _) => {
                    if range.is_ok() {
                        range = self.encode(&p.x).map(|_| ());
                    }
                }
                (_, ScalarCheck::Overflow) => {
                    if range.is_ok() {
                        range = self.encode(&p.y).map(|_| ());
                    }
                }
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

    // Spec 8.2.5: later off-grid field (E8-1) takes precedence over earlier DBU overflow (E8-2).
    #[test]
    fn validate_box_prioritizes_off_grid_over_overflow() -> Result<()> {
        let dbu = Num::ratio(1, 1000).unwrap();
        let step = Num::ratio(5, 1000).unwrap();
        let g = Grid::new(dbu.clone(), step, UnitSpec::Generated)?;
        let mut ctx = GeomContext::default();

        // Valid box on 5 nm grid.
        let ok = Box2::new(
            &mut ctx,
            Point::new(Num::ratio(-15, 1000).unwrap(), Num::ratio(0, 1).unwrap()),
            Point::new(Num::ratio(25, 1000).unwrap(), Num::ratio(100, 1000).unwrap()),
        )?;
        assert_eq!(g.validate_box(&ok)?, CheckedBox([-15, 0, 25, 100]));

        // xmin overflows i32 DBU (on-grid: -2_147_483_650 is divisible by 5), ymax is off-grid -> E8-1 must win!
        let overflow_on_grid = &dbu * &Num::from(i64::from(i32::MIN) - 2);
        let off_grid = Num::ratio(3, 1000).unwrap();
        let mixed = Box2::new(
            &mut ctx,
            Point::new(overflow_on_grid.clone(), Num::ZERO),
            Point::new(Num::ZERO, off_grid),
        )?;
        let err = g.validate_box(&mixed).unwrap_err();
        assert_eq!(err.diagnostic().unwrap().code.as_str(), "E8-1");

        // All on-grid, xmin overflows -> E8-2.
        let only_overflow = Box2::new(
            &mut ctx,
            Point::new(overflow_on_grid, Num::ZERO),
            Point::new(Num::ZERO, Num::ratio(5, 1000).unwrap()),
        )?;
        let err = g.validate_box(&only_overflow).unwrap_err();
        assert_eq!(err.diagnostic().unwrap().code.as_str(), "E8-2");
        Ok(())
    }
}
