//! I-01 overlays and I-10 §2. One editor buffer may be reachable through
//! both the workspace grant and an explicitly granted subdirectory.
use super::*;

const CONFIG: &str = include_str!("grants/eval-config.json");
const DISK: &str = include_str!("grants/lib/m.lyk");

fn session(root: &str, lib: &str, import: &str) -> Vec<u8> {
    let main = format!("{root}/main.lyk");
    let module = format!("{root}/{lib}/m.lyk");
    let mut change_text = String::new();
    laylark_diag::render::string(&mut change_text, &format!("{MARKER}fail('unsaved')\nX=3\n"));
    let change = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{module}","version":2}},"contentChanges":[{{"text":{change_text}}}]}}}}"#,
    );
    [
        INIT.into(),
        READY.into(),
        doc(&main, &format!("load('{import}', 'X')\nY = X\n")),
        doc(&module, "# edited\nX = 9\n"),
        query("hover", 2, 4).replace(MAIN, &main),
        query("definition", 2, 4).replace(MAIN, &main),
        change,
        SAVE.replace(MAIN, &main),
        CLOSE.replace(LIB, &module),
        query("hover", 2, 4).replace(MAIN, &main),
        STOP.into(),
        EXIT.into(),
    ]
    .iter()
    .flat_map(|m| frame(m))
    .collect()
}

fn verify(output: &[u8], uri: &str) {
    let rows = bodies(output);
    let replies = rows.iter().filter(|r| r.contains(r#""id":7"#)).collect::<Vec<_>>();
    assert_eq!(replies.len(), 3, "{rows:?}");
    assert!(replies[0].contains("int = 9"), "{rows:?}");
    assert!(
        replies[1].contains(uri) && replies[1].contains(r#""line":2,"character":0"#),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.contains(uri)
            && r.contains("E2-9")
            && r.contains("unsaved")
            && r.contains(r#""version":2"#)),
        "{rows:?}"
    );
    assert!(replies[2].contains("int = 1"), "{rows:?}");
}

fn overlapping(explicit: bool) -> Server {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "/ws");
    let nested = host.add_root(RootKind::Mounted, "/ws/lib");
    host.insert_file(&VPath::new(root, "lib/m.lyk").unwrap(), DISK).unwrap();
    host.insert_file(&VPath::new(nested, "m.lyk").unwrap(), DISK).unwrap();
    if explicit {
        host.insert_file(&VPath::new(root, "eval-config.json").unwrap(), CONFIG).unwrap();
    }
    Server::with_workspace(Workspace::new(Arc::new(host), "file:///ws").unwrap())
}

#[test]
fn overlapping_grants_share_the_editor_snapshot() {
    for (explicit, path) in [(false, "./lib/m.lyk"), (true, "./lib/m.lyk"), (true, "@lib/m.lyk")] {
        let mut s = overlapping(explicit);
        verify(&s.feed(&session("file:///ws", "lib", path)).unwrap(), "file:///ws/lib/m.lyk");
    }
}

#[test]
fn missing_overlay_and_dependency_invalidation_cross_grants() {
    let mut s = overlapping(true);
    send(&mut s, INIT);
    send(&mut s, READY);
    send(
        &mut s,
        &doc(MAIN, "load('./lib/new.lyk', 'X')\nload('@lib/new.lyk', Y='X')\nz = X + Y\n"),
    );
    assert!(send(&mut s, SAVE).contains("E4-1"));
    let uri = "file:///ws/lib/new.lyk";
    let opened = send(&mut s, &doc(uri, "X = 7\n"));
    assert!(opened.contains(MAIN) && opened.contains(r#""diagnostics":[]"#), "{opened}");
    assert!(send(&mut s, &query("hover", 3, 0)).contains("int = 14"));
    assert!(send(&mut s, SAVE).contains(r#""diagnostics":[]"#));
    send(&mut s, &CLOSE.replace(LIB, uri));
    assert!(send(&mut s, SAVE).contains("E4-1"));
}

#[test]
fn linked_buffer_is_shared_only_by_overlapping_grants() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "/ws");
    let nested = host.add_root(RootKind::Mounted, "/ws/lib");
    let vendor = host.add_root(RootKind::Mounted, "/vendor");
    let config = r#"{"roots":{
        "app":{"path":".","mounts":{"lib":"nested","other":"separate"}},
        "nested":{"path":"lib"},"separate":{"path":"/vendor"}
    }}"#;
    host.insert_file(&VPath::new(root, "eval-config.json").unwrap(), config).unwrap();
    host.insert_link(&VPath::new(root, "alias.lyk").unwrap(), "lib/m.lyk").unwrap();
    for (id, file) in [(root, "lib/m.lyk"), (nested, "m.lyk"), (vendor, "m.lyk")] {
        host.insert_file(&VPath::new(id, file).unwrap(), DISK).unwrap();
    }
    let mut s = Server::with_workspace(Workspace::new(Arc::new(host), "file:///ws").unwrap());
    send(&mut s, INIT);
    send(&mut s, READY);
    send(&mut s, &doc(MAIN, "load('@lib/m.lyk', 'X')\nload('@other/m.lyk', Y='X')\nz=X+Y\n"));
    let alias = "file:///ws/alias.lyk";
    send(&mut s, &doc(alias, "X = 9\n"));
    assert!(send(&mut s, &query("hover", 3, 2)).contains("int = 9"));
    assert!(send(&mut s, &query("definition", 3, 2)).contains(alias));
    assert!(send(&mut s, &query("hover", 3, 4)).contains("int = 1"));
    assert!(send(&mut s, &query("definition", 3, 4)).contains("file:///vendor/m.lyk"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_run_stdio_with_nested_grant() {
    use std::{
        io::Write,
        path::Path,
        process::{Command, Stdio},
    };

    // Re-enter this test with piped streams so the public stdio adapter
    // acquires real stdin/stdout without replacing the parent test's handles.
    const CHILD: &str = "LAYLARK_TEST_NESTED_STDIO";
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/project");
    let nested = project.join("grants/lib");
    if let Some(mode) = std::env::var_os(CHILD) {
        let root = if mode == "explicit" { project.join("grants") } else { project };
        let args = [
            "--workspace".into(),
            root.to_str().unwrap().into(),
            "--allow-root".into(),
            nested.to_str().unwrap().into(),
        ];
        std::process::exit(i32::from(laylark_lsp::run_stdio(&args)));
    }
    for (mode, dir, lib) in
        [("implicit", project.clone(), "grants/lib"), ("explicit", project.join("grants"), "lib")]
    {
        let path = dir.to_str().unwrap().replace('\\', "/");
        let root = format!("file:///{}", path.trim_start_matches('/'));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "overlap::native_run_stdio_with_nested_grant", "--nocapture"])
            .env(CHILD, mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&session(&root, lib, &format!("./{lib}/m.lyk")))
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{:?}", output.status);
        // The harness emits its banner before entering the adapter.
        let start = output
            .stdout
            .windows(b"Content-Length:".len())
            .position(|w| w == b"Content-Length:")
            .unwrap();
        verify(&output.stdout[start..], &format!("{root}/{lib}/m.lyk"));
    }
}
