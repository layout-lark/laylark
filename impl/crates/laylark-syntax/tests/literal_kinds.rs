//! Review §9.25 L2. Test source categories independently of the old value-only S3 dump.

use std::convert::Infallible;
use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_num::{Num, NumError};
use laylark_syntax::{
    BinaryOp, BuildError, BuildExpr, BuildLimits, Expr, FILE_MARKER, Fragment, FragmentBuilder,
    FragmentPosition, NumberLiteral, ParseOptions, ParsedFile, PrintOptions, Source, Stmt, parse,
    write_fragment,
};

fn parsed(expr: &str) -> ParsedFile {
    let text = format!("{FILE_MARKER}\nx = {expr}\n");
    let path = VPath::new(RootId(0), "literal.lyk").unwrap();
    let file = parse(Source::new(path, Arc::from(text.into_bytes())), &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{expr}: {:?}", file.diagnostic);
    file
}

fn literal(file: &ParsedFile) -> NumberLiteral {
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Assign(_, value) = ast.statement(ast.body()[1]).kind else { panic!("assignment") };
    let Expr::Number(literal) = ast.expression(value).kind else { panic!("literal") };
    literal
}

fn written(builder: &FragmentBuilder, expression: BuildExpr) -> String {
    let mut out = String::new();
    write_fragment(
        builder.fragment(Fragment::Expression(expression)).unwrap(),
        FragmentPosition::default(),
        &PrintOptions::default(),
        |chunk| {
            out.push_str(chunk);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    out
}

#[test]
fn source_kind_survives_conversion_generation_and_reparsing() -> std::io::Result<()> {
    let mut records = String::new();
    for (source, is_int, expected) in [
        ("0", true, "0"),
        ("0XFE", true, "254"),
        ("0xe", true, "14"),
        ("0o10", true, "8"),
        ("1", true, "1"),
        ("1.0", false, "1.0"),
        ("1e0", false, "1.0"),
        ("4.", false, "4.0"),
        ("40E-1", false, "4.0"),
        (".5", false, "0.5"),
        ("0.00", false, "0.0"),
        ("0.10000000000000001", false, "0.10000000000000001"),
    ] {
        let file = parsed(source);
        let token = literal(&file);
        let cst = file.cst.as_ref().unwrap();
        assert_eq!(token.spelling(cst), source);
        assert_eq!(token.is_int_literal(cst), is_int, "{source}");
        let value = token.value(cst, 128).unwrap();
        let mut builder = FragmentBuilder::default();
        let node =
            if token.is_int_literal(cst) { builder.int(&value) } else { builder.num(&value) };
        let output = written(&builder, node.unwrap());
        assert_eq!(output, expected);
        let copy = parsed(&output);
        let emitted = literal(&copy);
        let tree = copy.cst.as_ref().unwrap();
        assert_eq!(emitted.is_int_literal(tree), is_int);
        assert_eq!(emitted.value(tree, 128).unwrap(), value);
        records.push_str(&format!("{source} {is_int} {output}\n"));
    }
    laylark_testkit::record_equal!("syntax/literal-kinds", records.as_bytes())
}

#[test]
fn explicit_num_preserves_sign_precedence_and_division() {
    let mut b = FragmentBuilder::default();
    let negative = Num::from(-4);
    let canonical = b.number(&negative).unwrap();
    assert_eq!(written(&b, canonical), "-4");
    let base = b.num(&negative).unwrap();
    let exponent = b.int(&Num::from(2)).unwrap();
    let power = b.binary(BinaryOp::Pow, base, exponent).unwrap();
    let output = written(&b, power);
    assert_eq!(output, "(-4.0) ** 2");
    let file = parsed(&output);
    let ast = file.ast.as_ref().unwrap();
    let cst = file.cst.as_ref().unwrap();
    assert!(ast.expressions().any(|(_, node)| matches!(node.kind, Expr::Unary("-", id)
        if matches!(ast.expression(id).kind, Expr::Number(n) if !n.is_int_literal(cst)))));
    let fraction = Num::ratio(1, 3).unwrap();
    assert!(matches!(b.int(&fraction), Err(BuildError::Invalid(_))));
    let third = b.num(&fraction).unwrap();
    assert_eq!(written(&b, third), "(1 / 3)");
    for expr in ["(1 / 3)", "4 / 2"] {
        let file = parsed(expr);
        assert!(
            file.ast.unwrap().expressions().any(|(_, n)| matches!(n.kind, Expr::Binary("/", ..)))
        );
    }
}

#[test]
fn category_lookup_needs_no_numeric_conversion_and_builders_charge_the_full_spelling() {
    let file = parsed("1e100000");
    let n = literal(&file);
    let cst = file.cst.as_ref().unwrap();
    assert!(!n.is_int_literal(cst));
    assert_eq!(n.value(cst, 8), Err(NumError::TooLarge));
    let mut b = FragmentBuilder::new(BuildLimits {
        number_bits: 3,
        payload_bytes: 2,
        ..BuildLimits::default()
    });
    assert_eq!(b.num(&Num::from(8)), Err(BuildError::Limit("number bits")));
    assert_eq!(b.int(&Num::from(8)), Err(BuildError::Limit("number bits")));
    assert_eq!(b.num(&Num::from(1)), Err(BuildError::Limit("payload bytes")));
    let one = b.int(&Num::from(1)).unwrap();
    assert_eq!(written(&b, one), "1");
}
