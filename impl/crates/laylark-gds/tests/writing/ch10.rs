//! Typed equivalents of the Chapter 10 prototype's canonical writer fixtures.

use super::*;
use laylark_gds::{
    real8::Real8,
    writer::{PathFields, Transform},
};
use laylark_testkit::try_read_text;

const DEFAULT_PATH: PathFields = PathFields { path_type: None, width: None };

#[test]
fn typed_full_library_matches_prototype_byte_for_byte() -> TestResult {
    let mut out = Writer::new(Vec::new());
    out.write_library_header(LibraryHeader {
        reference_libraries: Some([b"ref_a.lib", b""]),
        fonts: Some([b"font0", b"", b"", b"font3"]),
        attribute_table: Some(b"attrs.def"),
        generations: Some(5),
        ..header(b"LIB")?
    })?;
    out.begin_structure(structure(b"SUB"))?;
    out.write_element(plain(ElementBody::Boundary {
        layer: (1, 0),
        points: &[[0, 0], [10, 0], [10, 10], [0, 0]],
    }))?;
    out.end_structure()?;
    out.begin_structure(structure(b"TOP"))?;

    let properties = [(7, b"seven".as_slice()), (321, [b'x'; 130].as_slice())];
    let rotation = Real8::encode_exact(&Num::from(90))?;
    let mag = Real8::encode_exact(&Num::ratio(3, 2).expect("nonzero divisor"))?;
    let top = [
        Element {
            body: ElementBody::Boundary {
                layer: (1, 2),
                points: &[[0, 0], [30, 0], [30, 10], [10, 10], [10, 30], [0, 30], [0, 0]],
            },
            flags: Some(2),
            plex: Some(-7),
            properties: &properties,
        },
        Element {
            properties: &[(1, b"ab")],
            ..plain(ElementBody::Path {
                layer: (2, 3),
                points: &[[0, 0], [100, 0], [100, 50]],
                fields: PathFields { path_type: Some(4), width: Some(10) },
                begin_extension: Some(2),
                end_extension: Some(-3),
            })
        },
        plain(ElementBody::Path {
            layer: (2, 4),
            points: &[[0, 0], [0, 100]],
            fields: PathFields { path_type: Some(1), width: Some(6) },
            begin_extension: None,
            end_extension: None,
        }),
        plain(ElementBody::Path {
            layer: (2, 5),
            points: &[[0, 0], [7, 7]],
            fields: DEFAULT_PATH,
            begin_extension: None,
            end_extension: None,
        }),
        Element {
            flags: Some(1),
            plex: Some(3),
            ..plain(ElementBody::Box {
                layer: (4, 1),
                points: &[[0, 0], [5, 0], [5, 5], [0, 5], [0, 0]],
            })
        },
        plain(ElementBody::Node { layer: (5, 2), points: &[[1, 1], [2, 2]] }),
        plain(ElementBody::Text {
            layer: (6, 1),
            origin: [3, 4],
            text: b"HELLO",
            presentation: Some(0x15),
            fields: DEFAULT_PATH,
            transform: Some(Transform {
                flags: 0x8000,
                magnification: Some(mag),
                angle: Some(rotation),
            }),
        }),
        plain(ElementBody::Text {
            layer: (6, 2),
            origin: [-3, -4],
            text: b"A\0\0",
            presentation: None,
            fields: PathFields { path_type: Some(2), width: Some(-20) },
            transform: Some(Transform { flags: 6, ..Transform::default() }),
        }),
        Element {
            properties: &[(3, b"inst")],
            ..plain(ElementBody::SRef {
                target: b"SUB",
                origin: [5, 5],
                transform: Some(Transform {
                    flags: 0,
                    magnification: Some(Real8::encode_exact(&Num::from(2))?),
                    angle: Some(rotation),
                }),
            })
        },
        plain(ElementBody::SRef {
            target: b"SUB",
            origin: [-5, 7],
            transform: Some(Transform {
                flags: 0x8000,
                magnification: Some(Real8::encode_exact(
                    &Num::ratio(1, 2).expect("nonzero divisor"),
                )?),
                angle: Some(Real8::encode_exact(&Num::ratio(45, 2).expect("nonzero divisor"))?),
            }),
        }),
        plain(ElementBody::SRef { target: b"SUB", origin: [0, 0], transform: None }),
        plain(ElementBody::ARef {
            target: b"SUB",
            points: [[0, 0], [40, 0], [0, 90]],
            columns: 2,
            rows: 3,
            transform: None,
        }),
        plain(ElementBody::ARef {
            target: b"SUB",
            points: [[10, 10], [10, 90], [0, 10]],
            columns: 4,
            rows: 1,
            transform: Some(Transform { angle: Some(rotation), ..Transform::default() }),
        }),
    ];
    for element in top {
        out.write_element(element)?;
    }
    out.end_structure()?;
    out.end_library()?;
    let bytes = out.finish()?;
    if let Some(vectors) = try_read_text("impl/tools/difftest/drivers/gds/vectors.tsv") {
        let prototype = vectors
            .lines()
            .find_map(|line| {
                let mut fields = line.split('\t');
                (fields.next()? == "all_fields").then(|| fields.next()).flatten()
            })
            .ok_or("missing prototype full library")?;
        assert_eq!(bytes, corpus::decode_hex(prototype)?);
    }
    assert_eq!(roundtrip::copy(&bytes)?, bytes);
    record_equal!("writer/ch10-full.gds", &bytes)?;
    Ok(())
}

fn text(value: &[u8]) -> ElementBody<'_> {
    ElementBody::Text {
        layer: (65_535, 65_535),
        origin: [i32::MIN, i32::MAX],
        text: value,
        fields: DEFAULT_PATH,
        presentation: None,
        transform: None,
    }
}

#[test]
fn padding_and_wire_limits() -> TestResult {
    let long = vec![b'x'; 65_530];
    for value in
        [b"".as_slice(), b"A", b"AB", b"ABC", b"A\0\0", b"\0", b"\xff\xfe\x80", &long, &long[1..]]
    {
        let data = tiny(&[plain(text(value))])?;
        let mut reader = Reader::new(Input::Slice(&data), Scope::Library, roundtrip::LIMITS);
        let mut count = 0;
        while let Some(Event::Record { record, .. }) = reader.next_event()? {
            if record.kind() == Some(Kind::String) {
                assert_eq!(record.logical_bytes(), Some(value));
                assert_eq!(record.payload().len(), value.len().next_multiple_of(2));
                count += 1;
            }
        }
        assert_eq!(count, 1);
    }
    let max_points = vec![[0, 0]; 8191];
    let bytes = tiny(&[
        plain(ElementBody::Boundary { layer: (1, 0), points: &max_points }),
        plain(text(b"T")),
    ])?;
    assert_eq!(roundtrip::copy(&bytes)?, bytes);
    Ok(())
}

#[test]
fn optional_records_and_field_errors() -> Result<()> {
    let empty_path = plain(ElementBody::Path {
        layer: (1, 0),
        points: &[[0, 0], [1, 1]],
        fields: DEFAULT_PATH,
        begin_extension: None,
        end_extension: None,
    });
    let data = tiny(&[
        empty_path,
        plain(text(b"T")),
        plain(ElementBody::SRef { target: b"S", origin: [0, 0], transform: None }),
    ])?;
    let expected = {
        use Kind::*;
        [
            Header,
            BeginLibrary,
            LibraryName,
            Units,
            BeginStructure,
            StructureName,
            Path,
            Layer,
            DataType,
            Xy,
            EndElement,
            Text,
            Layer,
            TextType,
            Xy,
            String,
            EndElement,
            SRef,
            ReferenceName,
            Xy,
            EndElement,
            EndStructure,
            EndLibrary,
        ]
    };
    assert_eq!(wire(&data)?, expected);
    let oversized = vec![b'x'; 65_531];
    let points = vec![[0, 0]; 8192];
    for (body, code) in [
        (text(b"A\0"), "E10-6"),
        (text(&oversized), "E10-6"),
        (ElementBody::Node { layer: (0, 0), points: &[] }, "E10-2"),
        (ElementBody::Boundary { layer: (0, 0), points: &points }, "E10-2"),
        (
            ElementBody::ARef {
                target: b"S",
                points: [[0, 0]; 3],
                columns: 32768,
                rows: 1,
                transform: None,
            },
            "E10-5",
        ),
        (
            ElementBody::SRef {
                target: b"S",
                origin: [0, 0],
                transform: Some(Transform {
                    magnification: Some(Real8::encode_exact(&Num::ZERO)?),
                    ..Transform::default()
                }),
            },
            "E10-3",
        ),
        (
            ElementBody::Path {
                layer: (1, 0),
                points: &[[0, 0], [1, 1]],
                fields: DEFAULT_PATH,
                begin_extension: Some(1),
                end_extension: None,
            },
            "E10-4",
        ),
    ] {
        assert!(
            matches!(tiny(&[plain(body)]), Err(GdsError::Invalid { code: found, .. }) if found.id() == code)
        );
    }
    assert!(
        matches!(tiny(&[Element { properties: &[(7, b"a"), (7, b"b")], ..plain(text(b"")) }]), Err(GdsError::Invalid { code, .. }) if code.id() == "E10-6")
    );
    Ok(())
}
