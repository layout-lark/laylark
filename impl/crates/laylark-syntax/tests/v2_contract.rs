//! R2 §§5.1–5.3 and 6.2. Runtime binding and numeric promotion belong to W15.
use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_syntax::*;

fn checked(text: &str) -> ParsedFile {
    let source = Source::new(
        VPath::new(RootId(0), "r2.lyk").unwrap(),
        Arc::from(format!("{FILE_MARKER_V2}\n{text}").into_bytes()),
    );
    let file = parse_v2(source, &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{:?}", file.diagnostic);
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    file
}

#[test]
fn tuple_passes_child_context_and_star_cuts_it() -> std::io::Result<()> {
    let file = checked(concat!(
        "def f(x: tuple[list[num], dict[str, list[int]]]): pass\n",
        "f((([1], {'x': [2]})))\nf(*[([1], {'x': [2]})])\n",
    ));
    let ast = file.ast.as_ref().unwrap();
    let argument = |id| {
        let Stmt::Expr(call) = ast.statement(id).kind else { panic!() };
        let Expr::Call { args, .. } = &ast.expression(call).kind else { panic!() };
        args[0].direct_container(ast)
    };
    let witness = argument(ast.body()[2]);
    let Some(DirectContainer::Tuple([list, dict])) = witness else { panic!() };
    assert!(matches!(ast.direct_container(*list), Some(DirectContainer::List([_]))));
    let Some(DirectContainer::Dict([(Some(_), value)])) = ast.direct_container(*dict) else {
        panic!()
    };
    assert!(matches!(ast.direct_container(*value), Some(DirectContainer::List([_]))));
    assert!(argument(ast.body()[3]).is_none());
    laylark_testkit::record_equal!("v2/tuple", format!("{witness:?}").as_bytes())
}

#[test]
fn inherited_default_location_and_grid_presence_survive_parsing() -> std::io::Result<()> {
    let file = checked(concat!(
        "class I:\n    def f(self, n: int = 1): pass\n",
        "class P(I):\n    def f(cls, n = ((2.0))): pass\n",
        "sqrt_floor(4)\nsqrt_floor(4, grid=1)\nsqrt_ceil(4)\nsqrt_ceil(4, 1)\n",
        "trunc(4)\ntrunc(4, 1)\ntrunc(4, grid=1)\ntrunc(*(4,), **{'grid': 1})\n",
    ));
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Class { body, .. } = &ast.statement(ast.body()[2]).kind else { panic!() };
    let Stmt::Def(def) = &ast.statement(body[0]).kind else { panic!() };
    let p = &def.parameters[1];
    assert_eq!(p.annotation(), None);
    let span = p.default_span(ast).unwrap();
    assert_eq!(file.source.slice(span).unwrap(), b"2.0");
    let mut calls = Vec::new();
    for &stmt in &ast.body()[3..] {
        let Stmt::Expr(id) = ast.statement(stmt).kind else { panic!() };
        let Expr::Call { args, .. } = &ast.expression(id).kind else { panic!() };
        calls.push(args.as_ref());
    }
    use Argument::{Named, Positional};
    assert!(matches!(
        calls.as_slice(),
        [
            [Positional(_)],
            [Positional(_), Named(_, _)],
            [Positional(_)],
            [Positional(_), Positional(_)],
            [Positional(_)],
            [Positional(_), Positional(_)],
            [Positional(_), Named(_, _)],
            [Argument::Star(_), Argument::DoubleStar(_)]
        ]
    ));
    laylark_testkit::record_equal!("v2/default-grid", format!("{span:?} {calls:?}").as_bytes())
}

#[test]
fn r2_names_and_rule_keywords_are_ordinary_value_syntax() {
    checked(concat!(
        "m1: Layer = layer(68, 20)\nm2 = layer(69, 20)\nvia = layer(68, 44)\ncap = layer(89, 44)\n",
        "class P(BaseTech):\n    connectivity = connectivity(conductors=[m1, m2, cap], ",
        "connect=[connect(via, m1, m2, stop=cap), connect(via, cap, m2, within=cap)], ",
        "pin_map={m1: m2})\n",
        "@cell(name='tile_{name_layer(m1)}_{arg_hash()}', tech=BaseTech)\n",
        "def tile(spine: Path):\n    pts = spine.points\n    set_bbox(box((0,0),(10,4)))\n",
        "    set_bbox(box((1,1),(9,3)))\n    assert_connected(sel.self_pins(name='A'), expect=1)\n",
        "    assert_isolated(name='no_short')\n    assert_keepout(sel.own(m1), scope='own')\n",
        "def shadow(sel, set_bbox): return sel(set_bbox)\n",
    ));
}
