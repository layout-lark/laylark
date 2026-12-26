//! Change only the lower host between requests, without reopening the buffers.
use super::*;
use laylark_host::{Blob, Entry, Host, HostError, Root, RootId};
use std::sync::RwLock;

const ENTRY: &str = "file:///C:/ws/main.lyk";
const Q: &str = "file:///C:/ws/alias/ABSENT/q/q.lyk";
const R: &str = "file:///C:/ws/alias/ABSENT/r/r.lyk";
const FOO: &str = "file:///C:/ws/alias/SubDir/foo.lyk";

struct Disk(RwLock<MemHost>, Vec<Root>);
impl Host for Disk {
    fn roots(&self) -> &[Root] {
        &self.1
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        self.0.read().unwrap().stat(p)
    }
    fn list(&self, p: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        self.0.read().unwrap().list(p)
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        self.0.read().unwrap().read(p)
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        self.0.read().unwrap().canonical(p)
    }
}

fn path(name: &str) -> VPath {
    VPath::new(RootId(0), name).unwrap()
}

fn session(body: &str) -> (Server, Arc<Disk>) {
    let mut host = MemHost::new();
    host.add_root(RootKind::Workspace, "");
    host.insert_dir(&path("real")).unwrap();
    host.insert_link(&path("alias"), "real").unwrap();
    let roots = host.roots().to_vec();
    let disk = Arc::new(Disk(RwLock::new(host), roots));
    let ws = Workspace::new(disk.clone(), "file:///C:/ws").unwrap();
    let mut s = Server::with_workspace(ws);
    send(&mut s, INIT);
    send(&mut s, READY);
    send(&mut s, &doc(ENTRY, body));
    (s, disk)
}

fn check(s: &mut Server, column: u32, uri: &str, expected: &str) {
    let saved = send(s, &SAVE.replace(MAIN, ENTRY));
    assert!(saved.contains(r#""diagnostics":[]"#), "{saved}");
    let jump = send(s, &query("definition", 2, column).replace(MAIN, ENTRY));
    assert!(jump.contains(uri), "{jump}");
    let hover = send(s, &query("hover", 2, column).replace(MAIN, ENTRY));
    assert!(hover.contains(expected), "{hover}");
}

#[test]
fn saving_one_module_keeps_its_unsaved_sibling_visible() {
    let (mut s, disk) = session("load('./alias/ABSENT/r/r.lyk', 'other')\nx=other\n");
    let q = "value=1\n";
    send(&mut s, &doc(Q, q));
    send(&mut s, &doc(R, "other=2\n"));
    check(&mut s, 4, R, "int = 2");
    disk.0
        .write()
        .unwrap()
        .insert_file(&path("real/ABSENT/q/q.lyk"), format!("{MARKER}{q}"))
        .unwrap();
    send(&mut s, &SAVE.replace(MAIN, Q));
    check(&mut s, 4, R, "int = 2");
    send(&mut s, &CLOSE.replace(LIB, Q));
    check(&mut s, 4, R, "int = 2");
    let change = concat!(
        r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"#,
        r#""textDocument":{"uri":"MODULE","version":2},"contentChanges":["#,
        r#"{"text":"from __future__ import laylark_0_2\nother=3\n"}]}}"#
    );
    send(&mut s, &change.replace("MODULE", R));
    check(&mut s, 4, R, "int = 3");
    send(&mut s, &CLOSE.replace(LIB, R));
    assert!(send(&mut s, &SAVE.replace(MAIN, ENTRY)).contains("E4-1"));
}

#[test]
fn newly_created_file_remains_under_the_open_buffer() {
    let (mut s, disk) = session("load('alias/SubDir/foo.lyk',g='f')\ny=g()\n");
    send(&mut s, &doc(FOO, "def f():\n    'unsaved'\n    pass\n"));
    check(&mut s, 2, FOO, "unsaved");
    disk.0
        .write()
        .unwrap()
        .insert_file(&path("real/SubDir/foo.lyk"), format!("{MARKER}disk=1\n"))
        .unwrap();
    check(&mut s, 2, FOO, "unsaved");
    send(&mut s, &SAVE.replace(MAIN, FOO));
    check(&mut s, 2, FOO, "unsaved");
    send(&mut s, &CLOSE.replace(LIB, FOO));
    assert!(send(&mut s, &SAVE.replace(MAIN, ENTRY)).contains("E4-2"));
}

#[test]
fn mixed_case_collision_keeps_uri_range_and_text_together() {
    for (a, b) in [("f", "F"), ("F", "f")] {
        let (mut s, disk) = session(&format!("load('new/{b}.lyk',g='f')\ny=g()\n"));
        let first = format!("file:///C:/ws/real/{a}.lyk");
        let second = format!("file:///C:/ws/new/{b}.lyk");
        send(&mut s, &doc(&first, "def f(): 'one'\n"));
        send(&mut s, &doc(&second, "# next\ndef f(): 'two'\n"));
        let verify = |s: &mut Server, uri: &str, line: u32, text: &str| {
            let jump = send(s, &query("definition", 2, 2).replace(MAIN, ENTRY));
            let hover = send(s, &query("hover", 2, 2).replace(MAIN, ENTRY));
            assert!(
                jump.contains(uri)
                    && jump.contains(&format!(r#""start":{{"line":{line},"character":4}}"#)),
                "{jump}"
            );
            assert!(hover.contains(text), "{hover}");
        };
        verify(&mut s, &second, 2, "two");
        disk.0.write().unwrap().insert_link(&path("new"), "real").unwrap();
        send(&mut s, &SAVE.replace(MAIN, ENTRY));
        verify(&mut s, &first, 1, "one");
        let change = concat!(
            r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"#,
            r#""textDocument":{"uri":"FIRST","version":2},"contentChanges":["#,
            r#"{"text":"from __future__ import laylark_0_2\n# edit\n# v2\ndef f(): 'edited'\n"}]}}"#
        );
        send(&mut s, &change.replace("FIRST", &first));
        verify(&mut s, &first, 3, "edited");
        send(&mut s, &CLOSE.replace(LIB, &first));
        verify(&mut s, &second, 2, "two");
    }
}

#[test]
fn changed_link_does_not_retain_shadowed_or_escaping_keys() {
    let (mut s, disk) = session("load('new/f.lyk',g='f')\ny=g()\n");
    let first = "file:///C:/ws/real/f.lyk";
    let second = "file:///C:/ws/new/f.lyk";
    send(&mut s, &doc(first, "def f():\n    'first'\n    pass\n"));
    send(&mut s, &doc(second, "def f():\n    'second'\n    pass\n"));
    check(&mut s, 2, second, "second");
    disk.0.write().unwrap().insert_link(&path("new"), "real").unwrap();
    check(&mut s, 2, first, "first");
    send(&mut s, &CLOSE.replace(LIB, first));
    check(&mut s, 2, second, "second");
    disk.0.write().unwrap().insert_link(&path("new"), "../outside").unwrap();
    assert!(send(&mut s, &SAVE.replace(MAIN, ENTRY)).contains("E4-1"));
}
