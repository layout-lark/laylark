use std::io;

use laylark_compare::{CompareError, ExitCode, Side};
use laylark_gds::{GdsError, reader::ByteSource};

use super::{fixture::*, *};

struct ShortSource<'a>(&'a [u8]);

impl ByteSource for ShortSource<'_> {
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<usize> {
        let start = usize::try_from(offset).unwrap().min(self.0.len());
        let n = out.len().min(3).min(self.0.len() - start);
        out[..n].copy_from_slice(&self.0[start..start + n]);
        Ok(n)
    }
}

#[test]
fn strict_scan_and_limits_are_distinct_from_inequivalence() -> TestResult {
    let name = b"TOP";
    let a = library(&header(), &[cell(name, None, &[])]).0;
    let b = ShortSource(&a);
    let pair = |right, limits| {
        compare_record(Input::Source(&b), right, RecordScope::Library, None, limits)
    };
    assert_eq!(pair(Input::Slice(&a), LIMITS)?.status(), RecordStatus::Equivalent);
    let invalid = [
        a[..a.len() - 4].to_vec(),
        library(&header(), &[cell(name, None, &[]), cell(name, None, &[])]).0,
        library(&[&header()[..3], &[short(Kind::Format, 1)], &header()[3..]].concat(), &[]).0,
        single(&element(
            Kind::Boundary,
            &[short(Kind::Layer, 0), short(Kind::DataType, 0), xy(RECT), xy(RECT)],
        )),
        single(&element(
            Kind::SRef,
            &[ascii(Kind::ReferenceName, b"R"), short(Kind::Transform, 1), xy(&[[0, 0]])],
        )),
        single(&element(
            Kind::SRef,
            &[
                ascii(Kind::ReferenceName, b"R"),
                short(Kind::Transform, 0),
                bytes(Kind::Magnification, &[0x41, 0, 0, 0, 0, 0, 0, 0]),
                xy(&[[0, 0]]),
            ],
        )),
        [&a[..a.len() - 4], &[0, 4, 0x3c, 0], &a[a.len() - 4..]].concat(),
        changed_data_type(&a),
        library(
            &header(),
            &[cell(
                name,
                None,
                &[vec![short(Kind::PropertyAttribute, 0), ascii(Kind::PropertyValue, b"P")]],
            )],
        )
        .0,
    ];
    for bytes in &invalid {
        let error = pair(Input::Slice(bytes), LIMITS).unwrap_err();
        assert_eq!(error.exit_code(), ExitCode::Invalid);
        assert!(
            matches!(error, CompareError::Input { side: Side::Right, source: GdsError::Invalid { code, .. }}
            if code.to_string() == "E10-4")
        );
    }
    for limits in [
        RecordLimits { max_model_bytes: 0, ..LIMITS },
        RecordLimits { read: ReadLimits { max_records: 0, ..LIMITS.read }, ..LIMITS },
    ] {
        assert_eq!(
            pair(Input::Slice(&a), limits).unwrap_err().exit_code(),
            ExitCode::ResourceAbort
        );
    }
    Ok(())
}

fn changed_data_type(original: &[u8]) -> Vec<u8> {
    let mut bytes = original.to_vec();
    bytes[3] = 4;
    bytes
}

#[test]
fn large_xy_and_property_streams_keep_record_sensitivity() -> TestResult {
    let mut points: Vec<_> = (0..8190).map(|x| [x, x % 7]).collect();
    points.push(points[0]);
    let mut fields =
        vec![short(Kind::Layer, u16::MAX), short(Kind::DataType, u16::MAX), xy(&points)];
    let value = vec![b'p'; 65_530];
    for attr in 1..=5 {
        fields.extend([short(Kind::PropertyAttribute, attr), ascii(Kind::PropertyValue, &value)]);
    }
    let a = single(&element(Kind::Boundary, &fields));
    let original = Input::Slice(&a);
    let b = ShortSource(&a);
    assert_eq!(
        compare_record(original, Input::Source(&b), RecordScope::Library, None, LIMITS)?.status(),
        RecordStatus::Equivalent
    );
    fields.last_mut().unwrap().1[65_529] = b'q';
    let b = single(&element(Kind::Boundary, &fields));
    for (left, right) in [(&a, &b), (&b, &a)] {
        let report = library_report(left, right);
        let difference = report.difference.unwrap();
        assert_eq!(difference.field, Kind::PropertyValue);
        assert_ne!(difference.left.unwrap().value, difference.right.unwrap().value);
    }
    Ok(())
}
