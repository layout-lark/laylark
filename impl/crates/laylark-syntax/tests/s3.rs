//! Chapter 1 acceptance, primary diagnostic and normalized trees against the S3 oracle.
#[path = "support/legacy.rs"]
mod legacy;
mod syntax_dump;

use std::sync::Arc;

use laylark_diag::{Loc, RootId, VPath};
use laylark_syntax::{ParseOptions, Source, parse};

#[test]
fn archived_s3_vectors_with_reviewed_language_changes() -> std::io::Result<()> {
    let Some(data) = laylark_testkit::try_read_bytes("impl/tools/difftest/drivers/syntax/s3.bin")
    else {
        return Ok(());
    };
    let mut input = data.strip_prefix(b"W14S3\0\x01").expect("S3 vector format");
    let mut count = 0;
    let mut records = Vec::new();
    let mut deltas = String::new();
    let mut changes = [0; 4];
    while !input.is_empty() {
        let name = std::str::from_utf8(field(&mut input)).expect("case name");
        let raw = field(&mut input);
        let expected = std::str::from_utf8(field(&mut input)).expect("oracle result").replacen(
            "(laylark_1_0:-)",
            "(laylark_0_2:-)",
            1,
        );
        let path = VPath::new(RootId(0), name).unwrap();
        let source = Source::new(path, Arc::from(raw));
        let source = legacy::for_v2(source);
        let parsed = parse(source.clone(), &ParseOptions::default());
        let mut original = Vec::new();
        parsed
            .cst
            .as_ref()
            .expect("S3 vectors are within syntax limits")
            .write_original(|b| {
                original.extend_from_slice(b);
                Ok::<_, std::convert::Infallible>(())
            })
            .unwrap();
        assert_eq!(original, source.bytes(), "{name}");
        let record = |parsed: &laylark_syntax::ParsedFile| {
            if let Some(error) = &parsed.diagnostic {
                let line = if let Some(Loc::Text(loc)) = &error.loc { loc.start.line } else { 0 };
                format!("ERR {} {line}", error.code.as_str())
            } else {
                format!(
                    "OK {}",
                    syntax_dump::dump(parsed.cst.as_ref().unwrap(), parsed.ast.as_ref().unwrap())
                )
            }
        };
        let actual = record(&parsed);
        if actual != expected {
            use std::fmt::Write as _;
            writeln!(deltas, "@@ {name}\n{actual}").unwrap();
            // The oracle predates decimal-category preservation, annotations,
            // class decorators, and the removal of contextual imports.
            let category = match (expected.split_whitespace().nth(1), actual.as_str()) {
                (Some("(M"), tree) if tree.starts_with("OK ") && tree.contains("(#D") => 0,
                (Some("E4-6" | "E4-1" | "E11-5" | "E1-4"), tree)
                    if tree.starts_with("OK ")
                        && (tree.contains("(N package)") || tree.contains("(N use)")) =>
                {
                    1
                }
                (Some("E1-5" | "E1-6"), tree) if tree.starts_with("OK ") => 2,
                (Some("E1-3"), "ERR E1-5 8") => 3,
                _ => panic!("{name}: expected {expected:.200}, got {actual:.200}"),
            };
            changes[category] += 1;
        }
        if count % 53 == 0 {
            records.extend_from_slice(name.as_bytes());
            records.push(b'\t');
            records.extend_from_slice(actual.as_bytes());
            records.push(b'\n');
        }
        count += 1;
    }
    assert_eq!(count, 2369);
    laylark_testkit::record_equal!("v2/s3", deltas.as_bytes())?;
    assert_eq!(changes, [56, 56, 5, 1]);
    laylark_testkit::record_equal!("s3/representative-results", &records)
}

fn field<'a>(input: &mut &'a [u8]) -> &'a [u8] {
    let (size, rest) = input.split_at(4);
    let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
    let (field, rest) = rest.split_at(size);
    *input = rest;
    field
}
