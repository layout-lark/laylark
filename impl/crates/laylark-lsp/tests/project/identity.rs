use super::*;

const ROOT: &str = "file:///C:/ws";
const ENTRY: &str = "file:///C:/ws/main.lyk";
const ORIGINAL: &str = "file:///c%3A/WS/LIB.lyk";
const ALIAS: &str = "file:///C:/ws/lib.lyk";

fn windows(path: &str) -> Server {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let at = |name| VPath::new(root, name).unwrap();
    host.insert_file(&at("lib.lyk"), format!("{MARKER}def f():\n    'disk'\n    pass\n")).unwrap();
    // Model the canonical identities returned by the Windows host on both targets.
    host.insert_link(&at("LIB.lyk"), "lib.lyk").unwrap();
    host.insert_link(&at("alias"), ".").unwrap();
    host.insert_dir(&at("real")).unwrap();
    host.insert_link(&at("junction"), "real").unwrap();
    host.insert_link(&at("outside"), "../other").unwrap();
    let mut s = Server::with_workspace(Workspace::new(Arc::new(host), ROOT).unwrap());
    send(&mut s, INIT);
    send(&mut s, READY);
    send(&mut s, &doc(ENTRY, &format!("load('{path}', f='f')\ny=f()\n")));
    s
}

fn change(uri: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":2}},"contentChanges":[{{"text":"from __future__ import laylark_0_2\ndef f():\n    'changed'\n    pass\n"}}]}}}}"#
    )
}

#[test]
fn standalone_equivalent_drive_uri_needs_no_disk_grant() {
    let mut s = ready();
    send(&mut s, &doc(ORIGINAL, "a=1\n"));
    let save = SAVE.replace(MAIN, r"file:///C:\\ws\\lib.lyk");
    assert!(send(&mut s, &save).contains(ORIGINAL));
    assert!(send(&mut s, &CLOSE.replace(LIB, ALIAS)).contains(ORIGINAL));
    assert!(send(&mut s, &save).is_empty());
}

#[test]
fn aliases_share_versions_overlay_and_close() {
    let mut s = windows("lib.lyk");
    let hover = query("hover", 2, 2).replace(MAIN, ENTRY);
    send(&mut s, &doc(ORIGINAL, "def f():\n    'upper'\n    pass\n"));
    assert!(send(&mut s, &hover).contains("upper"));
    send(&mut s, &doc(ALIAS, "def f():\n    'reopened'\n    pass\n"));
    assert!(send(&mut s, &hover).contains("reopened"));
    assert!(send(&mut s, &change(ALIAS)).contains(ORIGINAL));
    assert!(send(&mut s, &change(ORIGINAL)).is_empty());
    assert!(send(&mut s, &SAVE.replace(MAIN, ALIAS)).contains(ORIGINAL));
    assert!(send(&mut s, &hover).contains("changed"));
    let jump = send(&mut s, &query("definition", 2, 2).replace(MAIN, ENTRY));
    assert!(jump.contains(ORIGINAL), "{jump}");
    assert!(send(&mut s, &CLOSE.replace(LIB, ALIAS)).contains(ORIGINAL));
    assert!(send(&mut s, &hover).contains("disk"));
}

#[test]
fn imports_use_host_identity_on_both_sides() {
    for path in ["LIB.lyk", "alias/lib.lyk"] {
        let mut s = windows(path);
        let hover = query("hover", 2, 2).replace(MAIN, ENTRY);
        let jump = query("definition", 2, 2).replace(MAIN, ENTRY);
        assert!(send(&mut s, &hover).contains("disk"), "{path}");
        assert!(send(&mut s, &jump).contains("file:///c:/ws/lib.lyk"));
        send(&mut s, &doc(ORIGINAL, "def f():\n    'overlay'\n    pass\n"));
        assert!(send(&mut s, &hover).contains("overlay"));
        assert!(send(&mut s, &jump).contains(ORIGINAL));
    }
    let mut s = windows("outside/lib.lyk");
    send(&mut s, &doc("file:///C:/ws/outside/lib.lyk", "def f(): pass\n"));
    assert!(send(&mut s, &SAVE.replace(MAIN, ENTRY)).contains("E4-1"));
}

#[test]
fn unsaved_junction_targets_share_a_physical_identity() {
    for (written, open) in [
        ("junction/new.lyk", "junction/new.lyk"),
        ("junction/sub/new.lyk", "real/sub/new.lyk"),
        ("real/sub/new.lyk", "junction/sub/new.lyk"),
    ] {
        let mut s = windows(written);
        let uri = format!("{ROOT}/{open}");
        let save = SAVE.replace(MAIN, ENTRY);
        assert!(send(&mut s, &save).contains("E4-1"));
        let opened = send(&mut s, &doc(&uri, "def f():\n    'unsaved'\n    pass\n"));
        assert!(opened.contains(ENTRY), "{opened}");
        let saved = send(&mut s, &save);
        assert!(saved.contains(r#""diagnostics":[]"#), "{saved}");
        let hover = send(&mut s, &query("hover", 2, 2).replace(MAIN, ENTRY));
        assert!(hover.contains("unsaved"), "{hover}");
        let jump = send(&mut s, &query("definition", 2, 2).replace(MAIN, ENTRY));
        assert!(jump.contains(&uri), "{jump}");
    }
}

#[test]
fn dependency_edit_invalidates_the_importers_diagnostic() {
    for close in [true, false] {
        let mut s = server();
        send(&mut s, &doc(MAIN, "load('./lib one.lyk','scale')\n"));
        send(&mut s, &doc(LIB, "value=2\n"));
        assert!(send(&mut s, SAVE).contains("E4-2"));
        let update =
            if close { CLOSE.into() } else { change(LIB).replace("def f()", "def scale()") };
        let result = send(&mut s, &update);
        assert!(
            result.lines().any(|l| l.contains(MAIN) && l.contains(r#""diagnostics":[]"#)),
            "{result}"
        );
        assert!(!send(&mut s, SAVE).contains("E4-2"));
    }
}

#[test]
fn junction_directory_exists_only_in_the_overlay() {
    for (load, open) in [
        ("junction/absent", "junction/absent"),
        ("junction/absent", "junction/ABSENT"),
        ("junction/ABSENT", "junction/absent"),
        ("junction/absent/sub", "junction/ABSENT/SUB"),
        ("junction/ABSENT/SUB", "real/absent/sub"),
        ("junction/absent.lyk", "junction/ABSENT.lyk"),
    ] {
        let mut s = windows(&format!("{load}/q.lyk"));
        let save = SAVE.replace(MAIN, ENTRY);
        assert!(send(&mut s, &save).contains("E4-1"));
        let uri = format!("{ROOT}/{open}/q.lyk");
        assert!(send(&mut s, &doc(&uri, "def f(): return 1\n")).contains(ENTRY));
        let saved = send(&mut s, &save);
        assert!(saved.contains(r#""diagnostics":[]"#), "{load} {open} {saved}");
        let jump = query("definition", 2, 2).replace(MAIN, ENTRY);
        assert!(send(&mut s, &jump).contains(&uri));
        let sibling = format!("{ROOT}/{load}/r.lyk");
        send(&mut s, &doc(&sibling, "other=2\n"));
        assert!(send(&mut s, &jump).contains(&uri));
        send(&mut s, &CLOSE.replace(LIB, &uri));
        assert!(send(&mut s, &save).contains("E4-1"));
    }
}

#[test]
fn missing_directory_watches_only_descendants() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "load('./modules/q.lyk','q')\n"));
    assert!(send(&mut s, SAVE).contains("E4-1"));
    let body = "q=1\n";
    assert!(!send(&mut s, &doc("file:///ws/modules2/q.lyk", body)).contains(MAIN));
    let result = send(&mut s, &doc("file:///ws/modules/q.lyk", body));
    assert!(result.contains(MAIN), "{result}");
    assert!(!send(&mut s, SAVE).contains("E4-1"));
}

#[test]
fn unrelated_edits_keep_both_saved_projects() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "load('lib one.lyk','f')\n"));
    send(&mut s, &doc(LIB, "fail('broken')\n"));
    assert!(send(&mut s, SAVE).contains("E2-9"));
    let second = "file:///ws/second.lyk";
    let dependency = "file:///ws/dep.lyk";
    send(&mut s, &doc(second, "load('dep.lyk','f')\n"));
    send(&mut s, &doc(dependency, "fail('another')\n"));
    assert!(send(&mut s, &SAVE.replace(MAIN, second)).contains("E2-9"));
    for uri in ["untitled:unrelated", "file:///ws/other.lyk"] {
        for event in
            [doc(uri, "x=1\n"), change(uri), SAVE.replace(MAIN, uri), CLOSE.replace(LIB, uri)]
        {
            let response = send(&mut s, &event);
            assert!(!response.contains(LIB) && !response.contains(dependency), "{response}");
        }
    }
    let response = send(&mut s, &CLOSE.replace(LIB, MAIN));
    assert!(response.contains(LIB) && !response.contains(dependency), "{response}");
    assert!(send(&mut s, &CLOSE.replace(LIB, second)).contains(dependency));
}

#[test]
fn bounded_warning_stream() {
    let mut s = server();
    send(&mut s, &doc(MAIN, "xs = [int(1.0) for i in range(2048)]\n"));
    let first = send(&mut s, SAVE);
    assert_eq!(first.matches(r#""severity":2"#).count(), 100);
    assert_eq!(first, send(&mut s, SAVE));
}

// Spec 4.1.2 and 4.3.2. Resolving a link checks containment and shares
// bytes, while the directory of the logical caller controls relative loads.
#[test]
fn symlinked_entry_and_import_keep_the_same_logical_caller() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "/ws");
    let module = "load('./dep.lyk', 'X')\nY = X\n";
    for (file, body) in
        [("real/module.lyk", module), ("dep.lyk", "X=11\n"), ("real/dep.lyk", "X=22\n")]
    {
        host.insert_file(&VPath::new(root, file).unwrap(), format!("{MARKER}{body}")).unwrap();
    }
    host.insert_link(&VPath::new(root, "alias.lyk").unwrap(), "real/module.lyk").unwrap();
    let mut s = Server::with_workspace(Workspace::new(Arc::new(host), "file:///ws").unwrap());
    send(&mut s, INIT);
    send(&mut s, READY);
    let alias = "file:///ws/alias.lyk";
    send(&mut s, &doc(alias, module));
    send(&mut s, &doc(MAIN, "load('./alias.lyk', 'Y')\nz = Y\n"));
    for uri in [alias, MAIN] {
        let hover = send(&mut s, &query("hover", 2, 4).replace(MAIN, uri));
        assert!(hover.contains("int = 11"), "{hover}");
    }
    let jump = send(&mut s, &query("definition", 2, 4).replace(MAIN, alias));
    assert!(jump.contains("file:///ws/dep.lyk"), "{jump}");
    let outline = send(&mut s, &query("documentSymbol", 0, 0).replace(MAIN, alias));
    assert!(outline.contains("workspace/dep.lyk:X"), "{outline}");
    let refs = send(&mut s, &query("references", 2, 4).replace(MAIN, alias));
    assert!(refs.contains(alias), "{refs}");
}
