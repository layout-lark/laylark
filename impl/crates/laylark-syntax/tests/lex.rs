use std::sync::Arc;

use laylark_diag::{LineCol, Loc, RootId, Span, TextLoc, VPath};
use laylark_syntax::{Cst, Limits, Source, TokenKind, parse_cst};

fn source(bytes: &[u8]) -> Source {
    Source::new(VPath::new(RootId(0), "lex.lyk").unwrap(), Arc::from(bytes))
}

fn parse(bytes: &[u8]) -> Cst {
    parse_cst(source(bytes), Limits::default()).unwrap()
}

fn loc(tree: &Cst) -> &TextLoc {
    let Some(Loc::Text(loc)) = &tree.diagnostics()[0].loc else { panic!("missing text location") };
    loc
}

fn spelling(tree: &Cst, kind: TokenKind) -> Vec<&[u8]> {
    tree.tokens()
        .iter()
        .filter(|token| token.kind == kind)
        .map(|token| tree.source().slice(token.span).unwrap())
        .collect()
}

fn position(line: u32, col: u32) -> LineCol {
    LineCol { line, col }
}

#[test]
fn retains_exact_number_spellings() {
    // Spec 1.2.2. A sign belongs to the surrounding expression.
    let tree = parse(b"x = (-.10e+02, +0Xfe, 0O17, 0, 09.0, 42., 2E-3)");
    assert!(tree.diagnostics().is_empty());
    assert_eq!(
        spelling(&tree, TokenKind::Number),
        [&b".10e+02"[..], b"0Xfe", b"0O17", b"0", b"09.0", b"42.", b"2E-3"]
    );
    for bad in ["0b11", "01", "1_0", "0o9", "0x", "6burgle", "1e+", "1J", "2é"] {
        let tree = parse(format!("x = {bad}").as_bytes());
        assert_eq!(tree.diagnostics()[0].code.as_str(), "E1-2", "{bad}");
        assert_eq!(spelling(&tree, TokenKind::Number), [bad.as_bytes()]);
    }
    let tree = parse(b"x=0B11");
    assert!(tree.diagnostics()[0].suggestion.as_ref().unwrap().contains("int("));
}

#[test]
fn tracks_indentation_and_logical_lines() {
    // Spec 1.2.1. Blank and continuation lines do not open suites.
    let tree = parse(b"if x:\r\n\t# comment\r\tif y:\n\t\tx = (1,\r\n  2) + \\\r\n    3\r\t   \r\tz = 1\nlast = 2");
    assert!(tree.diagnostics().is_empty(), "{:?}", tree.diagnostics());
    for (kind, count) in [(TokenKind::Indent, 2), (TokenKind::Dedent, 2), (TokenKind::LineBreak, 5)]
    {
        assert_eq!(spelling(&tree, kind).len(), count);
    }
    assert_eq!(spelling(&tree, TokenKind::Continuation), [b"\\\r\n"]);
    let bad = parse(b"if x:\r\n        a = 1\r\n\tb = 2\n");
    assert_eq!(bad.diagnostics()[0].code.as_str(), "E1-2");
    assert_eq!(loc(&bad).start, position(3, 1));
    let bad = parse(b"if x:\n    a = 1\n  b = 2\nc = 3");
    assert_eq!(loc(&bad).start, position(3, 1));
    assert_eq!(spelling(&bad, TokenKind::Dedent), [b""]);
}

#[test]
fn unicode_columns_and_invalid_byte_spans_use_raw_coordinates() {
    // Spec 1.1.1 and I-00. UTF-8 and every physical newline form count as raw bytes.
    let bytes = "# CRLF\r\n# CR\rπ = '😀中' + ?".as_bytes();
    let tree = parse(bytes);
    let where_ = loc(&tree);
    assert_eq!(where_.start, position(3, 12));
    assert_eq!(where_.end, position(3, 13));
    assert_eq!(tree.source().slice(where_.span), Some(&b"?"[..]));

    let tree = parse(b"# \xf0\x9f\x98\x80\r\nx = '\xe2\x82'\r\n\x80");
    let where_ = loc(&tree);
    assert_eq!(tree.diagnostics()[0].code.as_str(), "E1-2");
    assert_eq!((where_.start, where_.end), (position(2, 6), position(2, 7)));
    assert_eq!(tree.source().slice(where_.span), Some(&b"\xe2\x82"[..]));

    let tree = parse(b"\x80x");
    assert_eq!((loc(&tree).start, loc(&tree).end), (position(1, 1), position(1, 2)));
    let tree = parse("\u{feff}x = 1".as_bytes());
    assert_eq!(tree.diagnostics()[0].code.as_str(), "E1-2");
    assert_eq!(loc(&tree).span, Span { start: 0, end: 3 });
}

#[test]
fn unmatched_bracket_uses_the_prototype_eof_line() {
    for bytes in [&b"# first\r\nx = (1"[..], b"# first\r\nx = (1\r\n", b"# first\rx = (1\r"] {
        let tree = parse(bytes);
        let eof = u32::try_from(bytes.len()).unwrap();
        assert_eq!(tree.diagnostics()[0].code.as_str(), "E1-2");
        assert_eq!(loc(&tree).start, position(3, 1));
        assert_eq!(loc(&tree).span, Span { start: eof, end: eof });
    }
}

#[test]
fn identifier_spelling_follows_the_lexical_intersection() {
    // Spec 1.2.1 and 1.4.3. NFKC comparison happens when resolving names.
    let tree = parse("K_٢ = été + π + use + package".as_bytes());
    assert!(tree.diagnostics().is_empty());
    assert_eq!(
        spelling(&tree, TokenKind::Name),
        ["K_٢", "été", "π", "use", "package"].map(str::as_bytes)
    );
    for bad in ["x²", "a\u{301}", "😀"] {
        assert!(!parse(bad.as_bytes()).diagnostics().is_empty());
    }
}

#[test]
fn strings_and_replacement_fields_have_lexical_errors() {
    // Spec 1.2.1 and 1.2.4. Field expressions retain their own lexemes.
    let tree = parse(br#"x = f'{{x}}={d["key"] != "none"}' + r'\q' + b'\u1234'"#);
    assert!(tree.diagnostics().is_empty(), "{:?}", tree.diagnostics());
    assert_eq!(spelling(&tree, TokenKind::FieldStart), [b"{"]);
    assert_eq!(spelling(&tree, TokenKind::FieldEnd), [b"}"]);
    assert_eq!(spelling(&tree, TokenKind::Bytes), [br"b'\u1234'"]);
    for bad in [
        br"'\U00110000'".as_slice(),
        br"'\uD800'",
        br"'\xFF'",
        br"'\u12'",
        b"rf'{x}'",
        b"f'{x!r}'",
        b"f'{x=}'",
        b"f'{x:3}'",
        b"f'{}'",
        b"f'}'",
        b"f'{x'",
        br#"f"{d["k"]}""#,
        br#"f'{f"{x}"}'"#,
        b"f'{x\\\n}'",
        b"'''unclosed",
        b"f'{ }'",
    ] {
        let tree = parse(bad);
        assert_eq!(tree.diagnostics()[0].code.as_str(), "E1-2", "{:?}", bad);
    }
    assert_eq!(parse(b"u'text'").diagnostics()[0].code.as_str(), "E1-3");
}

#[test]
fn exceeded_budgets_return_the_source_and_bounded_diagnostics() {
    // Spec 3.6.2. Limits use fixed counts instead of the target's call stack or clock.
    let input = b"x = (((1))) + y\n";
    let defaults = Limits::default();
    for (limits, code) in [
        (Limits { source_bytes: 1, ..defaults }, "limit:syntax-source-bytes"),
        (Limits { tokens: 3, ..defaults }, "limit:syntax-tokens"),
        (Limits { nodes: 1, ..defaults }, "limit:syntax-nodes"),
        (Limits { nesting: 2, ..defaults }, "limit:syntax-nesting"),
    ] {
        let err = parse_cst(source(input), limits).unwrap_err();
        assert_eq!(err.diagnostic.code.as_str(), code);
        assert_eq!(err.source.bytes(), input);
    }
    let err = parse_cst(source(b"1e100001"), defaults).unwrap_err();
    assert_eq!(err.diagnostic.code.as_str(), "limit:syntax-exponent");
    let tree = parse_cst(source(b"? ? \x80 ?"), Limits { diagnostics: 1, ..defaults }).unwrap();
    assert_eq!(tree.diagnostics().len(), 1);
    assert_eq!(loc(&tree).span, Span { start: 4, end: 5 });
}
