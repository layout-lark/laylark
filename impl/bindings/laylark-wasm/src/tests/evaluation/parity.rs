//! Compare errors at the E.5 boundary, including their stage and pointer.
use super::*;
use laylark_diag::{Context, render};

const CELL: &str = r#"{
    "schema":"laylark.eval_config","schema_version":"0.2","roots":{"app":{"path":"."}},
    "single_cell":{"root":"app","file":"main.lyk","cell":"unit",
        "tech":{"root":"app","file":"main.lyk","class":"T"},
        "grid":{"num":"1","den":"1000","text":"0.001"},
        "dbu":{"num":"1","den":"1000","text":"0.001"}
    }
}"#;

fn parse(bytes: &[u8]) -> Json {
    Json::parse(std::str::from_utf8(bytes).unwrap()).unwrap()
}

fn abi(id: u32, op: &str, doc: &str, from_file: bool) -> Json {
    let (extra, data) = if from_file {
        (
            format!(r#",{{"path":"eval-config.json","length":{}}}"#, doc.len()),
            format!("{SOURCE}{doc}"),
        )
    } else {
        (String::new(), SOURCE.into())
    };
    let config = if from_file { r#""eval-config.json""# } else { doc };
    let j = format!(
        r#"{{"files":[{{"path":"main.lyk","length":{}}}{extra}],"eval_config":{config},"op":"{op}","revision":"1"}}"#,
        SOURCE.len()
    );
    assert_eq!(submit(id, &j, &data), 0, "{j}");
    parse(&read(id, "diagnostic"))
}

fn parity(doc: &str, code: &str, path: Option<&str>) {
    let mut host = MemHost::new();
    let base = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
    host.insert_file(&base.join("main.lyk").unwrap(), SOURCE).unwrap();
    let delivery = eval::deliver_config(&host, doc.as_bytes(), &|s| base.resolve(s).ok()).unwrap();
    let Err(eval::EvalError::Diagnostic(native)) = delivery.outcome else {
        panic!("expected {code} for {doc}");
    };
    assert_eq!(native.code.as_str(), code, "{doc}");
    let Some(Context::ConfigPreflight { json_pointer, .. }) = &native.context else {
        panic!("expected configuration diagnostic");
    };
    if let Some(path) = path {
        assert_eq!(json_pointer, path);
    }
    let expected = Json::parse(&render::to_json(&native, &render::PlainSources)).unwrap();
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    for op in ["load", "record"] {
        for from_file in [true, false] {
            let actual = abi(id, op, doc, from_file);
            for k in ["code", "context"] {
                assert_eq!(request::field(&actual, k), request::field(&expected, k), "{op}: {doc}");
            }
            if native.message.starts_with("duplicate object key") {
                assert_eq!(
                    request::field(&actual, "message"),
                    request::field(&expected, "message")
                );
            }
        }
    }
    check_idle(id);
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn conservative_mode_rejects_relaxations() {
    for mode in [r#""mode":"conservative","#, ""] {
        let settings = r#""lenient":{"sqrt_floor_to":{"num":"1","den":"1000","text":"0.001"}},"#;
        let doc = CELL.replacen('{', &format!("{{{mode}{settings}"), 1);
        parity(&doc, "E4-10", Some("/lenient"));
    }
}

#[test]
fn assembly_and_physical_locators_precede_single_cell_declarations() {
    let invalid = CELL.replace(r#""dbu":{"num":"1","den":"1000","text":"0.001"}"#, r#""dbu":null"#);
    parity(&invalid, "E5-4", Some("/single_cell/dbu"));
    let missing = invalid.replace(r#""main.lyk","class""#, r#""missing.lyk","class""#);
    parity(&missing, "E4-10", Some("/single_cell/tech/file"));
    let mount = invalid.replace(r#""path":".""#, r#""path":".","mounts":{"lib":"absent"}"#);
    parity(&mount, "E4-10", Some("/roots/app/mounts/lib"));
}

#[test]
fn structured_arguments_distinguish_schema_errors_from_unsupported_values() {
    for (value, code) in [
        (r#"{"tuple":[3,2]}"#, "E4-10"),
        (r#"{"dict":[["a",3]]}"#, "E4-10"),
        (r#"{"entries":[["a",3]]}"#, "E5-1"),
        (r#"{"entries":[["a"]]}"#, "E4-10"),
        (r#"{"list":[{"kind":"int","value":1}]}"#, "E4-10"),
        (r#"{"layer":[65536,0]}"#, "E4-10"),
        (r#"{"kind":"num","value":"invalid"}"#, "E5-1"),
    ] {
        for argument in [format!(r#""pos_args":[{value}]"#), format!(r#""args":{{"v":{value}}}"#)] {
            let doc = CELL.replace(r#""cell":"unit""#, &format!(r#""cell":"unit",{argument}"#));
            parity(&doc, code, None);
        }
    }
}

#[test]
fn duplicate_config_keys_preserve_escaped_pointers_in_file_and_inline_forms() {
    let dup = CELL.replace(r#""path":".""#, r#""path":".","p\u0061th":"other""#);
    parity(&dup, "E4-10", Some("/roots/app/path"));
    let dup = CELL.replace(r#""cell":"unit""#, r#""cell":"unit","args":{"a~/b":[{"x":1,"x":2}]}"#);
    parity(&dup, "E4-10", Some("/single_cell/args/a~0~1b/0/x"));
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    let fields = r#","roots":{"workspace":{"path":".","label":"},\"op\":1","path":"."}}"#;
    assert_eq!(start_with(id, "record", SOURCE, 1, fields), 0);
    let diag = parse(&read(id, "diagnostic"));
    assert_eq!(request::field(&diag, "code").unwrap(), &Json::String("E4-10".into()));
    let ctx = request::field(&diag, "context").unwrap();
    assert_eq!(
        request::field(ctx, "json_pointer").unwrap(),
        &Json::String("/roots/workspace/path".into())
    );
    assert_eq!(start_with(id, "load", SOURCE, 2, fields), Failure::Stale as u32);
    for ambiguous in [r#","op":"record""#, r#","revision":"1""#] {
        assert_eq!(
            start_with(id, "load", SOURCE, 1, &format!("{fields}{ambiguous}")),
            Failure::Invalid as u32
        );
    }
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn imported_helper_retains_lexical_root_in_load_and_record() {
    let main = SOURCE.replace("A=layer", "load('@lib/util.lyk','helper')\nvalue=helper()\nA=layer");
    for (expr, kind) in [("1/0", "diagnostic"), ("int(4/2)", "warnings")] {
        let util = format!("from __future__ import laylark_0_2\ndef helper(): return {expr}\n");
        let id = ll_session_new(0);
        assert_eq!(send(id, OPEN.as_bytes(), None), 0);
        for op in ["load", "record"] {
            let j = format!(
                r#"{{"op":"{op}","revision":"1","entry_root":"app","entry_file":"main.lyk",
                "roots":{{"app":{{"path":".","mounts":{{"lib":"cells"}}}},"cells":{{"path":"."}},"zzz":{{"path":"."}}}},
                "files":[{{"path":"main.lyk","length":{}}},{{"path":"util.lyk","length":{}}}]}}"#,
                main.len(),
                util.len()
            );
            assert_eq!(submit(id, &j, &format!("{main}{util}")), 0);
            let result = parse(&read(id, if kind == "diagnostic" { kind } else { op }));
            let diagnostic = if kind == "diagnostic" {
                &result
            } else {
                let Json::Array(warnings) = request::field(&result, "warnings").unwrap() else {
                    panic!()
                };
                &warnings[0]
            };
            let loc = request::field(diagnostic, "loc").unwrap();
            assert_eq!(request::field(loc, "root").unwrap(), &Json::String("cells".into()));
            assert_eq!(request::field(loc, "file").unwrap(), &Json::String("util.lyk".into()));
        }
        assert_eq!(ll_session_drop(id), 0);
    }
}
