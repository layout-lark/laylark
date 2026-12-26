use super::*;
use laylark_syntax::{Argument, DirectContainer, ExprId, FILE_MARKER_V2, Stmt, StmtId, parse_v2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Site {
    Signature,
    Assignment,
}

pub(super) fn type_records<'a>(
    result: &Resolution,
    cst: &'a Cst,
    ast: &'a Ast,
    site: Site,
    rows: &mut Vec<ReferenceRow<'a>>,
) {
    let mut pending = Vec::new();
    visit_annotations(ast, ast.body(), &mut |ty, location| {
        if location == site {
            pending.push(ty);
        }
    });
    if pending.is_empty() {
        return;
    }
    let text = std::str::from_utf8(cst.source().bytes()).unwrap();
    let index = LineIndex::new(text);
    while let Some(id) = pending.pop() {
        let expr = ast.expression(id);
        match &expr.kind {
            Expr::Name(n) => {
                assert!(result.tree(TreeId::MODULE).reference(id).is_none());
                let role = match result.type_reference(id).expect("resolved type root") {
                    TypeReference::Module(_) => "G",
                    TypeReference::Predeclared(_) => "P",
                    TypeReference::Class(id) => class_kind(result, id),
                };
                let (line, col) = byte_coords(&index, text, n.span);
                rows.push(('M', line, col, n.text(cst), role.into()));
            }
            Expr::Group(id) | Expr::Attribute(id, _) => pending.push(*id),
            Expr::Subscript(a, b) | Expr::Binary("|", a, b) => pending.extend([*a, *b]),
            Expr::Tuple(args) => pending.extend(args),
            Expr::None => {}
            _ => assert!(ast.is_ellipsis(id), "unexpected type: {expr:?}"),
        }
    }
}

#[test]
fn review_probes() -> std::io::Result<()> {
    let text = laylark_testkit::read_bytes("impl/crates/laylark-syntax/tests/v2_probes.txt");
    let mut output = String::new();
    let mut assignment_rows = String::new();
    let normalized = std::str::from_utf8(&text).unwrap().replace("\r\n", "\n");
    for case in normalized.split("@@ ").skip(1) {
        let (header, body) = case.split_once('\n').unwrap();
        let (name, expected) = header.split_once(' ').unwrap();
        let raw: Arc<[u8]> = Arc::from(format!("{FILE_MARKER_V2}\n{body}").into_bytes());
        let result = record(name, raw.clone());
        assert_eq!(result.lines().next().unwrap(), expected, "{name}");
        writeln!(output, "@@ {name}\n{result}").unwrap();
        if expected != "ok" {
            continue;
        }
        let file = parse_v2(
            Source::new(VPath::new(RootId(0), name).unwrap(), raw),
            &ParseOptions::default(),
        );
        let ast = file.ast.as_ref().unwrap();
        let cst = file.cst.as_ref().unwrap();
        let mut rows = Vec::new();
        let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
        let mut assignments = Vec::new();
        type_records(&layout, cst, ast, Site::Assignment, &mut assignments);
        assignments.sort_unstable();
        for (_, line, col, root, role) in assignments {
            writeln!(assignment_rows, "{name} {line} {col} {root} {role}").unwrap();
        }
        visit_annotations(ast, ast.body(), &mut |ty, _| {
            rows.push((ast.expression(ty).head.span, "type"))
        });
        for (_, e) in ast.expressions() {
            match &e.kind {
                Expr::Number(n) => {
                    rows.push((e.head.span, if n.is_int_literal(cst) { "int" } else { "num" }))
                }
                Expr::Call { args, .. } => {
                    for arg in args {
                        if let Argument::Named(label, _) = arg {
                            rows.push((label.span, "keyword"));
                        }
                        let kind = match arg.direct_container(ast) {
                            Some(DirectContainer::Tuple(_)) => "tuple",
                            Some(DirectContainer::List(_)) => "list",
                            Some(DirectContainer::Dict(_)) => "dict",
                            Some(DirectContainer::ListComprehension { .. }) => "list-comp",
                            Some(DirectContainer::DictComprehension { .. }) => "dict-comp",
                            None => continue,
                        };
                        let mut id = arg.value();
                        while let Expr::Group(v) = ast.expression(id).kind {
                            id = v;
                        }
                        rows.push((ast.expression(id).head.span, kind));
                    }
                }
                _ => {}
            }
        }
        rows.sort_by_key(|(s, _)| s.start);
        for (span, role) in rows {
            let text = std::str::from_utf8(cst.source().slice(span).unwrap()).unwrap();
            let (line, col) = coords(cst, span);
            writeln!(output, "{line} {col} {role} {text}").unwrap();
        }
    }
    laylark_testkit::record_equal!("v2/assignment-types", assignment_rows.as_bytes())?;
    laylark_testkit::record_equal!("v2/probes", output.as_bytes())
}

#[test]
fn signature_type_sites() -> std::io::Result<()> {
    let raw = include_bytes!("../v2_type_sites.lyk");
    let result = record("type_sites.lyk", Arc::from(raw.as_slice()));
    assert!(result.starts_with("ok\n"), "{result}");
    let refs = result.lines().filter(|line| line.starts_with("M ")).collect::<Vec<_>>();
    assert_eq!(refs.iter().copied().collect::<std::collections::BTreeSet<_>>().len(), refs.len());
    for role in ["C", "CG", "CP", "P", "G"] {
        assert!(refs.iter().any(|line| line.split_whitespace().last() == Some(role)), "{role}");
    }
    laylark_testkit::record_equal!("v2/type-sites", result.as_bytes())
}

fn visit_annotations(ast: &Ast, body: &[StmtId], visit: &mut impl FnMut(ExprId, Site)) {
    for &id in body {
        if let Some(ty) = ast.assignment_annotation(id) {
            visit(ty, Site::Assignment);
        }
        match &ast.statement(id).kind {
            Stmt::Def(d) => {
                for p in &d.parameters {
                    if let Some(ty) = p.annotation() {
                        visit(ty, Site::Signature);
                    }
                }
                if let Some(ty) = d.return_annotation() {
                    visit(ty, Site::Signature);
                }
                visit_annotations(ast, &d.body, visit);
            }
            Stmt::Class { body, .. } => visit_annotations(ast, body, visit),
            Stmt::If { body, otherwise, .. }
            | Stmt::For { body, otherwise, .. }
            | Stmt::While { body, otherwise, .. } => {
                visit_annotations(ast, body, visit);
                visit_annotations(ast, otherwise, visit);
            }
            _ => {}
        }
    }
}
