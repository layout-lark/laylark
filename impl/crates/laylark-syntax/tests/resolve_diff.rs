//! Compare static name references to the annotated Python AST, before evaluation.

#[path = "support/legacy.rs"]
mod legacy;
#[path = "resolve_diff/review.rs"]
mod review;

use std::fmt::Write as _;
use std::sync::Arc;

use laylark_diag::{Diagnostic, LineIndex, Loc, RootId, Span, VPath};
use laylark_syntax::{
    Ast, ClassAccessId, ClassFallback, Cst, Expr, ParseOptions, Reference, Resolution,
    ResolveOptions, Source, TemplatePart, TreeId, TypeReference, parse, resolve,
};

#[test]
fn chapter_and_v1_oracle() -> std::io::Result<()> {
    let Some(data) =
        laylark_testkit::try_read_bytes("impl/tools/difftest/drivers/syntax/resolve.bin")
    else {
        return Ok(());
    };
    let mut input = data.strip_prefix(b"W14RES\0\x01").expect("resolve vector format");
    let sources = include_bytes!("resolve_diff/v1-sources.bin");
    let mut frozen = sources.strip_prefix(b"W14SRC\0\x01").expect("V1 source format");
    let mut count = [0; 2];
    let mut records = String::new();
    let mut deltas = String::new();
    // The archive predates 0.2. Pin each changed fixture's name and entire
    // result, including all bindings and references for successful cases.
    let mut reviewed = include_str!("resolve_diff/v2-deltas.txt").split("@@ ").skip(1);
    while !input.is_empty() {
        let name = std::str::from_utf8(field(&mut input)).unwrap();
        let source = field(&mut input);
        let expected = std::str::from_utf8(field(&mut input)).unwrap();
        let v1 = name.starts_with("conformance/");
        // The path in W14RES identifies a historical input, not a live checkout file.
        let raw: Arc<[u8]> = if v1 {
            assert!(source.is_empty());
            assert_eq!(field(&mut frozen), name.as_bytes(), "V1 path mismatch: {name}");
            Arc::from(field(&mut frozen))
        } else {
            Arc::from(source)
        };
        let actual = record(name, raw);
        if actual != expected {
            writeln!(deltas, "@@ {name}\n{actual}").unwrap();
            let delta = reviewed.next().unwrap_or_else(|| panic!("unexpected delta: {name}"));
            let (fixture, result) = delta.split_once('\n').unwrap();
            assert_eq!(name, fixture, "changed fixture set");
            assert_eq!(actual, result.strip_suffix('\n').unwrap(), "{name}");
        }
        count[usize::from(v1)] += 1;
        writeln!(records, "{name}\n{actual}").unwrap();
    }
    assert_eq!(count, [677, 500]);
    assert!(frozen.is_empty(), "unexpected trailing V1 sources");
    assert_eq!(reviewed.next(), None, "missing reviewed delta");
    laylark_testkit::record_equal!("v2/resolve", deltas.as_bytes())?;
    laylark_testkit::record_equal!("resolve/chapter-and-v1-oracle", records.as_bytes())
}

#[test]
fn active_r2_oracle() -> std::io::Result<()> {
    // The same 677 chapter inputs plus the 500 live converted files. Keep
    // these results separate from the v2 deltas on the historical inputs.
    let Some(data) =
        laylark_testkit::try_read_bytes("impl/tools/difftest/drivers/syntax/resolve.bin")
    else {
        return Ok(());
    };
    let mut input = data.strip_prefix(b"W14RES\0\x01").expect("resolve vector format");
    let mut records = String::new();
    let mut count = [0; 2];
    let mut revised = Vec::new();
    while !input.is_empty() {
        let name = std::str::from_utf8(field(&mut input)).unwrap();
        let source = field(&mut input);
        let _historical_result = field(&mut input);
        let live = name.starts_with("conformance/");
        let raw: Arc<[u8]> =
            if live { Arc::from(laylark_testkit::read_bytes(name)) } else { Arc::from(source) };
        let result = record(name, raw.clone());
        if let Some(case) = name.strip_prefix("conformance/third_party/starlark-go/cases/")
            && matches!(case, "string-01-n01.lyk" | "string-01-n16.lyk")
        {
            revised.push(case);
            assert!(
                std::str::from_utf8(&raw).unwrap().lines().nth(3).unwrap().starts_with("(lambda:")
            );
            // Both lambdas are closed. Only the wrapper declares module names.
            assert_eq!(
                result.lines().filter(|s| s.starts_with("B ")).collect::<Vec<_>>(),
                ["B lyk_Tech", "B lyk_entry", "B lyk_top"]
            );
            assert!(result.starts_with("ok\n"));
        }
        count[usize::from(live)] += 1;
        writeln!(records, "{name}\n{result}").unwrap();
    }
    assert_eq!(count, [677, 500]);
    assert_eq!(revised, ["string-01-n01.lyk", "string-01-n16.lyk"]);
    laylark_testkit::record_equal!("v2/resolve-active", records.as_bytes())
}

fn record(name: &str, raw: Arc<[u8]>) -> String {
    let source = Source::new(VPath::new(RootId(0), name).unwrap(), raw);
    let file = parse(legacy::for_v2(source), &ParseOptions::default());
    if let Some(error) = &file.diagnostic {
        return failure("syntax", error);
    }
    let resolution = match resolve(file.module().unwrap(), &ResolveOptions::default()) {
        Ok(result) => result,
        Err(error) => return failure("resolve", &error),
    };
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    let mut out = "ok\n".to_owned();
    let mut globals: Vec<_> =
        resolution.scopes[0].bindings.iter().map(|b| resolution.symbol(b.symbol)).collect();
    globals.sort_unstable();
    for name in globals {
        writeln!(out, "B {name}").unwrap();
    }
    let mut refs = Vec::new();
    reference_records(&resolution, TreeId::MODULE, cst, ast, None, &mut refs);
    // ast.walk visits signature annotations directly. The Python validator
    // stores assignment types off-tree, so probes compare those separately.
    review::type_records(&resolution, cst, ast, review::Site::Signature, &mut refs);
    let mut fields = resolution.template_fields.iter();
    for template in &ast.info().cell_templates {
        let anchor = coords(cst, template.anchor);
        for part in template.parts.iter() {
            if let TemplatePart::Field(field) = part {
                let info = fields.next().unwrap();
                assert_eq!(info.definition, template.definition);
                reference_records(
                    &resolution,
                    info.tree,
                    &field.cst,
                    &field.ast,
                    Some(anchor),
                    &mut refs,
                );
            }
        }
    }
    assert!(fields.next().is_none());
    refs.sort_unstable();
    for (group, line, col, name, kind) in refs {
        writeln!(out, "{group} {line} {col} {name} {kind}").unwrap();
    }
    out
}

type ReferenceRow<'a> = (char, u32, u32, &'a str, String);

fn class_kind(resolution: &Resolution, id: ClassAccessId) -> &'static str {
    match resolution.class_accesses[id.index()].fallback {
        Some(ClassFallback::Module(_)) => "CG",
        Some(ClassFallback::Predeclared(_)) => "CP",
        None => "C",
    }
}

fn reference_records<'a>(
    resolution: &Resolution,
    tree: TreeId,
    cst: &'a Cst,
    ast: &'a Ast,
    anchor: Option<(u32, u32)>,
    out: &mut Vec<ReferenceRow<'a>>,
) {
    let text = std::str::from_utf8(cst.source().bytes()).unwrap();
    let index = LineIndex::new(text);
    let group = if anchor.is_some() { 'T' } else { 'M' };
    for (id, node) in ast.expressions() {
        let (Expr::Name(name), Some(reference)) = (&node.kind, resolution.tree(tree).reference(id))
        else {
            continue;
        };
        let (line, col) = anchor.unwrap_or_else(|| byte_coords(&index, text, name.span));
        let kind = match reference {
            Reference::Local(_) => "L".into(),
            Reference::Module(_) => "G".into(),
            Reference::Predeclared(_) => "P".into(),
            Reference::Class(id) => class_kind(resolution, id).into(),
            Reference::Captured(capture) => {
                let scope = resolution.tree(tree).name_scope(id).unwrap();
                format!("F{}", resolution.scopes[scope.index()].captures[capture.index()].depth)
            }
        };
        out.push((group, line, col, name.text(cst), kind));
    }
}

fn coords(cst: &Cst, span: Span) -> (u32, u32) {
    let text = std::str::from_utf8(cst.source().bytes()).unwrap();
    byte_coords(&LineIndex::new(text), text, span)
}

fn byte_coords(index: &LineIndex, text: &str, span: Span) -> (u32, u32) {
    let line = index.line_col(text, span.start).line;
    let start = index.line_span(text, line).unwrap().start;
    (line, span.start - start)
}

fn failure(stage: &str, error: &Diagnostic) -> String {
    let line = if let Some(Loc::Text(loc)) = &error.loc { loc.start.line } else { 0 };
    format!("{stage} {} {line}", error.code.as_str())
}

fn field<'a>(input: &mut &'a [u8]) -> &'a [u8] {
    let (size, rest) = input.split_at(4);
    let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
    let (field, rest) = rest.split_at(size);
    *input = rest;
    field
}
