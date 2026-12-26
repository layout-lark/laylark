use unicode_normalization::UnicodeNormalization;

use crate::TokenKind;

// Unicode 14.0.0, the prototype's CPython 3.11 database. The two sorted tables contain
// non-ASCII identifier letters and continuation-only decimal digits, intersected with Python's
// identifier rules. Each entry is an inclusive pair of little-endian u32 code points.
// Regenerate with tools/make_identifier_tables.py.
const LETTERS: &[u8] = include_bytes!("identifier-letters.bin");
const DIGITS: &[u8] = include_bytes!("identifier-digits.bin");

pub(crate) fn start(c: char) -> bool {
    if c.is_ascii() { c.is_ascii_alphabetic() || c == '_' } else { contains(LETTERS, c) }
}

pub(crate) fn rest(c: char) -> bool {
    start(c) || c.is_ascii_digit() || (!c.is_ascii() && contains(DIGITS, c))
}

fn contains(table: &[u8], c: char) -> bool {
    let c = u32::from(c);
    let entries = table.as_chunks::<8>().0;
    let read = |entry: &[u8]| u32::from_le_bytes(entry.try_into().expect("four-byte code point"));
    let i = entries.partition_point(|entry| read(&entry[4..]) < c);
    entries.get(i).is_some_and(|entry| read(&entry[..4]) <= c)
}

/// Match the reserved name before the parser has constructed a normalized Name.
pub(crate) fn is_load(name: &str) -> bool {
    name == "load" || (!name.is_ascii() && name.nfkc().eq("load".chars()))
}

pub(crate) fn valid(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(start)
        && chars.all(rest)
        && TokenKind::name(name.as_bytes()) == TokenKind::Name
        && !is_load(name)
        && !matches!(name, "None" | "True" | "False")
}
