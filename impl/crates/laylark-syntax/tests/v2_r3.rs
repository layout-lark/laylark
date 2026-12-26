//! Laylark 0.2 entry points and the W14/W15 loading boundary.
use std::{fmt::Write as _, sync::Arc};

use laylark_diag::{RootId, VPath};
use laylark_syntax::*;

fn source(marker: &str, body: &str) -> Source {
    let text = format!("# header\r\n'doc'\r\n{marker}\r\n{body}");
    Source::new(VPath::new(RootId(0), "r3.lyk").unwrap(), Arc::from(text.into_bytes()))
}

#[test]
fn both_entry_points_require_the_same_version() -> std::io::Result<()> {
    let options = ParseOptions::default();
    let mut record = String::new();
    for parser in [parse, parse_v2] {
        let current = source("from __future__ import laylark_0_2", "x = 1");
        let parsed = parser(current.clone(), &options);
        assert_eq!(parsed.ast.unwrap().language_version(), (0, 2));
        assert_eq!(parsed.cst.unwrap().source().bytes(), current.bytes());
        for input in [
            source("x = 1", FILE_MARKER),
            source("'second docstring'", FILE_MARKER),
            source("", ""),
        ] {
            assert_eq!(parser(input, &options).diagnostic.unwrap().code.as_str(), "E1-1");
        }
        let duplicate = source(FILE_MARKER, FILE_MARKER);
        assert_eq!(parser(duplicate, &options).diagnostic.unwrap().code.as_str(), "E1-5");
        for version in [
            "laylark_0_1",
            "laylark_1_0",
            "laylark_0_3",
            "laylark_00_2",
            "laylark_0_2 as v",
            "(laylark_0_2)",
            "laylark_0_2, x",
        ] {
            let input = source(&format!("from __future__ import {version}"), "");
            let error = parser(input, &options).diagnostic.unwrap();
            assert_eq!(error.code.as_str(), "E1-1");
            assert_eq!(error.suggestion.as_deref(), Some(FILE_MARKER_V2));
            writeln!(record, "{version} {error:?}").unwrap();
        }
    }
    laylark_testkit::record_equal!("v2/markers", record.as_bytes())
}

fn checked(body: &str) -> (ParsedFile, Resolution) {
    let file = parse_v2(source(FILE_MARKER_V2, body), &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{body}: {:?}", file.diagnostic);
    let result = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    (file, result)
}

#[test]
fn helpers_obey_lexical_shadowing() -> std::io::Result<()> {
    let mut record = String::new();
    for helper in ["trunc", "fixed_num_str"] {
        for body in [
            format!("{helper}\n"),
            format!("{helper}\n{helper} = 0\n"),
            format!("def f({helper}): return {helper}\n"),
        ] {
            let (file, result) = checked(&body);
            let ast = file.ast.as_ref().unwrap();
            let id = ast.expressions().find_map(|(id, expr)| {
                matches!(&expr.kind, Expr::Name(n) if n.text(file.cst.as_ref().unwrap()) == helper)
                    .then_some(id)
            }).unwrap();
            let reference = result.tree(TreeId::MODULE).reference(id).unwrap();
            match reference {
                Reference::Predeclared(p) => {
                    assert_eq!(result.predeclared[p.index()], helper);
                    assert_eq!(body, format!("{helper}\n"));
                }
                Reference::Module(_) => assert!(body.contains(" = 0")),
                Reference::Local(_) => assert!(body.starts_with("def f")),
                _ => panic!("{reference:?}"),
            }
            writeln!(record, "{helper} {reference:?}").unwrap();
        }
    }
    laylark_testkit::record_equal!("v2/helper-bindings", record.as_bytes())
}

#[test]
fn cell_options_preserve_every_occurrence_for_loading() -> std::io::Result<()> {
    let mut record = String::new();
    for options in [
        "check_flatten=True",
        "tech=BaseTech, check_flatten=True",
        "check_flatten=flag, name='a'",
        "name='a', name='b'",
        "tech=BaseTech, tech=BaseTech",
        "check_flatten=True, check_flatten=flag",
        "tech=fail('earlier'), tech=BaseTech",
        "tech=BaseTech, check_flatten=1, other=0",
        "True",
        "unknown=flag",
        "tech=BaseTech",
        "check_flatten=1",
    ] {
        for method in [false, true] {
            let (prefix, indent, receiver) = if method {
                ("class P(BaseTech):\n    flag = False\n", "    ", "cls, ")
            } else {
                ("", "", "")
            };
            let body = format!(
                "flag = True\n{prefix}{indent}@cell({options})\n{indent}def C({receiver}check_flatten=False): pass\n"
            );
            let (file, result) = checked(&body);
            let ast = file.ast.as_ref().unwrap();
            let last = *ast.body().last().unwrap();
            let id = if let Stmt::Class { body, .. } = &ast.statement(last).kind {
                body[1]
            } else {
                last
            };
            assert_eq!(ast.member(id).is_some_and(|m| m.cell), method);
            let Stmt::Def(def) = &ast.statement(id).kind else { panic!() };
            let decorator = ast.expression(def.decorators[0]);
            let Expr::Call { args, .. } = &decorator.kind else { panic!() };
            assert_eq!(
                file.source.slice(decorator.head.span).unwrap(),
                format!("cell({options})").as_bytes()
            );
            let expected = options.split(", ").collect::<Vec<_>>();
            assert_eq!(args.len(), expected.len());
            for (arg, spelling) in args.iter().zip(expected) {
                let value = match arg {
                    Argument::Named(n, _) => {
                        let (key, value) = spelling.split_once('=').unwrap();
                        assert_eq!(file.source.slice(n.span).unwrap(), key.as_bytes());
                        value
                    }
                    Argument::Positional(_) => spelling,
                    _ => panic!(),
                };
                let span = ast.expression(arg.value()).head.span;
                assert_eq!(file.source.slice(span).unwrap(), value.as_bytes());
                let named = arg.named_span(ast);
                assert_eq!(
                    named.map(|range| file.source.slice(range).unwrap()),
                    spelling.contains('=').then_some(spelling.as_bytes())
                );
                let reference = result.tree(TreeId::MODULE).reference(arg.value());
                if value == "flag" {
                    assert!(matches!(
                        (method, reference),
                        (true, Some(Reference::Class(_))) | (false, Some(Reference::Module(_)))
                    ));
                }
                writeln!(record, "{method} {arg:?} {named:?} {span:?} {reference:?}").unwrap();
            }
        }
    }
    laylark_testkit::record_equal!("v2/cell-options", record.as_bytes())
}
