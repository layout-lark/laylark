//! Source and binding information available before the proposed I-09 default switch.

use std::convert::Infallible;
use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_syntax::{
    Argument, BindingKind, Boundary, Expr, FILE_MARKER, Limits, NodeKind, ParseOptions, ParsedFile,
    Reference, ResolveOptions, ScopeKind, Source, Stmt, TokenKind, TreeId, parse, parse_cst,
    resolve,
};

fn source(body: &str) -> Source {
    let text = format!("{FILE_MARKER}\n{body}");
    Source::new(VPath::new(RootId(0), "review.lyk").unwrap(), Arc::from(text.into_bytes()))
}

fn checked(body: &str) -> ParsedFile {
    let file = parse(source(body), &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{:?}", file.diagnostic);
    file
}

#[test]
fn annotated_class_cell_declarations_keep_their_original_tokens_and_ranges() -> std::io::Result<()>
{
    // The concrete tree can serve an editor before semantic acceptance changes.
    let input = source(concat!(
        "@abstract\r\nclass Interface(BaseTech):\r\n",
        "    metal: Layer = ABSTRACT\r\n",
        "    @cell\r\n",
        "    def VIA(self, w: num, n: int = 1) -> Structure:\r\n",
        "        \"\"\"接口\"\"\"\r\n        ABSTRACT\r\n",
        "class Impl(Interface):\r\n",
        "    metal = layer(68, 20)\r\n",
        "    @cell(name='via_{n}')\r\n",
        "    def VIA(self, w: num, n: int = 1, extra: num | None = None) -> Structure:\r\n",
        "        data: dict[str, list[Box]] = {}\r\n",
        "        edges: tuple[Layer, ...] = (self.metal,)\r\n",
        "def f(list, x: list[Box], t: pkg.Interface):\r\n    return list[Box](x)",
    ));
    let tree = parse_cst(input.clone(), Limits::default()).unwrap();
    assert!(tree.diagnostics().is_empty(), "{:?}", tree.diagnostics());
    let mut output = Vec::new();
    tree.write_original(|chunk| {
        output.extend_from_slice(chunk);
        Ok::<_, Infallible>(())
    })
    .unwrap();
    assert_eq!(output, input.bytes());
    let tokens = |text: &[u8]| {
        tree.tokens()
            .iter()
            .filter(|t| tree.source().slice(t.span) == Some(text))
            .map(|t| t.span)
            .collect::<Vec<_>>()
    };
    let methods = tokens(b"VIA");
    let cells = tokens(b"cell");
    let returns = tokens(b"->");
    assert_eq!((methods.len(), cells.len(), returns.len()), (2, 2, 2));
    for i in 0..2 {
        assert!(cells[i].end < methods[i].start && methods[i].end < returns[i].start);
        let method = tree.node_at(methods[i].start, Boundary::Right).unwrap();
        assert_eq!(tree.node(method).unwrap().kind, NodeKind::Statement);
        let owner = tree.parent(laylark_syntax::ElementId::Node(method)).unwrap();
        assert_eq!(tree.node(owner).unwrap().kind, NodeKind::Suite);
        let class_body = tree.node(owner).unwrap().span;
        assert!(class_body.start <= cells[i].start && class_body.end >= returns[i].end);
        assert!(!(class_body.start..class_body.end).contains(&cells[1 - i].start));
    }
    assert_eq!(tokens(b"...").len(), 1);
    assert_eq!(tokens(b"|").len(), 1);
    assert!(tree.tokens().iter().any(|t| t.kind == TokenKind::Colon));
    laylark_testkit::record_equal!("review/class-source", &output)
}

#[test]
fn value_lookups_respect_shadowing_and_reuse_the_bound_slot() {
    let file = checked(concat!(
        "def f(list, Box, layer, raw, x):\n",
        "    a = list[Box](raw)\n",
        "    x = layer(1, 0)\n",
        "    x += 1\n",
        "    for x in raw:\n",
        "        x, y = raw\n",
        "    return x\n",
    ));
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    let options =
        ResolveOptions { additional_predeclared: &["Box", "layer"], ..ResolveOptions::default() };
    let layout = resolve(file.module().unwrap(), &options).unwrap();
    let scope = layout.statement_scope(ast.body()[1]).unwrap();
    let body = &layout.scopes[scope.index()];
    let tree = layout.tree(TreeId::MODULE);
    let Stmt::Def(def) = &ast.statement(ast.body()[1]).kind else { panic!("function") };
    let Stmt::Assign(_, call) = ast.statement(def.body[0]).kind else { panic!("assignment") };
    let Expr::Call { function, .. } = ast.expression(call).kind else { panic!("call") };
    let Expr::Subscript(base, index) = ast.expression(function).kind else { panic!("subscript") };
    assert!(matches!(&ast.expression(base).kind, Expr::Name(n) if n.text(cst) == "list"));
    assert!(matches!(&ast.expression(index).kind, Expr::Name(n) if n.text(cst) == "Box"));
    let mut names = Vec::new();
    let mut x_slots = Vec::new();
    for (id, node) in ast.expressions() {
        let Expr::Name(name) = &node.kind else {
            continue;
        };
        let name = name.text(cst);
        if !matches!(name, "list" | "Box" | "layer" | "x") {
            continue;
        }
        let Some(Reference::Local(slot)) = tree.reference(id) else { panic!("local {name}") };
        assert_eq!(tree.name_scope(id), Some(scope));
        let binding = body.bindings[slot.index()];
        assert_eq!(binding.kind, BindingKind::Parameter);
        assert_eq!(layout.symbol(binding.symbol), name);
        if name == "x" {
            x_slots.push(slot);
        } else {
            names.push(name);
        }
    }
    names.sort_unstable();
    assert_eq!(names, ["Box", "layer", "list"]);
    assert_eq!(x_slots.len(), 5);
    assert!(x_slots.iter().all(|&slot| slot == x_slots[0]));
}

#[test]
fn method_identity_includes_the_defining_class() {
    let file = checked("class A:\n    def VIA(self): pass\nclass B(A):\n    def VIA(self): pass\n");
    let ast = file.ast.as_ref().unwrap();
    let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let mut definitions = Vec::new();
    for &id in &ast.body()[1..] {
        let Stmt::Class { body, .. } = &ast.statement(id).kind else { panic!("class") };
        let class = layout.statement_scope(id).unwrap();
        let method = layout.statement_scope(body[0]).unwrap();
        let function = &layout.scopes[method.index()];
        let binding = function.definition_binding.unwrap();
        assert_eq!(function.kind, ScopeKind::Function);
        assert_eq!(function.parent, Some(class));
        assert_eq!(binding.scope, class);
        let slot = layout.scopes[class.index()].bindings[binding.slot.index()];
        assert_eq!(layout.symbol(slot.symbol), "VIA");
        definitions.push(binding);
    }
    assert_ne!(definitions[0], definitions[1]);
}

#[test]
fn grid_presence_and_forwarded_method_arguments_are_preserved() -> std::io::Result<()> {
    let file = checked(concat!(
        "def f(x, args, kw):\n",
        "    floor(x)\n    floor(x, 1)\n    floor(x, grid=1)\n",
        "    floor(*args, **kw)\n",
        "    fn = tech().NMOS\n    fn(*args, **kw)\n",
    ));
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let Stmt::Def(def) = &ast.statement(ast.body()[1]).kind else { panic!("function") };
    let call = |i: usize| {
        let Stmt::Expr(id) = ast.statement(def.body[i]).kind else { panic!("call statement") };
        let Expr::Call { function, args } = &ast.expression(id).kind else { panic!("call") };
        (*function, args.as_ref())
    };
    use Argument::{DoubleStar, Named, Positional, Star};
    assert!(matches!(call(0).1, [Positional(_)]));
    assert!(matches!(call(1).1, [Positional(_), Positional(_)]));
    assert!(matches!(call(2).1, [Positional(_), Named(name, _)] if name.text(cst) == "grid"));
    assert!(matches!(call(3).1, [Star(_), DoubleStar(_)]));
    let Stmt::Assign(names, value) = &ast.statement(def.body[4]).kind else { panic!("assignment") };
    assert!(
        matches!(&ast.expression(*value).kind, Expr::Attribute(_, name) if name.text(cst) == "NMOS")
    );
    let (func, args) = call(5);
    let tree = layout.tree(TreeId::MODULE);
    assert!(matches!(tree.reference(func), Some(Reference::Local(_))));
    assert_eq!(tree.reference(func), tree.reference(names[0]));
    assert!(matches!(args, [Star(_), DoubleStar(_)]));
    let forms = [call(0), call(1), call(2), call(3), call(5)];
    laylark_testkit::record_equal!("review/call-forms", format!("{forms:?}").as_bytes())
}

#[test]
fn direct_arguments_keep_nested_sources_but_never_cross_expansions() -> std::io::Result<()> {
    use laylark_syntax::DirectContainer::*;
    let file = checked(concat!(
        "f(([tap(1)]), b={'x':[tap(2)]})\n",
        "f([i for i in range(3)], {'x':[i] for i in range(1)})\n",
        "f(*[[1], {'x':[2]}], **{'b':{'x':[2]}})\n",
        "f(raw, tap([1]), [1] if ok else [], set[int]([2]))\n",
    ));
    let ast = file.ast.as_ref().unwrap();
    let origins = ast.body()[1..]
        .iter()
        .map(|&stmt| {
            let Stmt::Expr(call) = ast.statement(stmt).kind else { panic!() };
            let Expr::Call { args, .. } = &ast.expression(call).kind else { panic!() };
            args.iter().map(|a| a.direct_container(ast)).collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let [Some(List([item])), Some(Dict([(Some(key), value)]))] = origins[0].as_slice() else {
        panic!()
    };
    assert!(ast.direct_container(*item).is_none());
    assert!(ast.direct_container(*key).is_none());
    assert!(matches!(ast.direct_container(*value), Some(List([_]))));
    let [Some(ListComprehension { .. }), Some(DictComprehension { value, .. })] =
        origins[1].as_slice()
    else {
        panic!()
    };
    assert!(matches!(ast.direct_container(*value), Some(List([_]))));
    assert!(origins[2..].iter().flatten().all(Option::is_none));
    laylark_testkit::record_equal!("review/direct-origins", format!("{origins:?}").as_bytes())
}
