use std::sync::Arc;

use laylark_diag::codes;
use laylark_num::Num;

use crate::meter::count;
use crate::shapes::check_string;
use crate::{GeomContext, GeomError, GeomResult, Orient, PathEnd};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Content {
    Text(Arc<str>),
    Bytes(Arc<[u8]>),
}

/// Preserve the distinction between a language string and raw logical GDS bytes (10.4.3).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordString(Content);

impl RecordString {
    pub fn utf8(ctx: &mut GeomContext, text: &str) -> GeomResult<Self> {
        check_string(ctx, text)?;
        Ok(Self(Content::Text(Arc::from(text))))
    }

    pub fn bytes(ctx: &mut GeomContext, bytes: &[u8]) -> GeomResult<Self> {
        ctx.work(count(bytes.len()))?;
        if bytes.len().is_multiple_of(2) && bytes.last() == Some(&0) {
            return Err(GeomError::invalid(
                codes::E6_6,
                "even-length byte string ending in zero cannot round-trip",
            ));
        }
        if bytes.len() > 65530 {
            return Err(GeomError::invalid(
                codes::E6_6,
                format!("byte string is {} bytes; the limit after padding is 65530", bytes.len()),
            ));
        }
        Ok(Self(Content::Bytes(Arc::from(bytes))))
    }

    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Content::Text(s) => s.as_bytes(),
            Content::Bytes(b) => b,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        if let Content::Text(s) = &self.0 { Some(s) } else { None }
    }
}

/// Unique attribute numbers, in original order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Properties(Arc<[(u16, RecordString)]>);

impl Properties {
    pub fn new(ctx: &mut GeomContext, pairs: &[(u16, RecordString)]) -> GeomResult<Self> {
        let n = count(pairs.len());
        ctx.work(n)?;
        if n > 65536 {
            return Err(GeomError::invalid(codes::E6_6, "repeated property attribute number"));
        }
        // Sort only the temporary ids so that the returned properties retain source order.
        ctx.with_scratch(n * 2, |_| {
            let mut ids: Vec<_> = pairs.iter().map(|p| p.0).collect();
            ids.sort_unstable();
            if ids.windows(2).any(|w| w[0] == w[1]) {
                return Err(GeomError::invalid(codes::E6_6, "repeated property attribute number"));
            }
            Ok(())
        })?;
        Ok(Self(Arc::from(pairs)))
    }

    pub fn as_slice(&self) -> &[(u16, RecordString)] {
        &self.0
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecordFields {
    elflags: Option<u16>,
    plex: Option<i32>,
    props: Option<Properties>,
}

impl RecordFields {
    pub fn new(
        elflags: Option<u16>,
        plex: Option<i32>,
        props: Option<Properties>,
    ) -> GeomResult<Self> {
        if elflags.is_some_and(|f| f & !3 != 0) {
            return Err(GeomError::invalid(codes::E6_6, "elflags sets reserved bits"));
        }
        Ok(Self { elflags, plex, props })
    }

    pub fn elflags(&self) -> Option<u16> {
        self.elflags
    }
    pub fn plex(&self) -> Option<i32> {
        self.plex
    }
    pub fn props(&self) -> Option<&Properties> {
        self.props.as_ref()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TextFields {
    pub presentation: Option<u16>,
    pub pathtype: Option<PathEnd>,
    pub width: Option<Num>,
    pub reflect: bool,
    pub abs_mag: bool,
    pub abs_angle: bool,
    pub mag: Option<Num>,
    pub angle: Option<Num>,
}

impl TextFields {
    pub(super) fn check(&self, ctx: &mut GeomContext) -> GeomResult<()> {
        for n in [&self.width, &self.mag, &self.angle].into_iter().flatten() {
            ctx.bits(n.bit_size())?;
        }
        if self.presentation.is_some_and(|p| p & !0x3f != 0) {
            return Err(GeomError::invalid(codes::E6_6, "presentation sets reserved bits"));
        }
        if self.mag.as_ref().is_some_and(|m| !m.is_positive() || !real8_exact(m)) {
            return Err(GeomError::invalid(
                codes::E6_6,
                "mag must be positive and exactly representable in REAL8",
            ));
        }
        if self.angle.as_ref().is_some_and(|a| !real8_exact(a)) {
            return Err(GeomError::invalid(
                codes::E6_6,
                "angle must be exactly representable in REAL8",
            ));
        }
        Ok(())
    }

    pub(super) fn oriented(&self, ctx: &mut GeomContext, orient: Orient) -> GeomResult<Self> {
        let mut out = self.clone();
        if orient != Orient::R0 {
            out.reflect ^= orient.mirrored();
            if !self.abs_angle {
                let angle = self.angle.as_ref().unwrap_or(&Num::ZERO);
                ctx.bits(angle.bit_size())?;
                let base = Num::from(orient.degrees());
                let sum =
                    ctx.temporary(if orient.mirrored() { &base - angle } else { &base + angle })?;
                let result = ctx.number(sum.rem(&Num::from(360)).expect("nonzero modulus"))?;
                if !real8_exact(&result) {
                    return Err(GeomError::invalid(
                        codes::E6_6,
                        "transformed angle is not exactly representable in REAL8",
                    ));
                }
                out.angle = Some(result);
            }
        }
        Ok(out)
    }
}

/// A nonzero REAL8 is mantissa × 2^(4e−56), with 2^52 ≤ mantissa < 2^56 and −64 ≤ e ≤ 63.
/// This checks representability only; no bytes are encoded (spec 10.2.5).
pub(crate) fn real8_exact(x: &Num) -> bool {
    if x.is_zero() {
        return true;
    }
    // The finest possible quantum is 2^-312, and |x| < 2^252.
    if x.bit_size() > 313 {
        return false;
    }
    let p = x.numerator().abs();
    let q = x.denominator();
    let d = i32::try_from(q.bit_size() - 1).expect("bounded exponent");
    let power = |bits: i32| Num::ONE.shl(&Num::from(bits), 314).expect("bounded positive power");
    if q != power(d) {
        return false;
    }
    let high = i32::try_from(p.bit_size() - 1).expect("bounded numerator") - d;
    let e = high.div_euclid(4) + 1;
    if !(-64..=63).contains(&e) {
        return false;
    }
    let excess = d + 4 * e - 56;
    excess <= 0 || p.rem(&power(excess)).expect("positive divisor").is_zero()
}
