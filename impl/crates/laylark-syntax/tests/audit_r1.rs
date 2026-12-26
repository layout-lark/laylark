use std::convert::Infallible;
use std::sync::Arc;

use laylark_diag::{Loc, RootId, VPath};
use laylark_syntax::{FILE_MARKER, ParseOptions, ParsedFile, Source, parse};

fn module(body: &str) -> ParsedFile {
    let text = format!("{FILE_MARKER}\n{body}");
    let source =
        Source::new(VPath::new(RootId(0), "audit.lyk").unwrap(), Arc::from(text.as_bytes()));
    parse(source, &ParseOptions::default())
}

fn assert_error(file: &ParsedFile, code: &str, line: u32) {
    let error = file.diagnostic.as_ref().expect("expected a diagnostic");
    assert_eq!(error.code.as_str(), code, "{error:?}");
    let Some(Loc::Text(loc)) = &error.loc else { panic!("expected a source location") };
    assert_eq!(loc.start.line, line, "{error:?}");
    assert!(file.ast.is_none());
}

#[test]
fn bad_escapes_hidden_from_the_outer_string_scan_are_lexical_errors() {
    for escape in [r"\x", r"\u12", r"\uD800", r"\U00110000", r"\400", r"\q"] {
        // In the outer-token scan, the double quote inside the field ends the string
        // and the following hash starts a comment. The expanded scan sees the escape.
        let body = format!(r##"x = f"{{'a"#'}}" '{escape}'"##);
        let file = module(&body);
        assert_error(&file, "E1-2", 2);
        let mut recovered = Vec::new();
        file.cst
            .as_ref()
            .unwrap()
            .write_original(|bytes| {
                recovered.extend_from_slice(bytes);
                Ok::<_, Infallible>(())
            })
            .unwrap();
        assert_eq!(recovered, file.source.bytes());
    }
    let file = module(r#"x = f"\u00e9:{'text'}" "\x21""#);
    assert!(file.ast.is_some(), "{:?}", file.diagnostic);
}

#[test]
fn while_requires_one_expression_but_for_accepts_a_sequence() {
    assert_error(&module("while False,: pass"), "E1-3", 2);
    assert_error(&module("while False, True: pass"), "E1-3", 2);
    for body in ["while (False,): pass", "for x in 1, 2: pass"] {
        let file = module(body);
        assert!(file.ast.is_some(), "{body}: {:?}", file.diagnostic);
    }
}

#[test]
fn match_soft_keyword_leaves_slices_as_expressions() {
    for body in ["match = [1]\nmatch[:]", "match = [1]\nmatch[1:]", "match = [1]\nmatch[:]; x: int"]
    {
        let file = module(body);
        if body.ends_with("int") {
            assert_error(&file, "E1-5", 3);
            assert!(file.diagnostic.unwrap().suggestion.unwrap().contains("x: T = ABSTRACT"));
        } else {
            assert!(file.ast.is_some(), "{body}: {:?}", file.diagnostic);
        }
    }
    let file = module("match [1]:\n    case [1]: pass");
    assert_error(&file, "E1-5", 2);
    assert_eq!(file.diagnostic.unwrap().suggestion.as_deref(), Some("use if, elif and else"));
}

#[test]
fn template_depth_preserves_the_resource_abort_and_source_anchor() {
    for expr in [format!("{}1", "-".repeat(96)), ["1"; 129].join(" + ")] {
        assert_error(&module(&format!("x = {expr}")), "limit:syntax-grammar", 2);
        let template = format!("'prefix_{{{expr}}}'");
        let file =
            module(&format!("@cell(\n    name={template},\n    tech=BaseTech)\ndef C(): pass"));
        assert_error(&file, "limit:syntax-grammar", 3);
        let error = file.diagnostic.unwrap();
        let Some(Loc::Text(loc)) = error.loc else { panic!("expected an original location") };
        assert_eq!(file.source.slice(loc.span), Some(template.as_bytes()));
    }
    for template in ["{1+}", "{01}", "{(1, 2}"] {
        assert_error(
            &module(&format!("@cell(name='{template}', tech=BaseTech)\ndef C(): pass")),
            "E5-3",
            2,
        );
    }
}
