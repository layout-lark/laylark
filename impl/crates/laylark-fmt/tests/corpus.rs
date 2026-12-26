//! Exercise repository fixtures with their historical headers updated in memory.
use std::mem::discriminant;
use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_fmt::{FormatError, FormatOptions, format_source};
use laylark_syntax::{Ast, AstHead, Cst, Expr, ParsedFile, Source, Stmt, TokenKind as K, parse_v2};
use laylark_testkit::{files_under, read_bytes, record_equal};

fn source(bytes: &[u8]) -> Source {
    Source::new(VPath::new(RootId(0), "input.lyk").unwrap(), Arc::from(bytes))
}

// Index AST ranges by significant-token ordinal, independent of coordinates.
// Include statement boundaries, virtual indentation and all grouping tokens.
fn normalized(cst: &Cst) -> (Vec<(K, String)>, Vec<usize>) {
    let mut sequence = Vec::new();
    let mut offsets = Vec::new();
    for token in cst.tokens() {
        offsets.push(sequence.len());
        if !token.kind.is_trivia() || token.kind == K::Comment {
            let raw = std::str::from_utf8(cst.source().slice(token.span).unwrap()).unwrap();
            let text = match token.kind {
                K::LineBreak => String::new(),
                K::Comment => raw.trim_end_matches([' ', '\t']).to_string(),
                _ => raw.replace("\r\n", "\n").replace('\r', "\n"),
            };
            sequence.push((token.kind, text));
        }
    }
    offsets.push(sequence.len());
    (sequence, offsets)
}

fn interval(head: AstHead, offsets: &[usize]) -> (usize, usize) {
    (offsets[head.first_token as usize], offsets[head.end_token as usize])
}

fn structure(ast: &Ast, offsets: &[usize]) -> Vec<(std::mem::Discriminant<Stmt>, (usize, usize))> {
    let mut stack = ast.body().to_vec();
    let mut nodes = Vec::new();
    while let Some(id) = stack.pop() {
        let node = ast.statement(id);
        nodes.push((discriminant(&node.kind), interval(node.head, offsets)));
        match &node.kind {
            Stmt::Class { body, .. } => stack.extend_from_slice(body),
            Stmt::Def(d) => stack.extend_from_slice(&d.body),
            Stmt::If { body, otherwise, .. }
            | Stmt::For { body, otherwise, .. }
            | Stmt::While { body, otherwise, .. } => {
                stack.extend_from_slice(body);
                stack.extend_from_slice(otherwise);
            }
            _ => {}
        }
    }
    nodes
}

fn equivalent(path: &str, before: &ParsedFile, after: &ParsedFile) -> usize {
    let (a, b) = (before.ast.as_ref().unwrap(), after.ast.as_ref().unwrap());
    let (left, right) = (before.cst.as_ref().unwrap(), after.cst.as_ref().unwrap());
    let (old, x) = normalized(left);
    let (new, y) = normalized(right);
    assert_eq!(old.len(), new.len(), "{path}");
    for (i, pair) in old.iter().zip(&new).enumerate() {
        assert_eq!(pair.0, pair.1, "{path} token {i}");
    }
    assert_eq!(structure(a, &x), structure(b, &y), "{path}");
    assert_eq!(a.expressions().len(), b.expressions().len(), "{path}");
    let mut numbers = 0;
    for ((id, l), (other, r)) in a.expressions().zip(b.expressions()) {
        assert_eq!(id, other);
        assert_eq!(discriminant(&l.kind), discriminant(&r.kind), "{path}");
        assert_eq!(interval(l.head, &x), interval(r.head, &y), "{path}");
        match (&l.kind, &r.kind) {
            (Expr::Number(v), Expr::Number(w)) => {
                assert_eq!(v.spelling(left), w.spelling(right), "{path}");
                assert_eq!(v.is_int_literal(left), w.is_int_literal(right), "{path}");
                numbers += 1;
            }
            (Expr::Name(v), Expr::Name(w)) => assert_eq!(v.text(left), w.text(right)),
            (Expr::String(v), Expr::String(w)) => assert_eq!(v, w),
            (Expr::Bytes(v), Expr::Bytes(w)) => assert_eq!(v, w),
            _ => {}
        }
    }
    numbers
}

fn field(record: &mut Vec<u8>, data: &[u8]) {
    record.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    record.extend_from_slice(data);
}

#[test]
fn repository_sources() -> std::io::Result<()> {
    let mut paths = Vec::new();
    for root in [
        "brand",
        "conformance",
        "docs",
        "examples",
        "impl/crates",
        "prototype",
        "site/src",
        "stdlib",
        "viewer",
    ] {
        paths.extend(files_under(root, ".lyk"));
    }
    let mut record = Vec::new();
    let (mut valid, mut changed, mut numbers, mut conformance) = (0, 0, 0, 0);
    for path in &paths {
        let bytes = read_bytes(path);
        let input = match std::str::from_utf8(&bytes) {
            Ok(text) => source(
                text.replacen(
                    "from __future__ import laylark_0_1",
                    "from __future__ import laylark_0_2",
                    1,
                )
                .as_bytes(),
            ),
            Err(_) => source(&bytes),
        };
        let before = parse_v2(input.clone(), &Default::default());
        if let Some(d) = before.diagnostic {
            let Err(FormatError::Syntax(same)) = format_source(&input, &Default::default()) else {
                panic!("missing original diagnostic for {path}");
            };
            assert_eq!(d, same, "{path}");
            continue;
        }
        valid += 1;
        conformance += usize::from(path.starts_with("conformance/"));
        for line_width in [None, Some(80)] {
            let options = FormatOptions { line_width, ..Default::default() };
            let formatted =
                format_source(&input, &options).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(!formatted.contains('\r'));
            let output = source(formatted.as_bytes());
            let after = parse_v2(output.clone(), &Default::default());
            assert!(after.module().is_some(), "{path}: {:?}", after.diagnostic);
            let count = equivalent(path, &before, &after);
            let again = format_source(&output, &options).unwrap();
            assert_eq!(formatted, again, "{path} width {line_width:?}");
            if line_width.is_none() {
                changed += usize::from(input.bytes() != output.bytes());
                numbers += count;
                field(&mut record, path.as_bytes());
            }
            field(&mut record, output.bytes());
        }
    }
    assert!(conformance > 1000);
    let counts = format!(
        "{} files, {valid} accepted ({conformance} conformance), {changed} changed, {numbers} numbers, two widths\n",
        paths.len()
    );
    record_equal!("counts", counts.as_bytes())?;
    record_equal!("corpus", &record)
}
