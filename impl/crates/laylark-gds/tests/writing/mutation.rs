use super::*;
use laylark_gds::{
    real8::Real8,
    writer::{PathFields, Transform},
};

fn next(state: &mut u64) -> [u8; 8] {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    state.to_le_bytes()
}

#[test]
fn twenty_thousand_legal_libraries_round_trip() -> TestResult {
    let mut seed = 0x4c41_594c_4152_4b04;
    let mut recorded = Vec::new();
    let library = header(b"TEST")?;
    let mag = Real8::encode_exact(&Num::ratio(3, 2).expect("nonzero denominator"))?;
    let angle = Real8::encode_exact(&Num::from(90))?;
    for case in 0..20_000 {
        let [a, b, c, d, e, f, g, h] = next(&mut seed);
        let layer = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
        let attr = u16::from_be_bytes([e, f]);
        let width = i32::from_be_bytes([e, f, g, h]);
        let x = i32::from(i16::from_be_bytes([a, c]));
        let y = i32::from(i16::from_be_bytes([b, d]));
        let ring = [[x, y], [x + 4, y], [x + 4, y + 7], [x, y + 7], [x, y]];
        let array = [[x, y], [x + 5, y], [x, y + 3]];
        let string = [b'Q', a, 0];
        let props = [(attr, string.as_slice()), (attr.wrapping_add(1), b"x".as_slice())];
        let transform = (!e.is_multiple_of(2)).then_some(Transform {
            flags: if f.is_multiple_of(2) { 0 } else { 0x8006 },
            magnification: Some(mag),
            angle: (!h.is_multiple_of(2)).then_some(angle),
        });
        let body = match case % 7 {
            0 => ElementBody::Boundary { layer, points: &ring },
            1 => ElementBody::Box { layer, points: &ring },
            2 => ElementBody::Node { layer, points: &array },
            3 => ElementBody::Path {
                layer,
                points: &ring[..3],
                fields: PathFields { path_type: Some(4), width: Some(width) },
                begin_extension: Some(x),
                end_extension: Some(y),
            },
            4 => ElementBody::Text {
                layer,
                origin: [x, y],
                text: &string,
                presentation: Some(u16::from(g & 0x3f)),
                fields: PathFields::default(),
                transform,
            },
            5 => ElementBody::SRef { target: b"SUB", origin: [x, y], transform },
            _ => ElementBody::ARef {
                target: b"SUB",
                points: array,
                columns: u16::from(g) + 1,
                rows: u16::from(h) + 1,
                transform,
            },
        };
        let mut output = Writer::new(Vec::new());
        output.write_library_header(LibraryHeader {
            generations: (!a.is_multiple_of(2)).then_some(3),
            ..library
        })?;
        output.begin_structure(structure(b"SUB"))?;
        output.end_structure()?;
        output.begin_structure(StructureHeader { class: Some(layer.1), ..structure(b"TOP") })?;
        output.write_element(Element {
            body,
            flags: f.is_multiple_of(2).then_some(u16::from(h & 3)),
            plex: e.is_multiple_of(2).then_some(width),
            properties: if g.is_multiple_of(2) { &props } else { &[] },
        })?;
        output.end_structure()?;
        output.end_library()?;
        output.write_padding(&[0; 3][..usize::from(h % 4)])?;
        let input = output.finish()?;
        let actual = roundtrip::copy(&input)?;
        assert_eq!(actual, input, "seeded library {case}");
        recorded.extend(u32::try_from(actual.len())?.to_le_bytes());
        recorded.extend(actual);
    }
    record_equal!("writer/legal-mutations.bin", &recorded)?;
    Ok(())
}
