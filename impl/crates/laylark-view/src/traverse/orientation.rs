//! Exact unit-scale GDS placements. Rows and columns are signed unit vectors.
use crate::{Error, Result};
use laylark_gds::{ReadPolicy, real8::Real8};
use laylark_num::Num;
use laylark_record::Transform;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Orientation([i8; 4]);

impl Default for Orientation {
    fn default() -> Self {
        Self([1, 0, 0, 1])
    }
}

impl Orientation {
    /// Row-major local-to-root linear map, with translation applied afterwards.
    pub fn new(matrix: [i8; 4]) -> Result<Self> {
        let [a, b, c, d] = matrix;
        let unit = |x: i8| matches!(x, -1 | 1);
        if (unit(a) && unit(d) && b == 0 && c == 0) || (unit(b) && unit(c) && a == 0 && d == 0) {
            Ok(Self(matrix))
        } else {
            Err(Error::Reduce)
        }
    }

    pub fn matrix(self) -> [i8; 4] {
        self.0
    }

    pub fn reflected(self) -> bool {
        let [a, b, c, d] = self.0;
        a * d - b * c < 0
    }

    pub fn apply(self, offset: [i64; 2], point: [i64; 2]) -> Result<[i64; 2]> {
        let [a, b, c, d] = self.0;
        let coord = |u: i8, v: i8, t: i64| {
            let n = i128::from(t)
                + i128::from(u) * i128::from(point[0])
                + i128::from(v) * i128::from(point[1]);
            i64::try_from(n).map_err(|_| Error::Reduce)
        };
        Ok([coord(a, b, offset[0])?, coord(c, d, offset[1])?])
    }

    /// Reflect local Y first, then rotate. Absolute ANGLE drops the
    /// parent's rotation but still inherits its reflection. Every admitted
    /// magnification is one, so absolute and relative MAG coincide.
    pub fn child(self, t: Transform) -> Result<Self> {
        if t.flags & !0x8006 != 0 {
            return Err(Error::Reduce);
        }
        if t == Transform::default() {
            return Ok(self);
        }
        let real = |bytes| {
            Real8::from_bytes_with_policy(bytes, ReadPolicy::TapeoutCompat)
                .and_then(|r| r.to_num())
                .map_err(|_| Error::Reduce)
        };
        if let Some(bits) = t.mag
            && real(bits)? != Num::ONE
        {
            return Err(Error::Reduce);
        }
        let angle = match t.angle {
            None => 0,
            Some(bits) => real(bits)?
                .rem(&360.into())
                .map_err(|_| Error::Reduce)?
                .to_i64()
                .ok_or(Error::Reduce)?
                .rem_euclid(360),
        };
        let (cos, sin) = match angle {
            0 => (1, 0),
            90 => (0, 1),
            180 => (-1, 0),
            270 => (0, -1),
            _ => return Err(Error::Reduce),
        };
        let mirror = if t.flags & 0x8000 != 0 { -1 } else { 1 };
        if t.flags & 2 != 0 {
            // The absolute angle is measured in root axes even when the
            // parent is mirrored. Only the reflection parity composes.
            let parity = if self.reflected() { -mirror } else { mirror };
            return Ok(Self([cos, -sin * parity, sin, cos * parity]));
        }
        let [a, b, c, d] = self.0;
        Ok(Self([
            a * cos + b * sin,
            (b * cos - a * sin) * mirror,
            c * cos + d * sin,
            (d * cos - c * sin) * mirror,
        ]))
    }
}
