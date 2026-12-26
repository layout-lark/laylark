use std::sync::Arc;

use laylark_diag::{Loc, RootId, VPath};
use laylark_syntax::*;

fn source(bytes: &[u8]) -> Source {
    Source::new(VPath::new(RootId(0), "pkg.lyk").unwrap(), Arc::from(bytes))
}

fn same_error(bytes: &[u8], code: &str) -> u32 {
    let input = source(bytes);
    let options = ParseOptions::default();
    let strict = parse_v2(input.clone(), &options).diagnostic.unwrap();
    assert_eq!(strict.code.as_str(), code);
    assert_eq!(parse(input, &options).diagnostic.unwrap(), strict);
    let Some(Loc::Text(loc)) = &strict.loc else { panic!("{strict:?}") };
    loc.start.line
}

#[test]
fn package_uses_identifier_normalization_but_the_marker_is_literal() {
    let call = "ｐackage(name='p', version='1')";
    let input = source(format!("{FILE_MARKER_V2}\n{call}").as_bytes());
    let options = ParseOptions::default();
    assert!(parse_v2(input, &options).ast.unwrap().info().imports.is_empty());
    same_error(call.as_bytes(), "E1-1");
    for marker in [
        "ｆrom __future__ import laylark_0_2",
        "from __ｆuture__ import laylark_0_2",
        "from __future__ ｉmport laylark_0_2",
        "from __future__ import ｌaylark_0_2",
    ] {
        same_error(format!("{marker}\n{call}").as_bytes(), "E1-1");
    }
}

#[test]
fn unsupported_version_precedes_body_lexical_errors() {
    for (prefix, line) in [("", 1), (" \r\n# header\r\n'''module\r\ndoc'''\r\n\n", 6)] {
        for body in ["x = 0b1", "x = 'open", "x = '''open", "x = f'{0b1}'", "x = f'{}'", "x = ("] {
            for version in ["laylark_0_1", "laylark_1_0", "laylark_0_3"] {
                let text = format!("{prefix}from __future__ import {version} # old\r\n{body}");
                assert_eq!(same_error(text.as_bytes(), "E1-1"), line, "{text:?}");
            }
            let text = format!("{prefix}{FILE_MARKER}\r\n{body}");
            same_error(text.as_bytes(), "E1-2");
        }
        let header = format!("{prefix}from __future__ import laylark_0_1\n");
        assert_eq!(same_error(&[header.as_bytes(), b"\xff"].concat(), "E1-1"), line);
    }
}

fn assert_header_lexical_error(header: &str, column: u32) {
    let default = ParseOptions::default();
    // With one slot, a body scan error can evict the header diagnostic from the CST.
    let capped = ParseOptions { limits: Limits { diagnostics: 1, ..Limits::default() } };
    for (prefix, line) in [("", 1), ("# comment\n'doc'\n", 3)] {
        for (body, options) in [("x = 1", default), ("x = 0b1", default), ("x = (", capped)] {
            let text = format!("{prefix}{header}\n{body}");
            for parser in [parse, parse_v2] {
                let error = parser(source(text.as_bytes()), &options).diagnostic.unwrap();
                let Some(Loc::Text(loc)) = &error.loc else { panic!("{error:?}") };
                assert_eq!(
                    (error.code.as_str(), loc.start.line, loc.start.col),
                    ("E1-2", line, column),
                    "{text:?}"
                );
            }
        }
    }
}

#[test]
fn header_f_string_errors_precede_marker_and_body_errors() {
    assert_header_lexical_error(r#"f"{}""#, 3);
    for version in ["laylark_0_1", "laylark_0_2"] {
        for field in [r#"f"{}""#, r#"f"}""#] {
            assert_header_lexical_error(&format!("from __future__ import {version} {field}"), 38);
        }
    }
}

#[test]
fn malformed_number_in_place_of_version_precedes_marker_and_body_errors() {
    assert_header_lexical_error("from __future__ import 6burgle", 24);
    assert_eq!(same_error(b"from __future__ import aylark_1_0\nx = 0b1", "E1-2"), 2);
}

#[test]
fn lexical_errors_before_and_within_the_version_header_keep_priority() {
    let old = "from __future__ import laylark_0_1";
    for doc in ["'''unterminated", "'unterminated", r"'\xzz'"] {
        for marker in [old, FILE_MARKER] {
            for body in ["x = 0b1", "x = ("] {
                let text = format!("# comment\n{doc}\n{marker}\n{body}");
                assert_eq!(same_error(text.as_bytes(), "E1-2"), 2, "{text:?}");
            }
        }
    }
    for (prefix, line) in [("", 1), ("'doc'\n", 2)] {
        for marker in
            [format!("{old} $"), format!("{old} 0b1"), format!("{old} 0x"), format!("$ {old}")]
        {
            let text = format!("{prefix}{marker}\nx = 0b1");
            assert_eq!(same_error(text.as_bytes(), "E1-2"), line);
        }
        let text = format!("{prefix}{old} $\nx = '''open");
        assert_eq!(same_error(text.as_bytes(), "E1-2"), line);
        let bytes = [prefix.as_bytes(), old.as_bytes(), b" # \xff\nx = 0b1"].concat();
        assert_eq!(same_error(&bytes, "E1-2"), line);
    }

    // A scan error in the body can evict the bad docstring escape from the CST.
    let input = source(format!("'\\xzz'\n{old}\nx = '''open").as_bytes());
    let options = ParseOptions { limits: Limits { diagnostics: 1, ..Limits::default() } };
    for parser in [parse, parse_v2] {
        let error = parser(input.clone(), &options).diagnostic.unwrap();
        assert_eq!(error.code.as_str(), "E1-2");
        assert!(matches!(&error.loc, Some(Loc::Text(loc)) if loc.start.line == 1));
    }
}

#[test]
fn leading_errors_precede_marker_check() {
    for prefix in [b"\xef\xbb\xbf".as_slice(), b"\xff", b"\xff\xfe\n"] {
        for text in [FILE_MARKER, FILE_MARKER_V2, ""] {
            same_error(
                &[prefix, text.as_bytes(), b"\npackage(name='p', version='1')"].concat(),
                "E1-2",
            );
        }
        same_error(&[FILE_MARKER_V2.as_bytes(), b"\n", prefix, b"package()"].concat(), "E1-2");
        same_error(
            &[b"'doc'\n".as_slice(), prefix, FILE_MARKER.as_bytes(), b"\n"].concat(),
            "E1-2",
        );
        let doc = b"'doc'\n# comment\n\n".as_slice();
        same_error(&[doc, prefix, b"package(name='p', version='1')"].concat(), "E1-2");
    }
    same_error(format!("\u{feff}{FILE_MARKER}\n").as_bytes(), "E1-2");
}

#[test]
fn missing_module_bindings_are_safe_to_query() {
    let file = parse_v2(
        source(format!("{FILE_MARKER_V2}\nload('a.lyk', a='A')\nx = a").as_bytes()),
        &ParseOptions::default(),
    );
    let mut layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let Import::Load { symbols, .. } = &file.ast.as_ref().unwrap().info().imports[0];
    let item = &symbols[0];
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Assign(targets, _) = &ast.statement(ast.body()[2]).kind else { panic!() };
    let target = |r: &Resolution| r.target_binding(TreeId::MODULE, targets[0]);
    assert_eq!(target(&layout).unwrap().slot.index(), 1);
    layout.scopes[0].bindings.truncate(1);
    assert_eq!(target(&layout), None);
    assert_eq!(item.local_name(&layout), Some("a"));
    layout.scopes[0].bindings.clear();
    assert_eq!(target(&layout), None);
    assert_eq!(item.local_name(&layout), None);
    assert_eq!(item.slot(&layout), None);
    layout.scopes.clear();
    assert_eq!(target(&layout), None);
    assert_eq!(item.local_name(&layout), None);
    assert_eq!(item.slot(&layout), None);
    assert_eq!(layout.module_exports().next(), None);
}
