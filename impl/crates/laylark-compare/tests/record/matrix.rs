use laylark_testkit::record_equal;

use super::{Kind, TestResult, assert_change, fixture::*};

fn complete_header() -> Vec<Wire> {
    use Kind::*;
    vec![
        short(Header, 600),
        timestamp(BeginLibrary, 2026),
        short(LibraryDirectorySize, 2),
        ascii(SrfName, b"RULE"),
        bytes(LibrarySecurity, &[0, 1, 0, 2, 0, 3]),
        ascii(LibraryName, b"TEST"),
        bytes(ReferenceLibraries, &[b'r'; 88]),
        bytes(Fonts, &[b'f'; 176]),
        ascii(AttributeTable, b"table"),
        short(Generations, 4),
        short(Format, 1),
        ascii(Mask, b"1"),
        ascii(Mask, b"2"),
        bare(EndMasks),
        bytes(Units, &UNITS),
    ]
}

#[test]
fn whole_library_and_structure_field_matrix() -> TestResult {
    use Kind::*;
    let mut evidence = std::string::String::new();
    let header = complete_header();
    let cells = &[cell(b"TOP", Some(19), &[])];
    let a = library(&header, cells).0;
    let mut user_unit = UNITS;
    user_unit[7] ^= 1;
    let mut dbu = UNITS;
    dbu[15] ^= 1;
    for mutation in [
        short(Header, 5),
        short(LibraryDirectorySize, 3),
        ascii(SrfName, b"OTHER"),
        bytes(LibrarySecurity, &[0, 1, 0, 2, 0, 4]),
        ascii(LibraryName, b"OTHER"),
        bytes(ReferenceLibraries, &[b's'; 88]),
        bytes(Fonts, &[b'g'; 176]),
        ascii(AttributeTable, b"other"),
        short(Generations, 5),
        ascii(Mask, b"3"),
        bytes(Units, &user_unit),
        bytes(Units, &dbu),
    ] {
        let kind = mutation.0;
        let b = library(&changed(&header, mutation), cells).0;
        assert_change(&format!("{kind:?}"), &a, &b, kind, &mut evidence)?;
    }
    let arch = without(&without(&changed(&header, short(Format, 0)), Mask), EndMasks);
    assert_change("format group", &a, &library(&arch, cells).0, Format, &mut evidence)?;
    let mut reversed_masks = header.clone();
    reversed_masks.swap(11, 12);
    assert_change("mask order", &a, &library(&reversed_masks, cells).0, Mask, &mut evidence)?;
    for (kind, empty) in [
        (ReferenceLibraries, bytes(ReferenceLibraries, &[0; 88])),
        (Fonts, bytes(Fonts, &[0; 176])),
        (AttributeTable, ascii(AttributeTable, b"")),
        (LibraryDirectorySize, short(LibraryDirectorySize, 0)),
        (SrfName, ascii(SrfName, b"")),
        (LibrarySecurity, bytes(LibrarySecurity, &[0; 6])),
    ] {
        let absent = library(&without(&header, kind), cells).0;
        let present = library(&changed(&header, empty), cells).0;
        assert_change("optional header presence", &absent, &present, kind, &mut evidence)?;
    }
    for (name, class, field) in [
        (b"ALT".as_slice(), Some(19), StructureName),
        (b"TOP".as_slice(), Some(20), StructureClass),
    ] {
        assert_change(
            "structure field",
            &a,
            &library(&header, &[cell(name, class, &[])]).0,
            field,
            &mut evidence,
        )?;
    }
    let absent = library(&header, &[cell(b"TOP", None, &[])]).0;
    let zero = library(&header, &[cell(b"TOP", Some(0), &[])]).0;
    assert_change("STRCLASS absent versus zero", &absent, &zero, StructureClass, &mut evidence)?;
    record_equal!("compare/record-library-matrix.jsonl", evidence.as_bytes())?;
    Ok(())
}
