mod common;
#[path = "project/identity.rs"]
mod identity;
#[path = "project/materialize.rs"]
mod materialize;
#[path = "project/mounts.rs"]
mod mounts;
#[path = "project/overlap.rs"]
mod overlap;
use common::*;
use laylark_host::{MemHost, RootKind, VPath};
use laylark_lsp::{Server, Workspace};
use std::sync::Arc;

const MARKER: &str = "from __future__ import laylark_0_2\n";
const MAIN: &str = "file:///ws/main.lyk";
const LIB: &str = "file:///ws/lib%20one.lyk";
const SAVE: &str = r#"{"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":"file:///ws/main.lyk"}}}"#;
const CLOSE: &str = r#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":"file:///ws/lib%20one.lyk"}}}"#;
fn doc(uri: &str, text: &str) -> String {
    open(&format!("{MARKER}{text}")).replace("untitled:测试", uri)
}
fn query(method: &str, line: u32, col: u32) -> String {
    request(method, line, col).replace("untitled:测试", MAIN)
}
fn server() -> Server {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    host.insert_file(&VPath::new(root, "bad.lyk").unwrap(), b"\xff").unwrap();
    for (file, body) in [
        ("api.lyk", "@abstract\nclass Api(BaseTech):\n    metal = ABSTRACT\n"),
        ("lib one.lyk", "def scale(x: int):\n    'on disk'\n    return x\n"),
        (
            "math.lyk",
            "class Math:\n    factor = 2\n    def scale(self, x: int=3): return x\nfactor = 2\n",
        ),
    ] {
        host.insert_file(&VPath::new(root, file).unwrap(), format!("{MARKER}{body}")).unwrap();
    }
    let ws = Workspace::new(Arc::new(host), "file:///ws").unwrap();
    let mut s = Server::with_workspace(ws);
    send(&mut s, INIT);
    send(&mut s, READY);
    s
}

#[test]
fn overlay_replay() {
    let mut s = server();
    let input = [
        doc(MAIN, "load('lib one.lyk', f='scale')\ny = f(1)\n"),
        SAVE.into(),
        query("hover", 2, 4),
        doc(LIB, "# unsaved\ndef scale(x: num):\n    'in memory 😀'\n    return x\n"),
        query("definition", 2, 4),
        query("hover", 2, 4),
        CLOSE.into(),
        query("definition", 2, 4),
        query("hover", 2, 4),
        doc(LIB, "a = '😀'; fail('dependency')\ndef scale(x): return x\n"),
        SAVE.into(),
        CLOSE.into(),
        SAVE.into(),
    ];
    let stream: Vec<_> = input.iter().flat_map(|msg| frame(msg)).collect();
    let bytes = s.feed(&stream).unwrap();
    let rows = bodies(&bytes);
    assert_eq!(bytes, golden(include_str!("replay/project.jsonl")));
    assert!(rows[2].contains("on disk"));
    assert!(rows[4].contains(LIB) && rows[4].contains(r#""line":2,"character":4"#));
    assert!(rows[5].contains("in memory 😀"));
    assert!(rows[7].contains(r#""line":1,"character":4"#));
    assert_eq!(rows[2], rows[8]);
    assert!(rows.iter().any(|r| r.contains(LIB) && r.contains("E2-9")));
    assert!(rows.last().unwrap().contains(r#""diagnostics":[]"#));
    send(&mut s, STOP);
    send(&mut s, EXIT);
    assert_eq!(s.exit_code(), Some(0));
}

#[test]
fn loaded_class_members_and_completion() {
    for tail in ["p.scale(1)", "p.", "p.sc"] {
        let mut s = server();
        send(&mut s, &doc(MAIN, &format!("load('./math.lyk', p='Math')\ny = {tail}\n")));
        let items = send(&mut s, &query("completion", 2, if tail == "p.sc" { 8 } else { 6 }));
        assert!(items.contains("x: int=…)") && items.contains("factor"), "{items}");
        if tail == "p.scale(1)" {
            let root = send(&mut s, &query("definition", 2, 4));
            assert!(root.contains("file:///ws/math.lyk"), "{root}");
            let jump = send(&mut s, &query("definition", 2, 6));
            assert!(jump.contains("file:///ws/math.lyk"), "{jump}");
            let hover = send(&mut s, &query("hover", 2, 6));
            assert!(hover.contains("def scale(self, x: int=3):"), "{hover}");
        }
    }
}

#[test]
fn only_declared_tech_members_and_no_entry_execution() {
    let mut s = server();
    send(
        &mut s,
        &doc(
            MAIN,
            concat!(
                "load('api.lyk','Api')\nclass Tech(Api):\n    dbu=nm\n    grid=nm\n    metal=layer(1,2)\n    private_layer=metal\n",
                "@cell(tech=Api)\ndef render():\n    value = tech().metal\n",
                "@entry(tech=Tech,dbu=nm,grid=nm)\ndef main():\n    fail('must not run')\n"
            ),
        ),
    );
    let saved = send(&mut s, SAVE);
    assert!(saved.contains(r#""diagnostics":[]"#), "{saved}");
    let items = send(&mut s, &query("completion", 9, 19));
    assert!(items.contains("metal") && !items.contains("private_layer"), "{items}");
    let jump = send(&mut s, &query("definition", 9, 19));
    assert!(jump.contains("api.lyk"), "{jump}");
}

#[test]
fn changed_dependency_invalidates_snapshot_and_shadowed_alias_stays_local() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "load('lib one.lyk', f='scale')\ndef g(f): return f\ny=f(1)\n"));
    send(&mut s, &doc(LIB, "def scale(x): return x\n"));
    assert!(send(&mut s, &query("hover", 3, 2)).contains("scale(x)"));
    let change = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///ws/lib%20one.lyk","version":2},"contentChanges":[{"text":"from __future__ import laylark_0_2\ndef scale(n): return n\n"}]}}"#;
    send(&mut s, change);
    assert!(send(&mut s, &query("hover", 3, 2)).contains("scale(n)"));
    assert!(send(&mut s, &query("hover", 2, 17)).contains("parameter"));
}

#[test]
fn closed_dependency_and_snapshot_limits() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "load('bad.lyk', 'a')\n"));
    let report = send(&mut s, SAVE);
    assert!(report.contains("file:///ws/bad.lyk") && report.contains("E1-2"), "{report}");
    let mut standalone = ready();
    for i in 0..256 {
        send(&mut standalone, &doc(&format!("untitled:{i}"), "x = 1\n"));
    }
    assert_eq!(standalone.feed(&frame(&doc("untitled:256", "x = 1\n"))).unwrap_err().code, -32803);
}

#[test]
fn finalized_imported_constant() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "load('./math.lyk', 'factor')\ny = factor\n"));
    let hover = send(&mut s, &query("hover", 2, 6));
    assert!(hover.contains("int = 2"), "{hover}");
}

#[test]
fn ungranted_documents_stay_local() {
    for uri in [
        "file:///ws2/main.lyk",
        "file://host/ws/main.lyk",
        "file:///ws/%2e%2e/main.lyk",
        "file:///ws/.git/main.lyk",
        "file:///ws/a%2fb.lyk",
    ] {
        let mut s = server();
        send(&mut s, &doc(uri, "load('lib one.lyk', f='scale')\ny = f(1)\n"));
        let hover = send(&mut s, &query("hover", 2, 4).replace(MAIN, uri));
        assert!(hover.contains("load alias"), "{hover}");
    }
    let mut s = ready();
    send(&mut s, &open(&format!("{MARKER}answer = 42\n")));
    let items = send(&mut s, &request("completion", 1, 0));
    assert!(items.contains("answer") && items.contains("fixed_num_str"));
}
