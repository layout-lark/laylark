//! Spec 19.6 and toolchain section 10. Keep fixtures host-independent.
use laylark_conformance::{Json, Observation, compare, frontend, object, select, summarize};

#[test]
fn select_before_running() {
    let rows = r#"{"cases":[{"id":"z","file":"dir/x"},{"id":"a","file":"y","expect":{"result":"success"}}]}"#;
    let all = select(rows, "").unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(select(rows, "a").unwrap(), all[..1]);
    assert!(select(rows, "missing").unwrap().is_empty());
    for bad in [
        rows.replace("dir/x", "../x"),
        rows.replace("dir/x", "D:/x"),
        rows.replace("\"z\"", "\"a\""),
        "{}".into(),
    ] {
        assert!(select(&bad, "missing").is_err());
    }
}

fn obs(exit: u8, body: &str) -> Observation {
    Observation { exit, report: Json::parse(body).unwrap() }
}

#[test]
fn syntax_and_resolution() {
    // Spec 1.1, 3.1. Avoid the historical v1 parser defaults.
    let src = b"from __future__ import laylark_0_2\nx = Missing\n";
    assert_eq!(
        frontend("case.lyk", src.to_vec()).unwrap(),
        obs(1, r#"{"code":"E3-1","file":"case.lyk","line":2,"column":5}"#)
    );
    assert_eq!(
        frontend("case.lyk", b"from __future__ import laylark_0_2\nx = 1\n".to_vec()).unwrap(),
        obs(0, "{}")
    );
}

#[test]
fn only_oracle_exit_three_is_uncovered() {
    let left = obs(0, r#"{"a/b":[null],"key":null}"#);
    let right = obs(3, r#"{"a/b":[false]}"#);
    let Json::Object(row) = compare(&left, &right) else { panic!() };
    assert_eq!(row["paths"], Json::parse(r#"["/exit","/report/a~1b/0","/report/key"]"#).unwrap());
    assert_eq!(row["status"], Json::String("difference".into()));
    let Json::Object(reverse) = compare(&right, &left) else { panic!() };
    assert_eq!(reverse["status"], Json::String("uncovered".into()));
}

#[test]
fn report_order_is_independent_of_scheduling() {
    let row = |id: &str| {
        object([
            ("id", Json::String(id.into())),
            ("oracle", obs(0, "{}").json()),
            ("candidate", obs(0, "{}").json()),
        ])
    };
    let run = |a, b| summarize(&Json::Array(vec![row(a), row(b)])).map(|v| v.encode().unwrap());
    assert_eq!(run("b", "a").unwrap(), run("a", "b").unwrap());
    assert!(run("a", "a").is_err());
    assert!(summarize(&Json::parse("[{}]").unwrap()).is_err());
}
