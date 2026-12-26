//! Static bindings and annotation references.
use laylark_diag::{RootId, VPath};
use laylark_syntax::*;
use std::sync::Arc;

fn source(body: &str) -> Source {
    Source::new(
        VPath::new(RootId(0), "review.lyk").unwrap(),
        Arc::from(format!("{FILE_MARKER_V2}\n{body}").into_bytes()),
    )
}

fn checked(body: &str) -> ParsedFile {
    let file = parse_v2(source(body), &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{body}: {:?}", file.diagnostic);
    file
}

fn resolve_file(file: &ParsedFile) -> Resolution {
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap()
}

#[test]
fn declaration_identity_and_effective_binding_sites() -> std::io::Result<()> {
    let body = concat!(
        "@abstract\nclass I(BaseTech):\n    metal: Layer = (ABSTRACT)\n",
        "    @cell\n    def VIA(cls, n: int = 1) -> Structure:\n        'doc'\n        ABSTRACT\n",
        "class P(I):\n    metal = layer(2, 0)\n",
        "    @cell(name='via_{name_layer(self.metal)}_{n}')\n",
        "    def VIA(self, n: int = 2, tail: num | None = None) -> Structure: pass\n",
        "    VIA = I.VIA\nP.VIA = I.VIA\n",
    );
    let file = checked(body);
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    let result = resolve_file(&file);
    let [_, interface, implementation, external] = *ast.body() else { panic!() };
    let Stmt::Class { body: api, .. } = &ast.statement(interface).kind else { panic!() };
    let Stmt::Class { body: imp, .. } = &ast.statement(implementation).kind else { panic!() };
    assert!(ast.is_abstract_class(interface));
    assert!(!ast.is_abstract_class(implementation));
    assert!(ast.member(api[0]).unwrap().placeholder.is_some());
    assert!(ast.assignment_annotation(api[0]).is_some());
    let signature = |id| {
        let Stmt::Def(def) = &ast.statement(id).kind else { panic!() };
        assert!(def.return_annotation().is_some());
        assert!(def.parameters[1].annotation().is_some());
        assert!(def.parameters[1].default.is_some());
        assert!(ast.member(id).unwrap().cell);
        def.parameters.len()
    };
    assert_eq!((signature(api[1]), signature(imp[1])), (2, 3));
    assert_eq!(ast.member(api[1]).unwrap().owner, interface);
    assert_eq!(ast.member(imp[1]).unwrap().owner, implementation);
    assert!(ast.member(api[1]).unwrap().placeholder.is_some());
    assert!(ast.member(imp[1]).unwrap().placeholder.is_none());
    assert_ne!(result.statement_scope(api[1]), result.statement_scope(imp[1]));
    assert_eq!(result.template_fields.len(), 2);
    assert!(result.template_fields.iter().all(|f| f.definition == imp[1]));
    let spans = [interface, api[1], imp[1], imp[2], external].map(|id| ast.binding_span(cst, id));
    assert_eq!(
        spans.map(|s| std::str::from_utf8(cst.source().slice(s).unwrap()).unwrap()),
        ["class", "def", "def", "VIA = I.VIA", "P.VIA = I.VIA"]
    );
    laylark_testkit::record_equal!("v2/definitions", format!("{spans:?} {result:?}").as_bytes())
}

#[test]
fn type_roots_skip_local_shadowing_and_annotated_writes_share_slots() -> std::io::Result<()> {
    let body = concat!(
        "load('@types/types.lyk', pkg='Types')\n",
        "class T: pass\nlist = 0\n",
        "def f(list, T, x: list[T], *rest: int, **kw: dict[str, num]) -> None:\n",
        "    x: tuple[Layer, ...] = ()\n    x = tuple[int, ...]((1,))\n",
        "    y: pkg.Unknown = list[Box](x)\n    return None\n",
    );
    let file = checked(body);
    let ast = file.ast.as_ref().unwrap();
    let res = resolve_file(&file);
    let tree = res.tree(TreeId::MODULE);
    let Stmt::Def(def) = &ast.statement(ast.body()[4]).kind else { panic!() };
    let Expr::Subscript(list, t) = ast.expression(def.parameters[2].annotation().unwrap()).kind
    else {
        panic!()
    };
    assert!(matches!(res.type_reference(list), Some(TypeReference::Predeclared(_))));
    assert!(matches!(res.type_reference(t), Some(TypeReference::Module(_))));
    assert!(tree.reference(list).is_none());
    let target = |i: usize| {
        let Stmt::Assign(xs, _) = &ast.statement(def.body[i]).kind else { panic!() };
        let slot = res.target_binding(TreeId::MODULE, xs[0]).unwrap();
        assert_eq!(slot.scope, res.statement_scope(ast.body()[4]).unwrap());
        assert_eq!(
            res.symbol(res.scopes[slot.scope.index()].bindings[slot.slot.index()].symbol),
            "x"
        );
        tree.reference(xs[0]).unwrap()
    };
    assert_eq!(target(0), target(1));
    assert!(matches!(target(0), Reference::Local(_)));
    let ann = ast.assignment_annotation(def.body[2]).unwrap();
    let Expr::Attribute(root, _) = ast.expression(ann).kind else { panic!() };
    let Some(TypeReference::Module(slot)) = res.type_reference(root) else { panic!() };
    let binding = res.scopes[ScopeId::MODULE.index()].bindings[slot.index()];
    assert_eq!(binding.kind, BindingKind::Load);
    assert_eq!(res.symbol(binding.symbol), "pkg");
    assert!(ast.expressions().any(
        |(id, e)| matches!(&e.kind, Expr::Name(n) if n.text(file.cst.as_ref().unwrap()) == "list")
            && matches!(tree.reference(id), Some(Reference::Local(_)))
    ));
    assert_eq!(ast.expressions().filter(|(id, _)| ast.is_ellipsis(*id)).count(), 2);
    laylark_testkit::record_equal!("v2/slots", format!("{res:?}").as_bytes())
}

#[test]
fn changed_names_and_diagnostic_phases() -> std::io::Result<()> {
    let mut names = predeclared_v2().collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names.len(), 105);
    laylark_testkit::record_equal!("v2/predeclared", names.join("\n").as_bytes())?;
    assert_eq!(names.iter().filter(|n| n.starts_with("assert_")).count(), 11);
    for name in [
        "assert_keepout",
        "assert_symmetric",
        "assert_inside_ring",
        "assert_connected",
        "assert_isolated",
        "assert_param_match",
        "assert_count",
        "assert_width",
        "assert_space",
        "assert_enclosure",
        "assert_area",
        "sel",
        "waiver",
        "set_bbox",
        "name_layer",
        "trunc",
        "fixed_num_str",
        "Shape",
        "Layer",
        "layer",
        "num",
        "ABSTRACT",
    ] {
        assert!(names.contains(&name), "missing {name}");
    }
    let allowed = names.into_iter().filter(|n| *n != "ABSTRACT").collect::<Vec<_>>();
    resolve_file(&checked(&allowed.join("\n")));
    resolve_file(&checked("gds = 0\nREQUIRED = gds\nBOUNDARY = REQUIRED"));
    resolve_file(&checked(
        "class C:\n    @cell(tech=BaseTech)\n    def build(cls): pass\n@cell()\ndef f(): pass",
    ));
    let mut codes = Vec::new();
    for (body, code) in [
        ("x: int", "E1-5"),
        ("a.x: int = 1", "E1-5"),
        ("x: f() = 1", "E1-5"),
        ("x: list[...] = []", "E1-5"),
        ("def f(): ...", "E1-5"),
        ("@abstract()\nclass C: pass", "E1-6"),
        ("class C:\n    @cell\n    def f(x=0): pass", "E1-6"),
        ("class C:\n    @cell\n    def C(x): pass", "E1-6"),
        ("class C:\n    @entry\n    def f(x): pass", "E1-6"),
        ("class C:\n    @cell\n    def f(x): return 1", "E5-2"),
        ("@cell\ndef f(): pass", "E18-7"),
        ("@entry\ndef f(): pass", "E18-7"),
        ("x = {1,2}", "E1-3"),
        ("x = {x for x in y}", "E1-3"),
    ] {
        let d = parse_v2(source(body), &ParseOptions::default()).diagnostic.unwrap();
        assert_eq!(d.code.as_str(), code, "{body}");
        codes.push(d);
    }
    for (body, code) in [
        ("def f(): pass\ndef f(): pass\nC.ABSTRACT = 0", "E3-12"),
        ("class C: x = ABSTRACT", "E2-12"),
        ("@abstract\nclass C:\n    def C(cls): ABSTRACT", "E2-12"),
        ("@abstract\nclass C:\n    def f(cls): ABSTRACT; pass", "E2-12"),
        ("@abstract\nclass C: x = [ABSTRACT]", "E2-12"),
        ("def f():\n    if False: ABSTRACT", "E2-12"),
        ("geometry", "E3-1"),
        ("gds", "E3-1"),
        ("REQUIRED", "E3-1"),
        ("BOUNDARY", "E3-1"),
        ("assert_short", "E3-1"),
        ("assert_open", "E3-1"),
        ("assert_same_net", "E3-1"),
    ] {
        let d = resolve(checked(body).module().unwrap(), &ResolveOptions::default()).unwrap_err();
        assert_eq!(d.code.as_str(), code, "{body}");
        codes.push(d);
    }
    laylark_testkit::record_equal!("v2/phases", format!("{codes:?}").as_bytes())
}
