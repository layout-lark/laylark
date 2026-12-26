//! Turns `codes.tsv` into the error code table and the `codes::E*` constants
//! (`$OUT_DIR/codes_table.rs`, `$OUT_DIR/codes_consts.rs`).

// A build script runs on the build machine: it reads its environment and writes files.
#![allow(clippy::disallowed_methods, clippy::disallowed_macros)]

use std::fmt::Write as _;
use std::path::PathBuf;

const TSV: &str = include_str!("codes.tsv");

fn main() {
    println!("cargo::rerun-if-changed=codes.tsv");
    let mut table = String::new();
    let mut consts = String::new();
    let mut last = (0u8, 0u16);
    let mut lines = TSV.lines().filter(|l| !l.starts_with('#'));
    assert_eq!(lines.next(), Some("code\tstatus\tsections\ttitle"), "codes.tsv: header line");
    for (index, line) in lines.enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 4, "codes.tsv: four tab-separated columns in {line:?}");
        let (code, status, sections, title) = (f[0], f[1], f[2], f[3]);
        let (chapter, seq) = code
            .strip_prefix('E')
            .and_then(|r| r.split_once('-'))
            .and_then(|(c, s)| Some((c.parse::<u8>().ok()?, s.parse::<u16>().ok()?)))
            .unwrap_or_else(|| panic!("codes.tsv: bad code {code:?}"));
        assert_eq!(code, format!("E{chapter}-{seq}"), "codes.tsv: no leading zeros (spec 20.2.1)");
        assert!((chapter, seq) > last, "codes.tsv: {code} is out of order or repeated");
        last = (chapter, seq);
        let retired = match status {
            "active" => false,
            "retired" => true,
            _ => panic!("codes.tsv: status of {code} is {status:?}, not active or retired"),
        };
        assert!(!sections.is_empty() && !title.is_empty(), "codes.tsv: {code} lacks a column");
        writeln!(
            table,
            "    Entry {{ id: {code:?}, chapter: {chapter}, seq: {seq}, retired: {retired}, \
             sections: {sections:?}, title: {title:?} }},"
        )
        .unwrap();
        if !retired {
            writeln!(
                consts,
                "/// `{code}`: {title} (spec {sections}).\n\
                 pub const E{chapter}_{seq}: ErrorCode = ErrorCode({index});"
            )
            .unwrap();
        }
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let table = format!("static TABLE: &[Entry] = &[\n{table}];\n");
    std::fs::write(out.join("codes_table.rs"), table).expect("write codes_table.rs");
    std::fs::write(out.join("codes_consts.rs"), consts).expect("write codes_consts.rs");
}
