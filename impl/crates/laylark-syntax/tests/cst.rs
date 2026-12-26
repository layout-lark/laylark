use std::convert::Infallible;
use std::fmt::Write as _;
use std::io;
use std::sync::Arc;

use laylark_diag::{RootId, Span, VPath, render};
use laylark_syntax::{Cst, ElementId, Limits, NodeKind, Source, TokenKind, parse_cst};

fn source(bytes: &[u8]) -> Source {
    Source::new(VPath::new(RootId(0), "fixture.lyk").unwrap(), Arc::from(bytes))
}

fn parse(bytes: &[u8]) -> Cst {
    parse_cst(source(bytes), Limits::default()).unwrap()
}

fn original(tree: &Cst) -> Vec<u8> {
    let mut bytes = Vec::new();
    tree.write_original(|part| {
        bytes.extend_from_slice(part);
        Ok::<_, Infallible>(())
    })
    .unwrap();
    bytes
}

/// Spec 1.1.1 and appendix C. Real leaves cover the source, including rejected input.
fn assert_coverage(tree: &Cst, expected: &[u8]) {
    assert_eq!(
        tree.node(tree.root()).unwrap().span,
        Span { start: 0, end: expected.len().try_into().unwrap() }
    );
    let mut end = 0;
    for token in tree.tokens() {
        assert_eq!(token.span.start, end);
        assert!(token.span.end >= end);
        end = token.span.end;
    }
    assert_eq!(end as usize, expected.len());

    let mut leaves = tree.tokens().iter();
    let mut stack = vec![ElementId::Node(tree.root())];
    while let Some(item) = stack.pop() {
        match item {
            ElementId::Node(id) => {
                let mut tail: Vec<_> = tree.children(id).unwrap().collect();
                tail.reverse();
                stack.extend(tail);
            }
            ElementId::Token(id) => {
                assert!(std::ptr::eq(tree.token(id).unwrap(), leaves.next().unwrap()));
            }
        }
    }
    assert!(leaves.next().is_none());
    assert_eq!(original(tree), expected);
}

#[test]
fn groups_expose_direct_children_and_precise_ranges() {
    let bytes = b"if ok:\r\n    x = f'num={y[1,]}' # note\r\ny = (1,)";
    let tree = parse(bytes);
    assert!(tree.diagnostics().is_empty());
    assert_coverage(&tree, bytes);

    let nodes = |id| {
        tree.children(id)
            .unwrap()
            .filter_map(|item| match item {
                ElementId::Node(id) => Some(id),
                ElementId::Token(_) => None,
            })
            .collect::<Vec<_>>()
    };
    let top = nodes(tree.root());
    assert_eq!(
        top.iter().map(|&id| tree.node(id).unwrap().kind).collect::<Vec<_>>(),
        [NodeKind::Statement, NodeKind::Suite, NodeKind::Statement]
    );
    let statement = nodes(top[1])[0];
    let f_string = nodes(statement)[0];
    let field = nodes(f_string)[0];
    let brackets = nodes(field)[0];
    for (id, kind, text) in [
        (f_string, NodeKind::FString, &b"f'num={y[1,]}'"[..]),
        (field, NodeKind::Replacement, &b"{y[1,]}"[..]),
        (brackets, NodeKind::Brackets, &b"[1,]"[..]),
    ] {
        let node = tree.node(id).unwrap();
        assert_eq!(node.kind, kind);
        assert_eq!(tree.source().slice(node.span), Some(text));
    }
    assert!(tree.children(statement).unwrap().any(|child| matches!(child, ElementId::Token(id)
        if tree.token(id).unwrap().kind == TokenKind::Comment)));
}

#[test]
fn malformed_groups_keep_missing_and_unexpected_children() {
    let bytes = b"x = ([1)\ny = 2";
    let tree = parse(bytes);
    assert_coverage(&tree, bytes);
    let spans = tree.diagnostics().iter().map(|d| d.code.as_str()).collect::<Vec<_>>();
    assert_eq!(spans.first(), Some(&"E1-2"));
    let mut pending = vec![tree.root()];
    let mut saw_missing = false;
    while let Some(id) = pending.pop() {
        let node = tree.node(id).unwrap();
        if node.kind == NodeKind::MissingRBracket {
            assert_eq!(node.span, Span { start: 7, end: 7 });
            saw_missing = true;
        }
        pending.extend(tree.children(id).unwrap().filter_map(|child| match child {
            ElementId::Node(id) => Some(id),
            _ => None,
        }));
    }
    assert!(saw_missing);
    let tree = parse(b"x = (1]\ny = 2");
    assert_eq!(tree.diagnostics()[0].code.as_str(), "E1-3");
    assert_eq!(original(&tree), b"x = (1]\ny = 2");
}

#[test]
fn original_print_propagates_sink_errors() {
    let tree = parse(b"x = 1\n");
    let mut calls = 0;
    assert_eq!(
        tree.write_original(|_| {
            calls += 1;
            Err("stop")
        }),
        Err("stop")
    );
    assert_eq!(calls, 1);
}

#[test]
fn records_original_bytes_tokens_and_diagnostics() -> io::Result<()> {
    let cases: &[(&str, &[u8])] = &[
        ("empty", b""),
        (
            "mixed-lines",
            "# é\r\nif π:\r\tvalue = [1.0e-2,\n\t  0xA,] # end\r\nlast = .5".as_bytes(),
        ),
        ("continuation", b"v = 1 + \\\r\n    2\r# done\n\t"),
        (
            "literals",
            concat!(
                "name = f'{{x}}={data[\"x\"]!r}'\n",
                "b = br'\\x00'\n",
                "x = \"\"\"first\nsecond  \n\"\"\"\n",
            )
            .as_bytes(),
        ),
        ("multiline-fields", "x = f'''name={π[(1,\r\n 2)]}\r\n{{escaped}}'''".as_bytes()),
        ("recovery", b"x = ([1)\r\ny = f'{ }'\nz = 0b11\n"),
        ("invalid-utf8", b"# \xff\r\ntext = '\xe2\x82'\r\n\x80 = 1"),
        ("early-close", b"x = ]\ny = (1,)\n"),
    ];
    for &(name, bytes) in cases {
        let tree = parse(bytes);
        assert_coverage(&tree, bytes);
        let mut tokens = String::new();
        for token in tree.tokens() {
            writeln!(tokens, "{:?}\t{}\t{}", token.kind, token.span.start, token.span.end).unwrap();
        }
        let mut diagnostics = String::new();
        for diagnostic in tree.diagnostics() {
            writeln!(diagnostics, "{}", render::to_json(diagnostic, &render::PlainSources))
                .unwrap();
        }
        laylark_testkit::record_equal!(&format!("cst/{name}/original"), &original(&tree))?;
        laylark_testkit::record_equal!(&format!("cst/{name}/tokens"), tokens.as_bytes())?;
        laylark_testkit::record_equal!(&format!("cst/{name}/diagnostics"), diagnostics.as_bytes())?;
    }
    Ok(())
}

#[path = "cst/mutations.rs"]
mod mutations;
