//! Property-bearing and external elements retain their W04 record framing.
use super::*;
use laylark_gds::{
    ByteRange, ReadPolicy,
    reader::{Input as GdsInput, RawReader, ReadLimits},
    real8::Real8,
    record::RecordKind as K,
};
use laylark_record::PathEnds;

const INVALID: Error = Error::Protocol("invalid raw element");

/// Decoded optional GDSII TEXT display attributes from a raw element record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextAttrs {
    pub presentation: Option<u16>,
    pub reflect: bool,
    pub abs_mag: bool,
    pub abs_angle: bool,
    pub mag: Option<f64>,
    pub angle: Option<f64>,
}

impl TextAttrs {
    pub fn is_empty(&self) -> bool {
        self.presentation.is_none()
            && !self.reflect
            && !self.abs_mag
            && !self.abs_angle
            && self.mag.is_none()
            && self.angle.is_none()
    }

    pub fn encode_wire(&self, out: &mut Vec<u8>) {
        let mut flags: u16 = 0;
        if self.mag.is_some() {
            flags |= 1;
        }
        if self.angle.is_some() {
            flags |= 2;
        }
        if self.presentation.is_some() {
            flags |= 4;
        }
        if self.reflect {
            flags |= 8;
        }
        if self.abs_mag {
            flags |= 16;
        }
        if self.abs_angle {
            flags |= 32;
        }
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&self.presentation.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.mag.unwrap_or(0.0).to_le_bytes());
        out.extend_from_slice(&self.angle.unwrap_or(0.0).to_le_bytes());
    }
}

pub(crate) fn real8_to_f64_with_policy(bytes: [u8; 8], policy: ReadPolicy) -> Option<f64> {
    let r = Real8::from_bytes_with_policy(bytes, policy).ok()?;
    let [head, a, b, c, d, e, f, g] = r.bytes();
    let mant = u64::from_be_bytes([0, a, b, c, d, e, f, g]);
    if mant == 0 {
        return Some(0.0);
    }
    let sign = if head & 0x80 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from(head & 0x7f) - 64;
    let val = sign * (mant as f64 / 72_057_594_037_927_936.0) * 16.0f64.powi(exp);
    val.is_finite().then_some(val)
}

#[allow(dead_code)]
pub(crate) fn real8_to_f64(bytes: [u8; 8]) -> Option<f64> {
    real8_to_f64_with_policy(bytes, ReadPolicy::TapeoutCompat)
}

/// Borrowed logical columns of a single raw record. Preserve the original bytes
/// alongside these fields for attributes, properties and transform readback.
pub struct Raw<'a> {
    pub kind: K,
    pub text: Option<&'a [u8]>,
    pub text_attrs: Option<TextAttrs>,
    pub presentation: Option<u16>,
    pub strans: Option<u16>,
    pub mag_bytes: Option<[u8; 8]>,
    pub angle_bytes: Option<[u8; 8]>,
    pub width: i32,
    pub ends: PathEnds,
    xy: &'a [[u8; 8]],
}

impl Raw<'_> {
    pub fn points(&self) -> impl ExactSizeIterator<Item = Point> + '_ {
        self.xy.iter().map(|&[x, y, z, w, i, j, k, l]| {
            [i32::from_be_bytes([x, y, z, w]), i32::from_be_bytes([i, j, k, l])]
        })
    }
}

fn once<T>(slot: &mut Option<T>, value: T) -> Result<()> {
    if slot.replace(value).is_some() {
        return Err(INVALID);
    }
    Ok(())
}

pub fn parse(bytes: &[u8], charge: impl FnMut() -> Result<()>) -> Result<Raw<'_>> {
    parse_with_policy(bytes, ReadPolicy::TapeoutCompat, charge)
}

pub fn parse_with_policy(
    bytes: &[u8],
    policy: ReadPolicy,
    mut charge: impl FnMut() -> Result<()>,
) -> Result<Raw<'_>> {
    let end = size(bytes.len())?;
    let mut reader = RawReader::new(
        GdsInput::Slice(bytes),
        ByteRange { start: 0, end },
        ReadLimits {
            max_bytes: end,
            max_records: end / 4,
            max_structures: 1,
            max_record_bytes: u16::MAX,
            max_reference_depth: 1,
        },
    );

    let (mut kind, mut xy, mut text) = (None, None, None);
    let (mut width, mut cap, mut a, mut b) = (None, None, None, None);
    let (mut presentation, mut strans, mut mag_bytes, mut angle_bytes) = (None, None, None, None);
    let mut ended = false;
    let mut remaining = bytes.len();
    while remaining != 0 {
        charge()?;
        let rec = reader.next_record().map_err(|_| INVALID)?.ok_or(INVALID)?;
        remaining = remaining.checked_sub(rec.bytes().len()).ok_or(INVALID)?;
        if ended {
            return Err(INVALID);
        }
        let payload = rec.payload();
        let int = || Ok::<_, Error>(i32::from_be_bytes(payload.try_into().map_err(|_| INVALID)?));
        let u16_val = || {
            Ok::<_, Error>(u16::from_be_bytes(payload.try_into().map_err(|_| INVALID)?))
        };
        let real8_bytes = || {
            let arr: [u8; 8] = payload.try_into().map_err(|_| INVALID)?;
            Real8::from_bytes_with_policy(arr, policy).map_err(|_| INVALID)?;
            Ok::<_, Error>(arr)
        };
        let borrow = |len| {
            let start = usize::try_from(rec.offset()).map_err(|_| INVALID)? + 4;
            bytes.get(start..).and_then(|p| p.get(..len)).ok_or(INVALID)
        };
        match rec.kind() {
            Some(k @ (K::Boundary | K::Box | K::Text | K::Path | K::Node | K::ARef | K::SRef)) => {
                if !payload.is_empty() || rec.offset() != 0 {
                    return Err(INVALID);
                }
                once(&mut kind, k)?;
            }
            Some(K::Width) => once(&mut width, int()?)?,
            Some(K::PathType) => once(&mut cap, u16_val()?)?,
            Some(K::BeginExtension) => once(&mut a, int()?)?,
            Some(K::EndExtension) => once(&mut b, int()?)?,
            Some(K::Presentation) => once(&mut presentation, u16_val()?)?,
            Some(K::Transform) => once(&mut strans, u16_val()?)?,
            Some(K::Magnification) => once(&mut mag_bytes, real8_bytes()?)?,
            Some(K::Angle) => once(&mut angle_bytes, real8_bytes()?)?,
            Some(K::Xy) => {
                let (pairs, rest) = borrow(payload.len())?.as_chunks::<8>();
                if !rest.is_empty() || pairs.is_empty() {
                    return Err(INVALID);
                }
                once(&mut xy, pairs)?;
            }
            Some(K::String) => {
                if kind != Some(K::Text) {
                    return Err(INVALID);
                }
                once(&mut text, borrow(rec.logical_bytes().ok_or(INVALID)?.len())?)?;
            }
            Some(K::EndElement) => {
                if !payload.is_empty() {
                    return Err(INVALID);
                }
                ended = true;
            }
            _ => {}
        }
    }
    if !ended {
        return Err(INVALID);
    }
    let kind = kind.ok_or(INVALID)?;
    let xy = xy.ok_or(INVALID)?;
    if kind == K::Text && (text.is_none() || xy.len() != 1) {
        return Err(INVALID);
    }
    if let Some(arr) = mag_bytes {
        let value = Real8::from_bytes_with_policy(arr, policy).map_err(|_| INVALID)?;
        if !value.is_positive()
            && !(policy == ReadPolicy::TapeoutCompat && kind == K::Text && value == Real8::ZERO)
        {
            return Err(INVALID);
        }
    }
    let ends = match cap.unwrap_or(0) {
        0 => PathEnds::Flush,
        1 => PathEnds::Round,
        2 => PathEnds::Square,
        4 => PathEnds::Extended { start: a.unwrap_or(0), end: b.unwrap_or(0) },
        _ => return Err(INVALID),
    };
    let text_attrs = if kind == K::Text {
        let flags = strans.unwrap_or(0);
        let mag = mag_bytes.and_then(|b| real8_to_f64_with_policy(b, policy)).filter(|&v| v > 0.0);
        let angle = angle_bytes.and_then(|b| real8_to_f64_with_policy(b, policy));
        let attrs = TextAttrs {
            presentation,
            reflect: (flags & 0x8000) != 0,
            abs_mag: (flags & 0x0004) != 0,
            abs_angle: (flags & 0x0002) != 0,
            mag,
            angle,
        };
        (!attrs.is_empty()).then_some(attrs)
    } else {
        None
    };
    Ok(Raw {
        kind,
        text,
        text_attrs,
        presentation,
        strans,
        mag_bytes,
        angle_bytes,
        width: width.unwrap_or(0),
        ends,
        xy,
    })
}

pub(super) fn decode(mesh: &mut Mesh<'_>, source: Source, bytes: &[u8]) -> Result<()> {
    let raw = parse(bytes, || mesh.consume(1))?;
    let mut points = Rows::new(mesh.budget, 8);
    points.room(raw.points().len())?;
    points.data.extend(raw.points());
    match raw.kind {
        K::Text => mesh.text_with_attrs(source, points.data[0], raw.text.ok_or(INVALID)?, raw.text_attrs),
        K::Boundary | K::Box => mesh.polygon(source, &points.data),
        K::Path => path::decode(mesh, source, &points.data, raw.width, raw.ends),
        K::Node => Ok(()),
        _ => Err(INVALID),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_duplicate_fields_and_nonempty_end() {
        let opener = &[0, 4, 12, 0];
        let xy = &[0, 12, 16, 3, 0, 0, 0, 0, 0, 0, 0, 0];
        let string = &[0, 6, 25, 6, 65, 0];
        for field in [
            &opener[..],
            string,
            &[0, 8, 15, 3, 0, 0, 0, 2],
            &[0, 6, 33, 2, 0, 0],
            &[0, 8, 48, 3, 0, 0, 0, 1],
            &[0, 8, 49, 3, 0, 0, 0, 1],
        ] {
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(64).unwrap();
            for part in [opener.as_slice(), xy, string, field, field, &[0, 4, 17, 0]] {
                bytes.extend_from_slice(part);
            }
            assert!(matches!(
                parse(&bytes, || Ok(())),
                Err(Error::Protocol("invalid raw element"))
            ));
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(32).unwrap();
        for part in [opener.as_slice(), xy, string, &[0, 6, 17, 0, 0, 0]] {
            bytes.extend_from_slice(part);
        }
        assert!(parse(&bytes, || Ok(())).is_err());
    }

    #[test]
    fn parse_styled_text_attrs_and_wire_roundtrip() {
        fn rec(code: u8, ty: u8, data: &[u8]) -> Vec<u8> {
            let len = u16::try_from(4 + data.len()).unwrap();
            [&len.to_be_bytes()[..], &[code, ty], data].concat()
        }
        let bytes = [
            rec(0x0c, 0, &[]),                               // TEXT
            rec(0x0d, 2, &1u16.to_be_bytes()),               // LAYER
            rec(0x16, 2, &0u16.to_be_bytes()),               // TEXTTYPE
            rec(0x17, 1, &0x0005u16.to_be_bytes()),          // PRESENTATION (middle, center)
            rec(0x1a, 1, &0x8006u16.to_be_bytes()),          // STRANS (reflect + abs_mag + abs_angle)
            rec(0x1b, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]),   // MAG = 2.0
            rec(0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]),   // ANGLE = 90.0
            rec(0x10, 3, &[0, 0, 0, 100, 0xff, 0xff, 0xff, 0xce]), // XY (100, -50)
            rec(0x19, 6, b"CLK\0"),                          // STRING
            rec(0x11, 0, &[]),                               // ENDEL
        ]
        .concat();
        let parsed = parse(&bytes, || Ok(())).unwrap();
        assert_eq!(parsed.kind, K::Text);
        assert_eq!(parsed.text, Some(b"CLK".as_slice()));
        assert_eq!(parsed.points().collect::<Vec<_>>(), vec![[100, -50]]);
        let attrs = parsed.text_attrs.expect("styled text must populate text_attrs");
        assert_eq!(attrs.presentation, Some(5));
        assert!(attrs.reflect);
        assert!(attrs.abs_mag);
        assert!(attrs.abs_angle);
        assert_eq!(attrs.mag, Some(2.0));
        assert_eq!(attrs.angle, Some(90.0));

        let mut wire = Vec::new();
        attrs.encode_wire(&mut wire);
        assert_eq!(wire.len(), 20);
        assert_eq!(u16::from_le_bytes(wire[0..2].try_into().unwrap()), 63);
        assert_eq!(u16::from_le_bytes(wire[2..4].try_into().unwrap()), 5);
        assert_eq!(f64::from_le_bytes(wire[4..12].try_into().unwrap()), 2.0);
        assert_eq!(f64::from_le_bytes(wire[12..20].try_into().unwrap()), 90.0);
    }

    #[test]
    fn tapeout_compat_lazy_decode_matches_policy() {
        fn rec(code: u8, ty: u8, data: &[u8]) -> Vec<u8> {
            let len = u16::try_from(4 + data.len()).unwrap();
            [&len.to_be_bytes()[..], &[code, ty], data].concat()
        }
        let make_text = |mag: [u8; 8], angle: Option<[u8; 8]>| {
            let mut v = [
                rec(0x0c, 0, &[]),
                rec(0x0d, 2, &1u16.to_be_bytes()),
                rec(0x16, 2, &0u16.to_be_bytes()),
                rec(0x1a, 1, &0u16.to_be_bytes()),
                rec(0x1b, 5, &mag),
            ]
            .concat();
            if let Some(a) = angle {
                v.extend(rec(0x1c, 5, &a));
            }
            v.extend(rec(0x10, 3, &[0; 8]));
            v.extend(rec(0x19, 6, b"PIN\0"));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_sref = |mag: [u8; 8]| {
            [
                rec(0x0a, 0, &[]),
                rec(0x12, 6, b"C1"),
                rec(0x1a, 1, &0u16.to_be_bytes()),
                rec(0x1b, 5, &mag),
                rec(0x10, 3, &[0; 8]),
                rec(0x11, 0, &[]),
            ]
            .concat()
        };

        // TEXT MAG=0.0 (canonical zero), non-normalized zero 0x4000..., negative zero 0x8000...
        for zero in [
            [0x00, 0, 0, 0, 0, 0, 0, 0],
            [0x40, 0, 0, 0, 0, 0, 0, 0],
            [0x80, 0, 0, 0, 0, 0, 0, 0],
        ] {
            let bytes = make_text(zero, Some([0x40, 0, 0, 0, 0, 0, 0, 0]));
            let parsed = parse(&bytes, || Ok(())).expect("TapeoutCompat accepts TEXT MAG=0");
            assert_eq!(parsed.kind, K::Text);
            assert_eq!(parsed.mag_bytes, Some(zero));
            let attrs = parsed.text_attrs.expect("angle present");
            assert_eq!(attrs.mag, None);
            assert_eq!(attrs.angle, Some(0.0));
            assert!(parse_with_policy(&bytes, ReadPolicy::Strict, || Ok(())).is_err());
        }

        // Negative MAG on TEXT must still be rejected.
        let neg = make_text([0xc1, 0x10, 0, 0, 0, 0, 0, 0], None);
        assert!(parse(&neg, || Ok(())).is_err());

        // Non-zero unnormalized REAL8 on TEXT must still be rejected.
        let unnorm_nz = make_text([0x41, 0x01, 0, 0, 0, 0, 0, 0], None);
        assert!(parse(&unnorm_nz, || Ok(())).is_err());

        // SREF with MAG=0 or 0x4000... must still be rejected even in TapeoutCompat.
        assert!(parse(&make_sref([0; 8]), || Ok(())).is_err());
        assert!(parse(&make_sref([0x40, 0, 0, 0, 0, 0, 0, 0]), || Ok(())).is_err());
    }
}

impl Raw<'_> {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            K::Boundary | K::Box => "boundary",
            K::Path => "path",
            K::Text => "text",
            K::ARef => "aref",
            K::SRef => "sref",
            _ => "node",
        }
    }
}
