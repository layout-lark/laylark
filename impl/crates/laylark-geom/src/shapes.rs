//! Basic shape fields and construction (spec 6.2).

mod bounds;
pub(crate) use bounds::midpoint;
pub use bounds::{Box2, Point};

use std::sync::Arc;

use laylark_diag::{ErrorCode, codes};
use laylark_num::Num;

use crate::meter::count;
use crate::{GeomContext, GeomError, GeomResult, Transform};

pub(crate) type Points = Arc<Vec<Point>>;

pub(crate) fn copy_points(ctx: &mut GeomContext, points: &[Point]) -> GeomResult<Points> {
    ctx.points(points)?;
    ctx.vertices(count(points.len()))?;
    Ok(Arc::new(points.to_vec()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Polygon(Points);

impl Polygon {
    /// Remove exactly one terminal closure sentinel before the length check (spec 6.2.2).
    pub fn new(ctx: &mut GeomContext, points: &[Point]) -> GeomResult<Self> {
        let open = match points.split_last() {
            Some((last, rest)) if points.first() == Some(last) => rest,
            _ => points,
        };
        if open.len() < 3 {
            return Err(GeomError::invalid(
                codes::E6_3,
                "polygon needs at least three vertices after removing one closure point",
            ));
        }
        Ok(Self(copy_points(ctx, open)?))
    }

    pub fn points(&self) -> &[Point] {
        &self.0
    }

    pub fn bbox(&self, ctx: &mut GeomContext) -> GeomResult<Box2> {
        Box2::around(ctx, &self.0)
    }

    pub fn transformed(&self, ctx: &mut GeomContext, transform: &Transform) -> GeomResult<Self> {
        // The stored sequence is already open; a second call to the constructor could strip a repeat.
        Ok(Self(transform.points(ctx, &self.0)?))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum PathEnd {
    #[default]
    Flush = 0,
    Round = 1,
    HalfWidth = 2,
    Custom = 4,
}

impl TryFrom<i64> for PathEnd {
    type Error = GeomError;
    fn try_from(value: i64) -> GeomResult<Self> {
        Self::decode(value, codes::E6_3)
    }
}

impl PathEnd {
    /// Record-level constructors diagnose an invalid field as E6-6 (6.2.7).
    pub fn from_record(value: i64) -> GeomResult<Self> {
        Self::decode(value, codes::E6_6)
    }

    fn decode(value: i64, code: ErrorCode) -> GeomResult<Self> {
        match value {
            0 => Ok(Self::Flush),
            1 => Ok(Self::Round),
            2 => Ok(Self::HalfWidth),
            4 => Ok(Self::Custom),
            _ => Err(GeomError::invalid(code, "pathtype must be 0, 1, 2 or 4")),
        }
    }
}

/// Source field presence is significant for a path record (6.2.7).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PathFields {
    pub width: Option<Num>,
    pub pathtype: Option<PathEnd>,
    pub bgnext: Option<Num>,
    pub endext: Option<Num>,
}

impl PathFields {
    pub(crate) fn check_numbers(&self, ctx: &mut GeomContext) -> GeomResult<()> {
        for num in [&self.width, &self.bgnext, &self.endext].into_iter().flatten() {
            ctx.bits(num.bit_size())?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PathInner {
    points: Points,
    fields: PathFields,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path(Box<PathInner>);

impl Path {
    pub fn new(
        ctx: &mut GeomContext,
        points: &[Point],
        width: Num,
        pathtype: PathEnd,
        bgnext: Num,
        endext: Num,
    ) -> GeomResult<Self> {
        if points.len() < 2 || width.is_negative() {
            return Err(GeomError::invalid(
                codes::E6_3,
                "path needs at least two points and a nonnegative width",
            ));
        }
        if pathtype != PathEnd::Custom && (!bgnext.is_zero() || !endext.is_zero()) {
            return Err(GeomError::invalid(codes::E6_3, "nonzero extensions require pathtype 4"));
        }
        let fields = PathFields {
            width: Some(width),
            pathtype: Some(pathtype),
            bgnext: Some(bgnext),
            endext: Some(endext),
        };
        fields.check_numbers(ctx)?;
        Ok(Self(Box::new(PathInner { points: copy_points(ctx, points)?, fields })))
    }

    pub fn points(&self) -> &[Point] {
        &self.0.points
    }
    pub fn fields(&self) -> &PathFields {
        &self.0.fields
    }

    pub fn transformed(&self, ctx: &mut GeomContext, transform: &Transform) -> GeomResult<Self> {
        Ok(Self(Box::new(PathInner {
            points: transform.points(ctx, &self.0.points)?,
            fields: self.0.fields.clone(),
        })))
    }
}

pub(crate) fn check_string(ctx: &mut GeomContext, text: &str) -> GeomResult<()> {
    ctx.work(count(text.len()))?;
    if text.contains('\0') {
        return Err(GeomError::invalid(codes::E6_6, "text contains the illegal character NUL"));
    }
    // The record payload limit is even, so adding the padding byte cannot exceed it if len fits.
    if text.len() > 65530 {
        return Err(GeomError::invalid(
            codes::E6_6,
            format!("text is {} UTF-8 bytes; the limit after padding is 65530 bytes", text.len()),
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextAlign {
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    MiddleCenter,
    MiddleRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl TextAlign {
    pub fn parse_align(s: &str) -> GeomResult<Self> {
        Ok(match s {
            "tl" => Self::TopLeft,
            "tc" => Self::TopCenter,
            "tr" => Self::TopRight,
            "ml" => Self::MiddleLeft,
            "mc" => Self::MiddleCenter,
            "mr" => Self::MiddleRight,
            "bl" => Self::BottomLeft,
            "bc" => Self::BottomCenter,
            "br" => Self::BottomRight,
            _ => {
                return Err(GeomError::invalid(
                    codes::E6_3,
                    format!(
                        "invalid text align '{s}': expected one of \"tl\", \"tc\", \"tr\", \"ml\", \"mc\", \"mr\", \"bl\", \"bc\", \"br\""
                    ),
                ));
            }
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "tl",
            Self::TopCenter => "tc",
            Self::TopRight => "tr",
            Self::MiddleLeft => "ml",
            Self::MiddleCenter => "mc",
            Self::MiddleRight => "mr",
            Self::BottomLeft => "bl",
            Self::BottomCenter => "bc",
            Self::BottomRight => "br",
        }
    }

    /// GDSII `PRESENTATION` bits `(vertical << 2) | horizontal` with Font 0 (`0x0000..=0x000a`).
    pub const fn presentation_bits(self) -> u16 {
        match self {
            Self::TopLeft => 0x0000,
            Self::TopCenter => 0x0001,
            Self::TopRight => 0x0002,
            Self::MiddleLeft => 0x0004,
            Self::MiddleCenter => 0x0005,
            Self::MiddleRight => 0x0006,
            Self::BottomLeft => 0x0008,
            Self::BottomCenter => 0x0009,
            Self::BottomRight => 0x000a,
        }
    }

    pub const fn from_presentation(bits: u16) -> Option<Self> {
        match bits {
            0x0000 => Some(Self::TopLeft),
            0x0001 => Some(Self::TopCenter),
            0x0002 => Some(Self::TopRight),
            0x0004 => Some(Self::MiddleLeft),
            0x0005 => Some(Self::MiddleCenter),
            0x0006 => Some(Self::MiddleRight),
            0x0008 => Some(Self::BottomLeft),
            0x0009 => Some(Self::BottomCenter),
            0x000a => Some(Self::BottomRight),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TextInner {
    position: Point,
    text: Arc<str>,
    height: Option<Num>,
    angle: Option<Num>,
    align: Option<TextAlign>,
    reflect: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text(Box<TextInner>);

impl Text {
    pub fn new(ctx: &mut GeomContext, position: Point, text: &str) -> GeomResult<Self> {
        Self::with_options(ctx, position, text, None, None, None, false)
    }

    pub fn with_options(
        ctx: &mut GeomContext,
        position: Point,
        text: &str,
        height: Option<Num>,
        angle: Option<Num>,
        align: Option<TextAlign>,
        reflect: bool,
    ) -> GeomResult<Self> {
        ctx.point(&position)?;
        check_string(ctx, text)?;
        if let Some(h) = &height {
            ctx.bits(h.bit_size())?;
            if !h.is_positive() {
                return Err(GeomError::invalid(codes::E6_3, "text height must be positive"));
            }
            if !crate::records::real8_exact(h) {
                return Err(GeomError::invalid(
                    codes::E6_6,
                    "text height must be exactly representable in REAL8",
                ));
            }
        }
        let angle = match angle {
            Some(a) => {
                ctx.bits(a.bit_size())?;
                let norm = ctx.number(a.rem(&Num::from(360)).expect("nonzero modulus"))?;
                if !crate::records::real8_exact(&norm) {
                    return Err(GeomError::invalid(
                        codes::E6_6,
                        "text angle must be exactly representable in REAL8",
                    ));
                }
                (!norm.is_zero()).then_some(norm)
            }
            None => None,
        };
        Ok(Self(Box::new(TextInner {
            position,
            text: Arc::from(text),
            height,
            angle,
            align,
            reflect,
        })))
    }

    pub fn position(&self) -> &Point {
        &self.0.position
    }
    pub fn text(&self) -> &str {
        &self.0.text
    }
    pub fn height(&self) -> Option<&Num> {
        self.0.height.as_ref()
    }
    pub fn angle(&self) -> Option<&Num> {
        self.0.angle.as_ref()
    }
    pub fn align(&self) -> Option<TextAlign> {
        self.0.align
    }
    pub fn reflect(&self) -> bool {
        self.0.reflect
    }
    pub fn is_plain(&self) -> bool {
        self.0.height.is_none()
            && self.0.angle.is_none()
            && self.0.align.is_none()
            && !self.0.reflect
    }
    pub fn to_text_fields(&self) -> crate::TextFields {
        crate::TextFields {
            presentation: self.0.align.map(TextAlign::presentation_bits),
            pathtype: None,
            width: None,
            reflect: self.0.reflect,
            abs_mag: false,
            abs_angle: false,
            mag: self.0.height.clone(),
            angle: self.0.angle.clone(),
        }
    }

    pub fn bbox(&self, ctx: &mut GeomContext) -> GeomResult<Box2> {
        Box2::new(ctx, self.0.position.clone(), self.0.position.clone())
    }

    pub fn transformed(&self, ctx: &mut GeomContext, transform: &Transform) -> GeomResult<Self> {
        let position = transform.apply(ctx, &self.0.position)?;
        if self.is_plain() || transform.orient == crate::Orient::R0 {
            return Ok(Self(Box::new(TextInner {
                position,
                text: self.0.text.clone(),
                height: self.0.height.clone(),
                angle: self.0.angle.clone(),
                align: self.0.align,
                reflect: self.0.reflect,
            })));
        }
        let orient = transform.orient;
        let reflect = self.0.reflect ^ orient.mirrored();
        let base_angle = self.0.angle.as_ref().unwrap_or(&Num::ZERO);
        ctx.bits(base_angle.bit_size())?;
        let rot = Num::from(orient.degrees());
        let sum =
            ctx.temporary(if orient.mirrored() { &rot - base_angle } else { &rot + base_angle })?;
        let norm = ctx.number(sum.rem(&Num::from(360)).expect("nonzero modulus"))?;
        if !crate::records::real8_exact(&norm) {
            return Err(GeomError::invalid(
                codes::E6_6,
                "transformed angle is not exactly representable in REAL8",
            ));
        }
        Ok(Self(Box::new(TextInner {
            position,
            text: self.0.text.clone(),
            height: self.0.height.clone(),
            angle: (!norm.is_zero()).then_some(norm),
            align: self.0.align,
            reflect,
        })))
    }
}
