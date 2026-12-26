use std::io;
use std::sync::Arc;

use laylark_diag::{RootId, VPath, render};
use laylark_num::NumError;
use laylark_syntax::{
    Expr, Import, ParseOptions, ParsedFile, ResolveOptions, Source, Stmt, parse, resolve,
};

const MARKER: &str = "from __future__ import laylark_0_2\n";

fn source(text: &str) -> Source {
    Source::new(VPath::new(RootId(0), "ast.lyk").unwrap(), Arc::from(text.as_bytes()))
}

fn module(body: &str) -> ParsedFile {
    parse(source(&format!("{MARKER}{body}")), &ParseOptions::default())
}

#[test]
fn number_spelling_exact_value_and_bound_share_one_range() {
    let file = module("x = .500e+00 # exact\r\ny = K\n");
    let ast = file.ast.unwrap();
    let cst = file.cst.unwrap();
    let Stmt::Assign(_, number) = ast.statement(ast.body()[1]).kind else { panic!("assignment") };
    let node = ast.expression(number);
    let Expr::Number(number) = node.kind else { panic!("number") };
    assert_eq!(number.spelling(&cst), ".500e+00");
    assert_eq!(number.value(&cst, 8).unwrap().to_string(), "0.5");
    assert_eq!(number.value(&cst, 1).unwrap_err(), NumError::TooLarge);
    let tokens = &cst.tokens()[node.head.first_token as usize..node.head.end_token as usize];
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].span, node.head.span);
    let Stmt::Assign(_, name) = ast.statement(ast.body()[2]).kind else { panic!("assignment") };
    let Expr::Name(ref name) = ast.expression(name).kind else { panic!("name") };
    assert_eq!(name.text(&cst), "K");
    assert_eq!(cst.source().slice(name.span), Some("K".as_bytes()));
}

#[test]
fn static_imports_preserve_the_order_and_literal_ranges() -> io::Result<()> {
    let body = "load('one.lyk', 'first', local='second')\nload('@pdk/tech.lyk', T='Tech')\n";
    let file = module(body);
    let ast = file.ast.unwrap();
    let cst = file.cst.unwrap();
    let info = ast.info();
    let [Import::Load { symbols, .. }, Import::Load { path, .. }] = info.imports.as_slice() else {
        panic!("imports")
    };
    assert_eq!(symbols.len(), 2);
    assert_eq!(cst.source().slice(symbols[1].alias.unwrap()), Some(b"local".as_slice()));
    assert_eq!(cst.source().slice(ast.expression(*path).head.span).unwrap(), b"'@pdk/tech.lyk'");
    laylark_testkit::record_equal!("ast/static-imports", format!("{info:?}\n").as_bytes())
}

#[test]
fn diagnostics_prioritize_marker_and_grammar_before_whitelist() -> io::Result<()> {
    let mut out = String::new();
    for (text, code, suggestion) in [
        ("import a\nx = 1 2\n".into(), "E1-1", true),
        ("import a\nx = 0b11\n".into(), "E1-2", true),
        (format!("{MARKER}import a\nx = 1 2\n"), "E1-3", false),
        (format!("{MARKER}import a\n"), "E1-5", true),
        (format!("{MARKER}x = 1 @ 2\n"), "E1-5", true),
    ] {
        let parsed = parse(source(&text), &ParseOptions::default());
        let diagnostic = parsed.diagnostic.unwrap();
        assert!(parsed.ast.is_none());
        assert_eq!(diagnostic.code.as_str(), code);
        assert_eq!(diagnostic.suggestion.is_some(), suggestion);
        out.push_str(&render::to_json(&diagnostic, &render::PlainSources));
        out.push('\n');
    }
    let file = module("def f():\n    if False:\n        return float('1')\n");
    let diagnostic = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    assert_eq!(diagnostic.code.as_str(), "E2-8");
    assert!(diagnostic.suggestion.is_some());
    out.push_str(&render::to_json(&diagnostic, &render::PlainSources));
    let file = module("def f(float):\n    return float('1')\n");
    assert!(resolve(file.module().unwrap(), &ResolveOptions::default()).is_ok());
    laylark_testkit::record_equal!("ast/diagnostic-order", out.as_bytes())
}
