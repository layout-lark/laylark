//! Standalone native formatter check linked by tests/oracle.py.
#![forbid(unsafe_code)]

use laylark_diag::{RootId, VPath};
use laylark_fmt::{FormatOptions, format_source};
use laylark_syntax::Source;
use laylark_testkit::{equality, files_under, read_bytes};

fn main() {
    let dir = "impl/crates/laylark-import/tests/.roundtrip/laylark-import/";
    let options = FormatOptions::default();
    let files = files_under(dir, ".lyk");
    assert!(!files.is_empty());
    for path in &files {
        let name = path.strip_prefix(dir).unwrap();
        let file = VPath::new(RootId(0), name).unwrap();
        let source = |bytes: Vec<u8>| Source::new(file.clone(), bytes.into());
        let once = format_source(&source(read_bytes(path)), &options).unwrap();
        let twice = format_source(&source(once.as_bytes().to_vec()), &options).unwrap();
        assert_eq!(once, twice, "{name}");
        equality::record("formatted", name, once.as_bytes()).unwrap();
    }
    println!("{} modules formatted idempotently", files.len());
}
