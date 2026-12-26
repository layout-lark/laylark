mod common;
#[path = "replay/protocol.rs"]
mod protocol;

use common::*;
use laylark_lsp::Server;

const MARKER: &str = "from __future__ import laylark_0_2\n";
const FORMAT: &str = r#"{"jsonrpc":"2.0","id":"fmt","method":"textDocument/formatting","params":{"textDocument":{"uri":"untitled:测试"},"options":{"tabSize":4,"insertSpaces":true}}}"#;

fn change(version: i32, text: &str) -> String {
    let mut s = String::new();
    laylark_diag::render::string(&mut s, text);
    format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"untitled:测试","version":{version}}},"contentChanges":[{{"text":{s}}}]}}}}"#
    )
}

fn event(method: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/{method}","params":{{"textDocument":{DOC}}}}}"#
    )
}

#[test]
fn replay_full_session() {
    let valid =
        format!("{MARKER}def foo(x: num=1.0) -> num:\n    '文档 🦀'\n    return x\nv=foo(1)");
    let invalid = format!("{MARKER}v='😀'; missing\n");
    let messages = [
        INIT.to_string(),
        READY.to_string(),
        open(&valid),
        request("hover", 4, 3),
        request("definition", 4, 2),
        FORMAT.into(),
        change(2, &invalid),
        change(1, &valid),
        event("didSave"),
        event("didClose"),
        open("x = 0"),
        FORMAT.into(),
        event("didClose"),
        STOP.into(),
        EXIT.into(),
    ];
    let stream: Vec<u8> = messages.iter().flat_map(|m| frame(m)).collect();
    let mut server = Server::new();
    let expected = server.feed(&stream).unwrap();
    assert_eq!(server.exit_code(), Some(0));
    for chunk in [1, 3, 89] {
        let mut server = Server::new();
        let mut output = Vec::new();
        for part in stream.chunks(chunk) {
            output.extend(server.feed(part).unwrap());
        }
        assert_eq!(output, expected);
        assert_eq!(server.exit_code(), Some(0));
    }
    let rows = bodies(&expected);
    assert_eq!(rows.len(), 12, "{rows:#?}");
    assert!(rows[1].contains(r#""version":1,"diagnostics":[]"#));
    assert!(rows[2].contains(r#"function\ndef foo(x: num=1.0) -> num:\n\n文档 🦀"#), "{}", rows[2]);
    assert_eq!(
        rows[3],
        r#"{"jsonrpc":"2.0","id":7,"result":{"uri":"untitled:测试","range":{"start":{"line":1,"character":4},"end":{"line":1,"character":7}}}}"#
    );
    assert!(rows[4].contains(r#"v = foo(1)\n"#));
    assert!(rows[4].contains("1.0"));
    assert!(
        rows[5].contains(r#""start":{"line":1,"character":8},"end":{"line":1,"character":15}"#),
        "{}",
        rows[5]
    );
    assert!(rows[5].contains(r#""code":"E3-1""#));
    assert_eq!(rows[5], rows[6]);
    assert!(rows[7].contains(r#""diagnostics":[]"#));
    assert!(rows[8].contains("E1-1"));
    assert!(rows[9].contains(r#""result":[]"#));
    assert!(rows[10].contains(r#""diagnostics":[]"#));
    assert_eq!(rows[11], r#"{"jsonrpc":"2.0","id":99,"result":null}"#);
    assert_eq!(expected, golden(include_str!("replay/session.jsonl")));
}

#[test]
fn scopes_types_imports_and_captures() {
    let mut server = ready();
    let text = format!(
        "{MARKER}{}",
        concat!(
            "load('a.lyk', K='key')\nclass P:\n    'class docs'\n    value = 0\n",
            "x: num = 0.5\ndef outer(x: int):\n    y: P = P\n    def inner():\n",
            "        return x + y.value + K\n    return inner\nz = x\n",
        )
    );
    let opened = send(&mut server, &open(&text));
    assert!(opened.contains(r#""diagnostics":[]"#), "{opened}");
    let mut output = Vec::new();
    for (line, col, kind, target) in [
        (9, 15, "parameter\\nx: int", (6, 10)),
        (9, 19, "local variable\\ny: P", (7, 4)),
        (9, 29, "load alias\\nK='key'\\nLocal binding: K", (1, 14)),
        (7, 7, "class\\nclass P:\\n\\nclass docs", (2, 6)),
        (11, 4, "module variable\\nx: num", (5, 0)),
        (10, 12, "function\\ndef inner():", (8, 8)),
    ] {
        let hover_bytes = server.feed(&frame(&request("hover", line, col))).unwrap();
        let hover = bodies(&hover_bytes)[0];
        assert!(hover.contains(kind), "expected {kind}, got {hover}");
        let jump_bytes = server.feed(&frame(&request("definition", line, col))).unwrap();
        let jump = bodies(&jump_bytes)[0];
        assert!(
            jump.contains(&format!(r#""start":{{"line":{},"character":{}}}"#, target.0, target.1)),
            "{jump}"
        );
        output.extend(hover_bytes);
        output.extend(jump_bytes);
    }
    assert_eq!(output, golden(include_str!("replay/navigation.jsonl")));
}

#[test]
fn class_reads_wait_for_the_whole_declaration() {
    let mut s = ready();
    let text =
        format!("{MARKER}x = 1\nclass C:\n    x = x\n    y = len([])\n    len = 42\n    z = x\n");
    let reply = send(&mut s, &open(&text));
    assert!(reply.contains(r#""diagnostics":[]"#), "{reply}");
    for (line, column, target, kind) in
        [(3, 4, 3, "class attribute"), (3, 8, 1, "module variable"), (6, 8, 3, "class attribute")]
    {
        let jump = send(&mut s, &request("definition", line, column));
        assert!(jump.contains(&format!(r#""start":{{"line":{target},"#)), "{jump}");
        assert!(send(&mut s, &request("hover", line, column)).contains(kind));
    }
    for method in ["definition", "hover"] {
        assert!(send(&mut s, &request(method, 4, 8)).contains(r#""result":null"#));
    }
}

#[test]
fn class_targets_keep_their_local_binding() {
    for target in ["a", "a: int"] {
        let mut s = ready();
        let text = format!("{MARKER}class C:\n    {target} = 1\n    a = 2\n");
        let reply = send(&mut s, &open(&text));
        assert!(reply.contains(r#""diagnostics":[]"#), "{reply}");
        for line in [2, 3] {
            let jump = send(&mut s, &request("definition", line, 4));
            assert!(jump.contains(r#""start":{"line":2,"character":4}"#), "{jump}");
            let hover = send(&mut s, &request("hover", line, 4));
            assert!(hover.contains(&format!("class attribute\\n{target}")), "{hover}");
        }
    }
}

#[test]
fn annotated_assignment_does_not_annotate_its_comprehension() {
    let mut s = ready();
    send(&mut s, &open(&format!("{MARKER}xs: list[int] = [x for x in [1]]\n")));
    let hover = send(&mut s, &request("hover", 1, 17));
    assert!(hover.contains(r#"local variable\nx""#), "{hover}");
    assert!(send(&mut s, &request("hover", 1, 0)).contains("xs: list[int]"));
}

#[test]
fn diagnostics_related_locations_and_atomic_changes() {
    let mut server = ready();
    let duplicate = send(&mut server, &open(&format!("{MARKER}def f(): pass\ndef f(): pass\n")));
    assert!(duplicate.contains("E3-3") && duplicate.contains("relatedInformation"), "{duplicate}");
    assert!(duplicate.contains(r#""context":null"#));
    let invalid =
        change(2, "broken").replace(r#""text":"broken""#, r#""text":"broken","range":{}"#);
    assert!(send(&mut server, &invalid).is_empty());
    assert_eq!(send(&mut server, &event("didSave")), duplicate);
    assert!(
        send(&mut server, &change(2, &format!("{MARKER}x = 1.0\n")))
            .contains(r#""diagnostics":[]"#)
    );
    assert_eq!(send(&mut server, FORMAT), r#"{"jsonrpc":"2.0","id":"fmt","result":[]}"#);
    send(&mut server, &event("didClose"));
    assert!(send(&mut server, FORMAT).contains("-32803"));
}

#[test]
fn unsupported_versions_never_format() {
    // Spec 1.1. A source marker identifies exactly one supported version.
    for version in ["laylark_0_1", "laylark_0_3", "other"] {
        let mut s = ready();
        let report = send(&mut s, &open(&format!("from __future__ import {version}\nx=1\n")));
        assert!(report.contains("E1-1") && report.contains("laylark_0_2"), "{report}");
        assert!(send(&mut s, FORMAT).contains(r#""result":[]"#));
    }
}

#[test]
fn formatting_loads_preserves_paths_and_is_idempotent() {
    // Spec 4.3.2. Formatting preserves the original path spelling.
    let mut s = ready();
    let source =
        format!("{MARKER}load( '@pdk/./api.lyk','A',b='B' )\nload('./_local.lyk','C')\nx=A+b+C");
    let opened = send(&mut s, &open(&source));
    assert!(opened.contains(r#""diagnostics":[]"#), "{opened}");
    let formatted = send(&mut s, FORMAT);
    assert!(formatted.contains(r#"load('@pdk/./api.lyk', 'A', b='B')"#), "{formatted}");
    assert!(formatted.contains(r#"load('./_local.lyk', 'C')"#));
    assert!(formatted.contains("x = A + b + C"));
    let new = formatted
        .split_once(r#""newText":""#)
        .unwrap()
        .1
        .strip_suffix(r#""}]}"#)
        .unwrap()
        .replace("\\n", "\n");
    send(&mut s, &change(2, &new));
    assert!(send(&mut s, FORMAT).contains(r#""result":[]"#));
}
