use std::convert::Infallible;
use std::sync::Arc;

use laylark_diag::{RootId, Span, VPath};
use laylark_num::Num;
use laylark_syntax::*;

fn parse_text(text: &str) -> ParsedFile {
    let path = VPath::new(RootId(0), "edit.lyk").unwrap();
    let file = parse(Source::new(path, Arc::from(text.as_bytes())), &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{:?}", file.diagnostic);
    file
}

fn position(text: &str, needle: &str) -> u32 {
    u32::try_from(text.find(needle).unwrap()).unwrap()
}

#[test]
fn byte_queries_distinguish_boundaries_owners_and_trivia() -> std::io::Result<()> {
    let text = format!(
        "{FILE_MARKER}\r\n# leading\r\nx = [\r\n    1, # inline\r\n    # inner\r\n]\r\nif True:\r\n    # suite\r\n    π = 1\r\n# next\r\ny = κ\r\n# trailing"
    );
    let file = parse_text(&text);
    let cst = file.cst.as_ref().unwrap();
    let right = |offset| cst.token_at(offset, Boundary::Right).unwrap();
    let query = |needle| right(position(&text, needle));
    let span = |id| cst.element_span(id).unwrap();
    let owned = |comment| cst.trivia_owner(query(comment)).unwrap();
    let node =
        |needle| ElementId::Node(cst.node_at(position(&text, needle), Boundary::Right).unwrap());
    let inline = owned("# inline");
    assert_eq!(inline, ElementId::Token(query(", # inline")));
    assert_eq!(owned("# leading"), node("x = ["));
    assert_eq!(owned("# inner"), node("[\r\n"));
    assert_eq!(owned("# suite"), node("π ="));
    assert_eq!(owned("# next"), node("y = κ"));
    assert_eq!(owned("# trailing"), ElementId::Node(cst.root()));
    assert_eq!(cst.parent(ElementId::Node(cst.root())), None);

    let pi = position(&text, "π");
    assert_eq!(right(pi), right(pi + 1));
    assert_eq!(cst.token_at(pi + 1, Boundary::Left), Some(right(pi)));
    assert_eq!(cst.token_at(pi + 2, Boundary::Left), Some(right(pi)));
    assert_ne!(right(pi + 2), right(pi));
    assert!(cst.token_at(0, Boundary::Left).is_none());
    let eof = u32::try_from(text.len()).unwrap();
    assert!(cst.token_at(eof, Boundary::Right).is_none());
    assert_eq!(cst.token_at(eof, Boundary::Left), Some(query("# trailing")));

    let result = ["# leading", "# inline", "# inner", "# suite", "# next", "# trailing"]
        .map(|comment| (span(ElementId::Token(query(comment))), span(owned(comment))));
    laylark_testkit::record_equal!("cst/edit-queries", format!("{result:?}").as_bytes())
}

fn replace(
    b: &FragmentBuilder,
    id: BuildExpr,
    original: &str,
    span: Span,
    context: ExpressionContext,
) -> String {
    let start = span.start as usize;
    let end = span.end as usize;
    let prefix = &original[..start];
    let suffix = &original[end..];
    let mut result = prefix.to_owned();
    let output = write_fragment(
        b.fragment(Fragment::Expression(id)).unwrap(),
        FragmentPosition::Expression {
            context,
            adjacent: Adjacent { before: prefix.chars().next_back(), after: suffix.chars().next() },
        },
        &PrintOptions { record_ranges: true, ..PrintOptions::default() },
        |part| {
            result.push_str(part);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    assert_eq!(&result[..start], prefix);
    assert_eq!(result.len() - start, output.bytes as usize);
    result.push_str(suffix);
    assert_eq!(&result[start + output.bytes as usize..], suffix);
    result
}

#[test]
fn replacement_preserves_all_bytes_outside_the_selected_ranges() -> std::io::Result<()> {
    let original =
        format!("{FILE_MARKER}\r\n# 保留\r\nx = 10 - old  # keep spaces\r\ny = 0in [0, 4]");
    let file = parse_text(&original);
    let cst = file.cst.as_ref().unwrap();
    let old = |needle| {
        let tok = cst.token_at(position(&original, needle), Boundary::Right).unwrap();
        cst.token(tok).unwrap().span
    };
    let mut b = FragmentBuilder::default();
    let one = b.number(&Num::from(1)).unwrap();
    let four = b.number(&Num::from(4)).unwrap();
    let diff = b.binary(BinaryOp::Sub, four, one).unwrap();
    let edit = replace(
        &b,
        diff,
        &original,
        old("old"),
        ExpressionContext::Operand(BinaryOp::Sub, OperandSide::Right),
    );
    assert_eq!(edit, original.replace("old", "(4 - 1)"));
    let file = parse_text(&edit);
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    laylark_testkit::record_equal!("builder/edit-operand", edit.as_bytes())?;
    let edit = replace(
        &b,
        four,
        &original,
        old("0in"),
        ExpressionContext::Operand(BinaryOp::In, OperandSide::Left),
    );
    assert_eq!(edit, original.replace("0in", "4 in"));
    parse_text(&edit);
    laylark_testkit::record_equal!("builder/edit-adjacency", edit.as_bytes())
}

#[test]
fn target_and_statement_fragments_fit_their_positions() -> std::io::Result<()> {
    let mut b = FragmentBuilder::default();
    let name = b.name("new_target").unwrap();
    let target = b.target(name).unwrap();
    let rhs = b.boolean(true).unwrap();
    let assign = b.assign(target, rhs).unwrap();
    let mut out = String::new();
    write_fragment(
        b.fragment(Fragment::Target(target)).unwrap(),
        FragmentPosition::Target { adjacent: Adjacent { before: Some('r'), after: Some('i') } },
        &PrintOptions::default(),
        |part| {
            out.push_str(part);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    assert_eq!(out, " new_target ");
    let text = format!("{FILE_MARKER}\nfor{out}in []: pass\n");
    parse_text(&text);
    out.clear();
    write_fragment(
        b.fragment(Fragment::Statement(assign)).unwrap(),
        FragmentPosition::Statement { indent: 1 },
        &PrintOptions::default(),
        |part| {
            out.push_str(part);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    assert_eq!(out, "    new_target = True\n");
    let text = format!("{FILE_MARKER}\nif True:\n{out}");
    parse_text(&text);
    laylark_testkit::record_equal!("builder/edit-statement", text.as_bytes())
}
