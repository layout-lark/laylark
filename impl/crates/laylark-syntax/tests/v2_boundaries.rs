//! Focused front-end cases, independent of runtime evaluation.
use std::sync::Arc;

use laylark_diag::{Loc, RootId, VPath};
use laylark_syntax::*;

fn source(body: &str) -> Source {
    let text = format!("{FILE_MARKER}\n{body}");
    Source::new(VPath::new(RootId(0), "edges.lyk").unwrap(), Arc::from(text.into_bytes()))
}

fn parsed(body: &str) -> ParsedFile {
    parse_v2(source(body), &ParseOptions::default())
}

#[test]
fn frontend_review_static_stages() -> std::io::Result<()> {
    use std::fmt::Write as _;
    // 71868e959ea4a1617585b0bbde34ca33d342f62f conformance/frontend-review
    // in manifest order. Each header keeps id, result/code, line and column
    // (zero if omitted), followed by the original source with the 0.2 marker.
    let mut records = String::new();
    let mut seen = 0;
    for case in include_str!("v2_frontend_review.txt").split("@@ ").skip(1) {
        let (header, text) = case.split_once('\n').unwrap();
        let mut fields = header.split_whitespace();
        let name = fields.next().unwrap();
        let (code, line, column) = (
            fields.next().unwrap(),
            fields.next().unwrap().parse::<u32>().unwrap(),
            fields.next().unwrap().parse::<u32>().unwrap(),
        );
        let path = VPath::new(RootId(0), &format!("{name}.lyk")).unwrap();
        let file = parse_v2(
            Source::new(path.clone(), Arc::from(text.as_bytes())),
            &ParseOptions::default(),
        );
        let (stage, diagnostic) = if let Some(d) = file.diagnostic {
            ("syntax", Some(d))
        } else {
            ("resolve", resolve(file.module().unwrap(), &ResolveOptions::default()).err())
        };
        seen += 1;
        // Success and f1's call-time E2-2 require static acceptance only.
        let expected_stage = match code {
            "success" | "E2-2" => "ok",
            "E1-5" => "syntax",
            "E3-1" | "E2-8" | "E3-12" => "resolve",
            _ => panic!("unclassified case {header}"),
        };
        if let Some(err) = diagnostic {
            let Some(Loc::Text(loc)) = &err.loc else { panic!("{err:?}") };
            assert_eq!(loc.path, path);
            let at = loc.start;
            writeln!(
                records,
                "{name} {stage} {} {}:{} {}",
                err.code.as_str(),
                at.line,
                at.col,
                err.message
            )
            .unwrap();
            assert_eq!(
                (stage, err.code.as_str(), at.line),
                (expected_stage, code, line),
                "{header}"
            );
            if column != 0 {
                assert_eq!(at.col, column, "{header}");
            }
            if code == "E3-12" {
                let first = match name {
                    "frontend-review/f5-grid-first" => "GRID",
                    "frontend-review/f5-dbu-first" => "DBU",
                    _ => panic!("{header}"),
                };
                assert_eq!(err.message.split_whitespace().next(), Some(first));
                assert_eq!(at.col, 27);
                assert_eq!(text.as_bytes()[loc.span.start as usize], b'"');
            }
        } else {
            writeln!(records, "{name} ok").unwrap();
            assert_eq!(expected_stage, "ok", "{header}");
        }
    }
    assert_eq!(seen, 17);
    laylark_testkit::record_equal!("v2/frontend-review", records.as_bytes())
}

fn checked(body: &str) -> ParsedFile {
    let file = parsed(body);
    assert!(file.diagnostic.is_none(), "{body}: {:?}", file.diagnostic);
    file
}

fn resolved(file: &ParsedFile) -> Resolution {
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap()
}

fn failure(body: &str, code: &str, source: &str) -> String {
    let file = checked(body);
    let err = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    let Some(Loc::Text(loc)) = &err.loc else { panic!("{err:?}") };
    assert_eq!(err.code.as_str(), code, "{err:?}");
    assert_eq!(file.source.slice(loc.span), Some(source.as_bytes()), "{err:?}");
    err.message.to_string()
}

#[test]
fn class_comprehension_lambda_captures_use() {
    let file = checked("class C:\n    xs = [(lambda: use)() for use in [1]]");
    let layout = resolved(&file);
    let lambda = layout.scopes.iter().find(|s| s.kind == ScopeKind::Lambda).unwrap();
    let [capture] = lambda.captures[..] else { panic!() };
    let owner = &layout.scopes[capture.owner.scope.index()];
    assert_eq!(owner.kind, ScopeKind::Comprehension);
    assert_eq!(layout.symbol(owner.bindings[capture.owner.slot.index()].symbol), "use");
    assert_eq!(capture.depth, 1);
    failure("class C:\n    use = 0\n    xs = [(lambda: use)() for i in [1]]", "E3-1", "use");
}

#[test]
fn comprehension_dependencies_precede_the_output_expression() {
    failure("def f(x=[Missing for i in float]): pass", "E2-8", "float");
    failure("def f(x=[float for i in Missing]): pass", "E3-1", "Missing");
    failure("def f(x={i: Missing for i in [] if float}): pass", "E2-8", "float");
    resolved(&checked("def f(x=[float for float in [1]]): pass"));
}

#[test]
fn first_iterable_stays_outside() {
    let file = checked("i = [1]\ndef f(x=[i for i in i]): pass");
    let layout = resolved(&file);
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Def(def) = &ast.statement(ast.body()[2]).kind else { panic!() };
    let Expr::Comprehension { element, clauses, .. } =
        &ast.expression(def.parameters[0].default.unwrap()).kind
    else {
        panic!()
    };
    let tree = layout.tree(TreeId::MODULE);
    assert!(matches!(tree.reference(clauses[0].iter), Some(Reference::Module(_))));
    assert!(matches!(tree.reference(*element), Some(Reference::Local(_))));
    assert_eq!(tree.reference(*element), tree.reference(clauses[0].target));
    failure("def f(x=[i for i in i]): pass", "E3-1", "i");
}

#[test]
fn later_iterables_and_filters_share_the_comprehension_scope() {
    let file = checked("def f(x=[j for i in [[1]] if i for j in i if j]): pass");
    let layout = resolved(&file);
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Def(def) = &ast.statement(ast.body()[1]).kind else { panic!() };
    let Expr::Comprehension { element, clauses, .. } =
        &ast.expression(def.parameters[0].default.unwrap()).kind
    else {
        panic!()
    };
    let tree = layout.tree(TreeId::MODULE);
    let i = tree.reference(clauses[0].target);
    let j = tree.reference(clauses[1].target);
    assert!(matches!(i, Some(Reference::Local(_))));
    assert!(matches!(j, Some(Reference::Local(_))));
    assert_ne!(i, j);
    assert_eq!(tree.reference(clauses[0].filters[0]), i);
    assert_eq!(tree.reference(clauses[1].iter), i);
    assert_eq!(tree.reference(clauses[1].filters[0]), j);
    assert_eq!(tree.reference(*element), j);
}

#[test]
fn system_scan_and_duplicate_bindings_still_precede_expression_errors() {
    failure("def f(x=[Missing for i in float]): pass\nGRID = 1", "E3-12", "GRID");
    failure("def f(x=[Missing for i in float]): pass\nf = 1", "E3-3", "f");
}

#[test]
fn default_parser_uses_current_diagnostic_order() {
    let file = parse(source("def f(x=[Missing for i in float]): pass"), &ParseOptions::default());
    let error = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    assert_eq!(error.code.as_str(), "E2-8");
    let file = parse(source("x: Missing.T[int] = []"), &ParseOptions::default());
    assert_eq!(file.diagnostic.unwrap().code.as_str(), "E1-5");
    let body = "@cell(tech=BaseTech, name='X{[[0 for GRID in []] for DBU in []]}')\ndef C(): pass";
    let file = parse(source(body), &ParseOptions::default());
    let error = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    assert_eq!(error.code.as_str(), "E3-12");
    assert!(error.message.starts_with("GRID "));
}

#[test]
fn qualified_subscript_in_dead_code() {
    for base in ["Missing.T", "Known.T", "None"] {
        let file = parsed(&format!("class Known: pass\nif False:\n    x: {base}[int] = []"));
        assert_eq!(file.diagnostic.unwrap().code.as_str(), "E1-5");
    }
    failure("if False:\n    x: Missing.T = []", "E3-1", "Missing");
    resolved(&checked("class Known: pass\nif False:\n    x: list[Known.T] = []"));
}

#[test]
fn nested_template_targets() {
    for (field, first) in [
        ("{[[0 for GRID in [0]] for DBU in [0]][0][0]}", "GRID"),
        ("{[[0 for DBU in [0]] for GRID in [0]][0][0]}", "DBU"),
        ("{[0 for ABSTRACT in [0]]}{(lambda GRID: GRID)(1)}", "ABSTRACT"),
        ("{[1 + 2 + 3 for GRID in []]}{[0 for DBU in []]}", "GRID"),
        ("{[(lambda DBU: 0) for GRID in [0]]}", "DBU"),
        (r"{[[0 for GR\x49D in [0]] for DBU in [0]]}", "GRID"),
    ] {
        let literal = format!("'X{field}'");
        let body = format!("@cell(tech=BaseTech, name=({literal}))\ndef C(): pass\nDBU = 1");
        let message = failure(&body, "E3-12", &literal);
        assert_eq!(message.split_whitespace().next(), Some(first));
    }
}

#[test]
fn template_diagnostics_keep_the_literal_anchor() {
    for (name, code) in [("Missing", "E5-3"), ("float", "E2-8"), ("ABSTRACT", "E2-12")] {
        let literal = format!("'X{{{name}}}'");
        let body = format!("@cell(tech=BaseTech, name=({literal}))\ndef C(): pass");
        failure(&body, code, &literal);
    }
    failure(
        "DBU = 0\n@cell(tech=BaseTech, name='X{[0 for GRID in []]}')\ndef C(): pass",
        "E3-12",
        "DBU",
    );
}
