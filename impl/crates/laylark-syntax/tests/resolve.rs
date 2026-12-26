use std::fmt::Write as _;
use std::sync::Arc;

use laylark_diag::{Diagnostic, Loc, RootId, VPath, render};
use laylark_syntax::{
    BindingKind, ClassFallback, DEFAULT_PREDECLARED, Expr, Limits, ParseOptions, ParsedFile,
    Reference, Resolution, ResolveLimits, ResolveOptions, ScopeKind, Source, TemplatePart, TreeId,
    parse, resolve,
};

const MARKER: &str = "from __future__ import laylark_0_2\n";

fn module(body: &str) -> ParsedFile {
    let path = VPath::new(RootId(0), "resolve.lyk").unwrap();
    let file = parse(
        Source::new(path, Arc::from(format!("{MARKER}{body}").into_bytes())),
        &ParseOptions::default(),
    );
    assert!(file.diagnostic.is_none(), "{:?}", file.diagnostic);
    file
}

fn checked(file: &ParsedFile) -> Resolution {
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap()
}

fn error(body: &str, code: &str, line: u32) -> Box<Diagnostic> {
    let file = module(body);
    let diagnostic = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    assert_eq!(diagnostic.code.as_str(), code, "{diagnostic:?}");
    let Some(Loc::Text(loc)) = diagnostic.loc.as_ref() else { panic!("expected text location") };
    assert_eq!(loc.start.line, line);
    diagnostic
}

#[test]
fn default_predeclared_is_laylark_0_2() -> std::io::Result<()> {
    let draft = ["assert_short", "assert_open", "assert_same_net"];
    for name in draft {
        assert!(!DEFAULT_PREDECLARED.contains(&name));
        error(&format!("x = {name}\n"), "E3-1", 2);
    }
    let mut body = "x = (assert_keepout, waiver)\n".to_owned();
    for name in draft {
        writeln!(body, "x = {name}").unwrap();
    }
    let file = module(&body);
    let extension = ResolveOptions { additional_predeclared: &draft, ..ResolveOptions::default() };
    let result = resolve(file.module().unwrap(), &extension).unwrap();
    let predeclared = result.predeclared.join("\n");
    for name in ["assert_keepout", "waiver", "sel", "assert_count"] {
        assert!(result.predeclared.iter().any(|s| s.as_ref() == name));
    }
    let empty = module("x = (assert_keepout, waiver)");
    checked(&empty);
    laylark_testkit::record_equal!("resolve/explicit-extension", predeclared.as_bytes())
}

#[test]
fn module_slots_distinguish_definitions_and_file_local_imports() -> std::io::Result<()> {
    let file = module(
        "load('leaf.lyk', 'X', local='other')\n\
         load('@other/dep.lyk', 'dep')\n\
         _hidden = None\n\
         value = (X, local, dep)\n\
         if False: value = 0\n\
         def f(): return value\n",
    );
    let got = checked(&file);
    let layout: Vec<_> =
        got.scopes[0].bindings.iter().map(|b| (got.symbol(b.symbol), b.kind)).collect();
    assert_eq!(
        layout,
        [
            ("X", BindingKind::Load),
            ("local", BindingKind::Load),
            ("dep", BindingKind::Load),
            ("_hidden", BindingKind::Variable),
            ("value", BindingKind::Variable),
            ("f", BindingKind::Definition),
        ]
    );
    assert_eq!(got.module_exports().map(|(_, name)| name).collect::<Vec<_>>(), ["value", "f"]);
    laylark_testkit::record_equal!("resolve/module-slots", format!("{layout:?}").as_bytes())
}

#[test]
fn forwards_captures_to_the_lexical_owner() -> std::io::Result<()> {
    let file = module(
        "def outer(x):\n    def middle():\n        return [lambda: (x, y) for y in []]\n    return middle\n",
    );
    let got = checked(&file);
    let [_, outer, middle, comp, lambda] = got.scopes.as_slice() else { panic!("{got:?}") };
    assert_eq!(outer.kind, ScopeKind::Function);
    assert_eq!(comp.kind, ScopeKind::Comprehension);
    assert_eq!(lambda.kind, ScopeKind::Lambda);
    assert_eq!(middle.captures.len(), 1);
    assert_eq!(comp.captures.len(), 1);
    assert_eq!(lambda.captures.len(), 2);
    let x = middle.captures[0].owner;
    let y = lambda.captures[1].owner;
    assert_eq!(got.symbol(outer.bindings[x.slot.index()].symbol), "x");
    assert_eq!(got.symbol(comp.bindings[y.slot.index()].symbol), "y");
    assert_eq!(x.scope.index(), 1);
    assert_eq!(y.scope.index(), 3);
    let middle_slot = middle.definition_binding.unwrap();
    assert_eq!(middle_slot.scope.index(), 1);
    assert_eq!(got.symbol(outer.bindings[middle_slot.slot.index()].symbol), "middle");
    assert_eq!(lambda.captures[0].owner, x);
    assert_eq!(lambda.captures[0].depth, 3);
    assert_eq!(lambda.captures[1].depth, 1);
    assert_eq!(comp.captures[0].owner, x);
    assert_eq!(comp.captures[0].depth, 2);
    assert!(middle.captures[0].parent_capture.is_none());
    assert_eq!(comp.captures[0].parent_capture.unwrap().index(), 0);
    assert_eq!(lambda.captures[0].parent_capture.unwrap().index(), 0);
    assert!(lambda.captures[1].parent_capture.is_none());
    laylark_testkit::record_equal!("resolve/forwarded-captures", format!("{got:?}").as_bytes())
}

#[test]
fn class_defaults_see_class_slots_and_methods_skip_them() -> std::io::Result<()> {
    let file = module(
        "x = 1\n@abstract\nclass C(BaseTech):\n    y = x\n    x = min\n    min = 2\n    a = (ABSTRACT)\n    def f(self, arg=x): return x\n",
    );
    let got = checked(&file);
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    let tree = got.tree(TreeId::MODULE);
    let mut refs = Vec::new();
    for (id, node) in ast.expressions() {
        if let Expr::Name(name) = &node.kind
            && name.text(cst) == "x"
        {
            refs.push(tree.reference(id).unwrap());
        }
    }
    let [
        Reference::Module(_),
        Reference::Class(read),
        Reference::Class(write),
        Reference::Class(default),
        Reference::Module(_),
    ] = refs[..]
    else {
        panic!("{refs:?}")
    };
    assert!(matches!(got.class_accesses[read.index()].fallback, Some(ClassFallback::Module(_))));
    assert_eq!(got.class_accesses[write.index()].fallback, None);
    assert_eq!(got.class_accesses[read.index()], got.class_accesses[default.index()]);
    assert!(
        got.class_accesses
            .iter()
            .any(|a| matches!(a.fallback, Some(ClassFallback::Predeclared(_))))
    );
    error("class C:\n    x = 1 + ABSTRACT\n", "E2-12", 3);
    laylark_testkit::record_equal!("resolve/class-fallback", format!("{got:?}").as_bytes())
}

#[test]
fn templates_have_parameter_slots_and_an_original_anchor() -> std::io::Result<()> {
    let file = module(
        "prefix = 'p'\n@cell(name='{{{prefix}{value}}}', tech=BaseTech)\ndef C(value): pass\n",
    );
    let got = checked(&file);
    let ast = file.ast.as_ref().unwrap();
    let template = &ast.info().cell_templates[0];
    assert!(matches!(&template.parts[0], TemplatePart::Text(s) if s.as_ref() == "{"));
    let resolve_field = |index| {
        let info: &laylark_syntax::ResolvedTemplateField = &got.template_fields[index];
        let TemplatePart::Field(field) = &template.parts[info.part as usize] else {
            panic!("field")
        };
        got.tree(info.tree).reference(field.root).unwrap()
    };
    assert!(matches!(resolve_field(0), Reference::Module(_)));
    assert!(matches!(resolve_field(1), Reference::Local(_)));
    assert_eq!(got.scopes.last().unwrap().kind, ScopeKind::Template);
    let err = error("@cell(name='{local}', tech=BaseTech)\ndef C():\n    local = 1\n", "E5-3", 2);
    laylark_testkit::record_equal!(
        "resolve/template",
        render::to_json(&err, &render::PlainSources).as_bytes()
    )
}

#[test]
fn diagnostics_are_static_and_user_bindings_win() -> std::io::Result<()> {
    let mut out = String::new();
    for (body, code, line) in [
        ("def f(): pass\nf = 0\nif False: x.GRID = 0\n", "E3-12", 4),
        ("def f(): pass\nif False: f = 0\n", "E3-3", 3),
        ("load('a.lyk', 'GRID')\n", "E3-12", 2),
        ("def f():\n    if False: return float\n", "E2-8", 3),
        ("def f():\n    if False: return missing\n", "E3-1", 3),
        ("def f():\n    return use\ndef g(use): pass\n", "E3-1", 3),
        ("K = 1\ndef K(): pass\n", "E3-3", 3),
    ] {
        let diagnostic = error(body, code, line);
        if code == "E2-8" {
            assert!(diagnostic.suggestion.is_some());
        }
        writeln!(out, "{}", render::to_json(&diagnostic, &render::PlainSources)).unwrap();
    }
    for body in [
        "def f():\n    return float\n    float = 1\n",
        "def f(dir): return dir\n",
        "def hasattr(): pass\nx = hasattr\n",
        "def use(): pass\nx = use()\n",
        "K = 1\nx = K\n",
    ] {
        checked(&module(body));
    }
    laylark_testkit::record_equal!("resolve/static-diagnostics", out.as_bytes())
}

#[test]
fn independent_resolution_budgets_abort() {
    let file = module("def f(x):\n    return lambda: x\n");
    for limits in [
        ResolveLimits { scopes: 2, ..ResolveLimits::default() },
        ResolveLimits { bindings: 1, ..ResolveLimits::default() },
        ResolveLimits { captures: 0, ..ResolveLimits::default() },
    ] {
        let err = resolve(
            file.module().unwrap(),
            &ResolveOptions { limits, ..ResolveOptions::default() },
        )
        .unwrap_err();
        assert!(err.code.as_str().starts_with("limit:"));
    }
}

#[test]
fn decoded_template_fields_share_one_syntax_budget() {
    let path = VPath::new(RootId(0), "template-limit.lyk").unwrap();
    let text =
        format!("{MARKER}@cell(name='{}', tech=BaseTech)\ndef C(x): pass\n", "{x}".repeat(40));
    let options = ParseOptions { limits: Limits { tokens: 80, ..Limits::default() } };
    let file = parse(Source::new(path, Arc::from(text.into_bytes())), &options);
    assert!(file.cst.is_some());
    let diagnostic = file.diagnostic.unwrap();
    assert!(diagnostic.code.as_str().starts_with("limit:"));
    assert!(diagnostic.message.contains("cell name template"));
}
