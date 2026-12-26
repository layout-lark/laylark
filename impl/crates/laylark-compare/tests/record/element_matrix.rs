use laylark_testkit::record_equal;

use super::{Kind, TestResult, assert_change, fixture::*};

fn shapes(kind: Kind) -> (Vec<Wire>, Vec<Wire>) {
    use Kind::*;
    let points = &[[1, 2], [3, 4]];
    let line = &[[1, 2], [3, 5]];
    let mut base = Vec::new();
    let mut edits = Vec::new();
    match kind {
        Boundary | Path | Text | Box | Node => {
            let type_kind = match kind {
                Text => TextType,
                Box => BoxType,
                Node => NodeType,
                _ => DataType,
            };
            base.extend([short(Layer, 65000), short(type_kind, 37)]);
            edits.extend([short(Layer, 64999), short(type_kind, 38)]);
        }
        SRef | ARef => {
            base.push(ascii(ReferenceName, b"LEAF"));
            edits.push(ascii(ReferenceName, b"OTHER"));
        }
        _ => unreachable!("fixture kind"),
    }
    if kind == Text {
        base.push(short(Presentation, 0x21));
        edits.push(short(Presentation, 0x20));
    }
    if matches!(kind, Path | Text) {
        base.extend([short(PathType, 4), long(Width, -9)]);
        edits.push(long(Width, 9));
    }
    if matches!(kind, Text | SRef | ARef) {
        base.extend([short(Transform, 0x8000), small_real(Magnification, 2), small_real(Angle, 1)]);
        edits.extend([
            short(Transform, 0),
            short(Transform, 0x8004),
            short(Transform, 0x8002),
            small_real(Magnification, 3),
            bytes(Angle, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]),
        ]);
    }
    match kind {
        Boundary => {
            base.push(xy(RECT));
            edits.extend([
                xy(&[[5, 0], [5, 7], [0, 7], [0, 0], [5, 0]]),
                xy(&[[0, 0], [0, 7], [5, 7], [5, 0], [0, 0]]),
                xy(&[[0, 0], [2, 0], [5, 0], [5, 7], [0, 7], [0, 0]]),
            ]);
        }
        Box => {
            base.push(xy(RECT));
            edits.push(xy(&[[1, 0], [5, 0], [5, 7], [1, 7], [1, 0]]));
        }
        Node => {
            base.push(xy(points));
            edits.push(xy(line));
        }
        Path => {
            base.extend([long(BeginExtension, -3), long(EndExtension, 5), xy(points)]);
            edits.extend([long(BeginExtension, -2), long(EndExtension, 6), xy(line)]);
        }
        Text | SRef => {
            base.push(xy(&[[1, 2]]));
            edits.push(xy(&[[1, 3]]));
        }
        ARef => {
            base.extend([bytes(ColumnsRows, &[0, 2, 0, 3]), xy(&[[1, 2], [5, 3], [2, 8]])]);
            edits.extend([
                bytes(ColumnsRows, &[0, 4, 0, 3]),
                bytes(ColumnsRows, &[0, 2, 0, 4]),
                xy(&[[0, 2], [5, 3], [2, 8]]),
                xy(&[[1, 2], [5, 4], [2, 8]]),
                xy(&[[1, 2], [5, 3], [2, 9]]),
            ]);
        }
        _ => unreachable!("fixture kind"),
    }
    if kind == Text {
        base.push(ascii(String, &[0xff]));
        edits.extend([ascii(String, &[0x80]), ascii(String, &[b'X', 0, 0])]);
    }
    (base, edits)
}

#[test]
fn seven_element_field_matrix() -> TestResult {
    use Kind::*;
    let mut evidence = std::string::String::new();
    for kind in [Boundary, Path, Text, Box, Node, SRef, ARef] {
        let (shape, mut edits) = shapes(kind);
        let mut fields = vec![short(ElementFlags, 1), long(Plex, 0)];
        fields.extend(shape);
        fields.extend([
            short(PropertyAttribute, 65_000),
            ascii(PropertyValue, &[0xff]),
            short(PropertyAttribute, 9),
            ascii(PropertyValue, b"other"),
        ]);
        edits.extend([
            short(ElementFlags, 2),
            long(Plex, 5),
            short(PropertyAttribute, 65_001),
            ascii(PropertyValue, &[0x80]),
        ]);
        let a = single(&element(kind, &fields));
        for (index, mutation) in edits.into_iter().enumerate() {
            let field = mutation.0;
            let b = single(&element(kind, &changed(&fields, mutation)));
            assert_change(&format!("{kind:?} {field:?} {index}"), &a, &b, field, &mut evidence)?;
        }
        assert_change(
            "PLEX absent versus zero",
            &a,
            &single(&element(kind, &without(&fields, Plex))),
            Plex,
            &mut evidence,
        )?;
        let tail = fields.len() - 4;
        fields[tail..].rotate_left(2);
        assert_change(
            "ordered properties",
            &a,
            &single(&element(kind, &fields)),
            PropertyAttribute,
            &mut evidence,
        )?;
    }
    // A PATH type change must retain valid record grammar around type-dependent extensions.
    let a = element(
        Path,
        &[short(Layer, 1), short(DataType, 0), short(PathType, 4), xy(&[[1, 2], [3, 4]])],
    );
    let b = changed(&a, short(PathType, 2));
    assert_change("PATH type", &single(&a), &single(&b), PathType, &mut evidence)?;
    let (fields, _) = shapes(Text);
    assert_change(
        "TEXT path type",
        &single(&element(Text, &fields)),
        &single(&element(Text, &changed(&fields, short(PathType, 2)))),
        PathType,
        &mut evidence,
    )?;

    record_equal!("compare/record-element-matrix.jsonl", evidence.as_bytes())?;
    Ok(())
}
