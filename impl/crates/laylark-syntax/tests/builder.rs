use std::convert::Infallible;
use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_num::Num;
use laylark_syntax::*;

mod syntax_dump;

fn parse_body(body: &str) -> ParsedFile {
    parsed(&format!("{FILE_MARKER}\n{body}"))
}

fn parsed(source: &str) -> ParsedFile {
    let path = VPath::new(RootId(0), "generated.lyk").unwrap();
    let parsed = parse(Source::new(path, Arc::from(source.as_bytes())), &ParseOptions::default());
    assert!(parsed.diagnostic.is_none(), "{:?}\n{source}", parsed.diagnostic);
    parsed
}

fn dump(parsed: &ParsedFile) -> String {
    syntax_dump::dump(parsed.cst.as_ref().unwrap(), parsed.ast.as_ref().unwrap())
}

fn fragment(
    builder: &FragmentBuilder,
    root: Fragment,
    position: FragmentPosition,
) -> (String, PrintOutput) {
    let mut out = String::new();
    let printed = write_fragment(
        builder.fragment(root).unwrap(),
        position,
        &PrintOptions { record_ranges: true, ..PrintOptions::default() },
        |chunk| {
            out.push_str(chunk);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    assert_eq!(printed.bytes as usize, out.len());
    (out, printed)
}

#[test]
fn generated_slice_of_match_round_trips_as_an_expression() {
    let mut b = FragmentBuilder::default();
    let base = b.name("match").unwrap();
    let slice =
        b.subscript(base, Subscript::Slice { start: None, stop: None, step: None }).unwrap();
    let (out, _) = fragment(&b, Fragment::Expression(slice), FragmentPosition::default());
    assert_eq!(out, "match[:]");
    let file = parse_body(&format!("match = [1]\n{out}\n"));
    assert!(file.ast.is_some());
}

#[test]
fn generates_a_resolvable_module_and_occurrence_ranges() -> std::io::Result<()> {
    let mut module = ModuleBuilder::default();
    let load = module
        .load(
            "./helper.lyk",
            &[
                LoadItem { alias: None, symbol: "coords" },
                LoadItem { alias: Some("value"), symbol: "value" },
            ],
        )
        .unwrap();
    module.load("@pdk/tech.lyk", &[LoadItem { alias: Some("dep"), symbol: "Tech" }]).unwrap();
    let b = module.syntax();
    let base = b.name("BaseTech").unwrap();
    let req = b.name("dep").unwrap();
    let field = b.name("field").unwrap();
    let field = b.assign(b.target(field).unwrap(), req).unwrap();
    let class = b.class("Tech", &[base], &[field]).unwrap();
    let tech = b.name("Tech").unwrap();
    let name_template = b.string("tile_{n}").unwrap();
    let four = b.number(&Num::from(4)).unwrap();
    let cell = b
        .define(
            "make",
            &[BuildParameter { name: "n", kind: ParameterKind::Normal, default: Some(four) }],
            Some(Decorator {
                kind: DecoratorKind::Cell,
                arguments: &[
                    BuildArgument::Named("name", name_template),
                    BuildArgument::Named("tech", tech),
                ],
            }),
            &[],
        )
        .unwrap();
    let print = b.name("print").unwrap();
    let coords = b.name("coords").unwrap();
    let value = b.name("value").unwrap();
    let kwargs = b.name("kw").unwrap();
    let pair = b.tuple(&[four]).unwrap();
    let flag = b.name("flag").unwrap();
    let call = b
        .call(
            print,
            &[
                BuildArgument::Positional(coords),
                BuildArgument::Named("hint", value),
                BuildArgument::Star(pair),
                BuildArgument::DoubleStar(kwargs),
            ],
        )
        .unwrap();
    let ret = b.return_value(Some(call)).unwrap();
    let branch = b.if_then(flag, &[ret], &[]).unwrap();
    let yes = b.boolean(true).unwrap();
    let calculate = b
        .define(
            "calculate",
            &[
                BuildParameter {
                    name: "flag",
                    kind: ParameterKind::KeywordOnly,
                    default: Some(yes),
                },
                BuildParameter { name: "kw", kind: ParameterKind::VarKeywords, default: None },
            ],
            None,
            &[branch],
        )
        .unwrap();
    for id in [class, cell, calculate] {
        module.push(id).unwrap();
    }
    let mut out = String::new();
    let ranges = write_module(
        &module.finish(),
        &PrintOptions { record_ranges: true, ..PrintOptions::default() },
        |chunk| {
            out.push_str(chunk);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    let file = parsed(&out);
    let checked = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    assert_eq!(
        checked.module_exports().map(|(_, name)| name).collect::<Vec<_>>(),
        ["Tech", "make", "calculate"]
    );
    assert_eq!(file.ast.as_ref().unwrap().info().imports.len(), 2);
    let handwritten = parse_body(concat!(
        "load('./helper.lyk', 'coords', value='value')\n",
        "load('@pdk/tech.lyk', dep='Tech')\n",
        "class Tech(BaseTech):\n    field = dep\n",
        "@cell(name='tile_{n}', tech=Tech)\ndef make(n=4): pass\n",
        "def calculate(*, flag=True, **kw):\n    if flag: return print(coords, hint=value, *(4,), **kw)\n",
    ));
    assert_eq!(dump(&file), dump(&handwritten));
    let slices = |id| {
        ranges
            .ranges
            .iter()
            .filter(move |r| r.id == id)
            .map(|r| &out[r.span.start as usize..r.span.end as usize])
            .collect::<Vec<_>>()
    };
    assert_eq!(slices(BuildId::Marker), [FILE_MARKER]);
    assert!(slices(BuildId::Declaration(load))[0].starts_with("load("));
    assert_eq!(slices(BuildId::Expression(four)), ["4", "4"]);
    laylark_testkit::record_equal!("builder/module", out.as_bytes())?;
    laylark_testkit::record_equal!("builder/module-ranges", format!("{ranges:?}").as_bytes())
}

#[test]
fn precedence_and_exact_literal_construction() -> std::io::Result<()> {
    let mut b = FragmentBuilder::default();
    let one = b.number(&Num::from(1)).unwrap();
    let two = b.number(&Num::from(2)).unwrap();
    let three = b.number(&Num::from(3)).unwrap();
    let minus = b.number(&Num::from(-2)).unwrap();
    let ratio = Num::from(-1).div(&Num::from(3)).unwrap();
    let repeating = b.number(&ratio).unwrap();
    let finite = Num::from_literal("0.10000000000000001", 128).unwrap();
    let decimal = b.number(&finite).unwrap();
    let mul = b.binary(BinaryOp::Mul, two, three).unwrap();
    let div = b.binary(BinaryOp::Div, one, mul).unwrap();
    let power = b.binary(BinaryOp::Pow, minus, div).unwrap();
    let power_left = b.binary(BinaryOp::Pow, power, minus).unwrap();
    let attr = b.attribute(one, "real").unwrap();
    let equal = b.binary(BinaryOp::Eq, one, two).unwrap();
    let compare = b.binary(BinaryOp::Eq, equal, equal).unwrap();
    let no = b.boolean(false).unwrap();
    let conditional = b.conditional(no, repeating, decimal).unwrap();
    let string = "\"é\\\r\n\t\0\u{85}🧪";
    let string_id = b.string(string).unwrap();
    let bytes = [0, b'"', b'\\', b'\r', 255, b'A', b' ', b'\n'];
    let bytes_id = b.bytes(&bytes).unwrap();
    let list = b.list(&[power_left, attr, compare, conditional, string_id, bytes_id]).unwrap();
    let (out, _) = fragment(&b, Fragment::Expression(list), FragmentPosition::default());
    let file = parse_body(&format!("x = {out}\n"));
    let expected = parse_body(concat!(
        "x = [((-2) ** (1 / (2 * 3))) ** -2, (1).real, ",
        "(1 == 2) == (1 == 2), (-1 / 3) if False else 0.10000000000000001, ",
        "'\"é\\\\\\r\\n\\t\\x00\\u0085🧪', b'\\x00\"\\\\\\r\\xffA \\n']\n",
    ));
    assert_eq!(dump(&file), dump(&expected), "{out}");
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    assert!(ast.expressions().any(
        |(_, n)| matches!(n.kind, Expr::Number(num) if num.value(cst, 128) == Ok(finite.clone()))
    ));
    assert!(
        ast.expressions().any(|(_, n)| matches!(&n.kind, Expr::String(s) if s.as_ref() == string))
    );
    assert!(
        ast.expressions().any(|(_, n)| matches!(&n.kind, Expr::Bytes(b) if b.as_ref() == bytes))
    );
    assert!(out.contains("(-1 / 3)"));
    assert!(out.contains("(1).real"));
    laylark_testkit::record_equal!("builder/expressions", out.as_bytes())
}

#[test]
fn rejects_bad_shapes_positions_and_unbounded_expansion() {
    let mut b = FragmentBuilder::default();
    assert!(b.name("from").is_err());
    assert!(b.name("broken-name").is_err());
    let id = b.name("K").unwrap();
    assert!(b.call(id, &[BuildArgument::Named("x", id), BuildArgument::Positional(id)]).is_err());
    let n = b.number(&Num::from(2)).unwrap();
    assert!(b.target(n).is_err());
    assert!(b.binary(BinaryOp::Is, id, n).is_err());
    let mut graph = b.list(&[id]).unwrap();
    for _ in 0..12 {
        graph = b.tuple(&[graph, graph]).unwrap();
    }
    let built = || b.fragment(Fragment::Expression(graph)).unwrap();
    assert_eq!(
        write_fragment(
            built(),
            FragmentPosition::Statement { indent: 0 },
            &PrintOptions::default(),
            |_| Ok::<_, ()>(())
        ),
        Err(PrintError::InvalidPosition),
    );
    let bytes = PrintOptions { max_bytes: 128, ..PrintOptions::default() };
    assert_eq!(
        write_fragment(built(), FragmentPosition::default(), &bytes, |_| Ok::<_, ()>(())),
        Err(PrintError::Limit("output bytes")),
    );
    let depth = PrintOptions { max_depth: 2, ..PrintOptions::default() };
    assert_eq!(
        write_fragment(built(), FragmentPosition::default(), &depth, |_| Ok::<_, ()>(())),
        Err(PrintError::Limit("nesting")),
    );
    let mut calls = 0;
    assert_eq!(
        write_fragment(built(), FragmentPosition::default(), &PrintOptions::default(), |_| {
            calls += 1;
            Err("closed")
        }),
        Err(PrintError::Sink("closed")),
    );
    assert_eq!(calls, 1);
}
