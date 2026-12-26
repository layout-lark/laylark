use super::*;
use std::cell::Cell;
const CFG: &str = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"r":{"path":"d"}},"entry_root":"r","entry_file":"m.lyk"}"#;
fn wrap(cfg: &str, dirs: &str) -> String {
    let text = Json::String(cfg.into()).encode().unwrap();
    format!(
        r#"{{"schema":"laylark.workspace_envelope","schema_version":"0.1","eval_config":{text},"directories":{{{dirs}}}}}"#
    )
}
fn item_text() -> String {
    format!(r#"{{"sha256":"{}","size":3,"text":"abc"}}"#, sha256::digest(b"abc"))
}
fn files(name: &str) -> String {
    format!(r#""d":{{"files":{{"{name}":{}}}}}"#, item_text())
}
fn parse(s: &str) -> io::Result<WorkspaceEnvelope> {
    WorkspaceEnvelope::parse(s.as_bytes())
}
#[test]
fn strict_json_and_exact_inner_document() {
    let doc = wrap(CFG, &files("m.lyk"));
    assert!(is_envelope_json(doc.as_bytes()));
    assert!(!is_envelope_json(CFG.as_bytes()));
    assert!(!is_envelope_json(br#"{"other":{"schema":"laylark.workspace_envelope"}}"#));
    for (a, b) in [
        (r#""schema":"#, r#""schema":0,"\u0073chema":"#),
        (r#""d":"#, r#""d":0,"d":"#),
        (r#""files":"#, r#""files":0,"files":"#),
        (r#""m.lyk":"#, r#""m.lyk":0,"m.lyk":"#),
        (r#""size":3"#, r#""size":3,"size":3"#),
        (r#""size":3"#, r#""size":3,"extra":0"#),
        (r#""text":"abc""#, r#""blob":"id""#),
        (r#""text":"abc""#, r#""text":"\ud800""#),
        ("0.1", "0.2"),
        ("directories", "other"),
    ] {
        assert!(parse(&doc.replacen(a, b, 1)).is_err(), "{a}")
    }
    assert!(WorkspaceEnvelope::parse(&[0xff]).is_err());
    for n in ["-0", "-1", "1e0", "1.0", "9007199254740992", "null", r#""1""#] {
        assert!(
            parse(&doc.replace(":3}", &format!(":{n}}}")).replace(":3,", &format!(":{n},")))
                .is_err(),
            "{n}"
        )
    }
    let inner =
        CFG.replace(r#""roots":"#, r#""resource_limits":{"steps":9007199254740993},"roots":"#);
    let env = parse(&wrap(&inner, &files("m.lyk"))).unwrap();
    assert_eq!(env.eval_config().as_bytes(), inner.as_bytes());
    let dup = CFG.replace(r#""roots":"#, r#""roots":{},"roots":"#);
    let err = parse(&wrap(&dup, &files("m.lyk"))).err().unwrap();
    assert!(err.to_string().contains("E4-10"), "{err}");
}
#[test]
fn closed_directories_and_paths() {
    for path in [
        "",
        "/a",
        "a/",
        "a//b",
        "a/.",
        "./b",
        "../x",
        "a/../b",
        "a\\\\b",
        "c:/a",
        "a/.Git/b",
        "a\\u007f",
        "a\\t",
        &"x".repeat(1023),
        &format!("{}b", "a/".repeat(63)),
    ] {
        assert!(parse(&wrap(CFG, &files(path))).is_err(), "{path}")
    }
    for p in ["a", "A/b", "a/b"] {
        let extra = format!(r#""d":{{"files":{{"A":{},"{p}":{}}}}}"#, item_text(), item_text());
        assert!(parse(&wrap(CFG, &extra)).is_err())
    }
    let base = files("m");
    for dir in [
        r#""d":{"files":{}}"#,
        r#""d":{"path":"x"}"#,
        r#""d":{"path":"x","allow":{}}"#,
        r#""d":{"path":"x","allow":{"m":0,"m":0}}"#,
        &base.replace("\"d\"", "\"D\""),
        &format!("{base},{}", base.replace("\"d\"", "\"x\"")),
    ] {
        assert!(parse(&wrap(CFG, dir)).is_err())
    }
    for (extra, ok) in [
        (r#""netlist_map":{"n":{"roots":[]}}"#, false),
        (r#""netlist_map":{"n":{"roots":null}}"#, true),
        (r#""netlist_map":{"n":{}}"#, true),
        (r#""gds_search_paths":["d","x"]"#, false),
        (r#""gds_search_paths":["d","d"]"#, true),
        (&format!(r#""gds_search_paths":[{}]"#, vec!["\"d\""; 65].join(",")), false),
    ] {
        let cfg = CFG.replacen('{', &format!("{{{extra},"), 1);
        assert_eq!(parse(&wrap(&cfg, &base)).is_ok(), ok)
    }
}
struct Mock(Cell<usize>);
impl RemoteFetcher for Mock {
    fn fetch(&self, url: &str, limit: u64) -> io::Result<Vec<u8>> {
        assert_eq!((url, limit), ("https://example.org/m", 3));
        self.0.set(self.0.get() + 1);
        Ok(b"abc".to_vec())
    }
}
#[test]
fn inspect_approve_then_verify() {
    let url = "https://example.org/m";
    let remote = files("m").replace(r#""text":"abc""#, r#""src":"https://example.org/m""#);
    let doc = wrap(CFG, &remote);
    for s in [
        "http://example.org",
        "https://user:pass@example.org/",
        "https://example.org/?a",
        "https://example.org/#x",
        "https://localhost/x",
        "https://example.internal",
        "https://127.0.0.1",
        "https://[::1]",
        "https://example.local",
        "https://EXAMPLE.org",
    ] {
        assert!(parse(&doc.replace(url, s)).is_err(), "{s}")
    }
    let opts = EnvelopeOptions {
        allow_remote: true,
        allowed_origins: vec!["https://example.org".into()],
        ..Default::default()
    };
    let mock = Mock(Cell::new(0));
    let cfg = CFG.replacen('{', r#"{"gds_search_paths":["a"],"#, 1);
    let local = format!(
        r#""a":{{"path":"absent-directory","allow":{{"x":{{"size":3,"sha256":"{}"}}}}}}"#,
        sha256::digest(b"abc")
    );
    let mixed = parse(&wrap(&cfg, &format!("{local},{remote}"))).unwrap();
    let i = mixed.inspect();
    assert!(i.has_local && i.has_remote);
    assert_eq!((i.total_files, i.total_bytes), (2, 6));
    assert_eq!(i.remote_origins, ["https://example.org"]);
    Json::parse(&i.to_json()).unwrap();
    for denied in [
        EnvelopeOptions::default(),
        EnvelopeOptions { allowed_origins: vec!["https://other.org".into()], ..opts.clone() },
    ] {
        assert_eq!(
            materialize(&mixed, &denied, &mock).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        )
    }
    assert!(
        materialize(&mixed, &EnvelopeOptions { max_remote_bytes: 2, ..opts.clone() }, &mock)
            .err()
            .unwrap()
            .to_string()
            .contains("limit")
    );
    assert_eq!(mock.0.get(), 0);
    let w = materialize(&parse(&doc).unwrap(), &opts, &mock).unwrap();
    assert_eq!(mock.0.get(), 1);
    let root = w.resolve("d").unwrap();
    assert_eq!(&*w.host.read(&root.join("m").unwrap()).unwrap().unwrap(), b"abc");
    assert!(OfflineFetcher.fetch(url, 3).is_err());
    for bad in [
        files("m").replace("abc\"", "bac\""),
        files("m").replace(":3,", ":2,"),
        remote.replace(&sha256::digest(b"abc"), &"0".repeat(64)),
    ] {
        assert!(materialize(&parse(&wrap(CFG, &bad)).unwrap(), &opts, &mock).is_err())
    }
}

#[test]
fn limits_aliases_and_declared_sizes() {
    let too_long = format!("{CFG}{}", " ".repeat(65537 - CFG.len()));
    assert!(parse(&wrap(&too_long, &files("x"))).is_err());
    let cfg = CFG.replacen('{', r#"{"gds_search_paths":["D"],"#, 1);
    assert!(
        parse(&wrap(&cfg, &format!("{},{}", files("x"), files("x").replace("\"d\"", "\"D\""))))
            .is_err()
    );
    for key in ["d.e", "d/e", "d+", ""] {
        let rename = |s: &str| s.replace("\"d\"", &format!("\"{key}\""));
        assert!(parse(&wrap(&rename(CFG), &rename(&files("x")))).is_err());
    }
    let hash = sha256::digest(b"abc");
    for wrong in [hash.to_uppercase(), "0".repeat(63), "x".repeat(64)] {
        assert!(parse(&wrap(CFG, &files("x").replace(&hash, &wrong))).is_err());
    }
    let names = format!(r#""d":{{"files":{{"a/b":{},"A/c":{}}}}}"#, item_text(), item_text());
    assert!(parse(&wrap(CFG, &names)).is_err());
    let good = format!(r#""d":{{"path":"x","allow":{{"a":{{"size":3,"sha256":"{hash}"}}}}}}"#);
    assert!(parse(&wrap(CFG, &good)).is_ok());
    for wrong in [
        good.replace("\"allow\":", "\"allow\":{},\"allow\":"),
        good.replace("\"a\":", "\"a\":{},\"a\":"),
        good.replace("\"size\":", "\"unknown\":0,\"size\":"),
    ] {
        assert!(parse(&wrap(CFG, &wrong)).is_err());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn local_allow_rejects_directory_links() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("laylark-allow-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("app")).unwrap();
    fs::create_dir(root.join("outside")).unwrap();
    fs::write(root.join("outside/x"), b"abc").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("outside"), root.join("app/link")).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd.exe")
            .current_dir(&root)
            .args(["/d", "/c", "mklink", "/J", r"app\link", "outside"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let dir = Json::String(root.join("app").to_str().unwrap().into()).encode().unwrap();
    let hash = sha256::digest(b"abc");
    let local =
        format!(r#""d":{{"path":{dir},"allow":{{"link/x":{{"size":3,"sha256":"{hash}"}}}}}}"#);
    let env = parse(&wrap(CFG, &local)).unwrap();
    let failed = env.materialize(&Default::default()).is_err();
    fs::remove_dir_all(root).unwrap();
    assert!(failed);
}

#[test]
fn review_r1_cancellable_materialization_and_inspection_details() {
    let hash = sha256::digest(b"abc");
    let cfg_entry = r#"{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"top","entry_file":"main.lyk","entry_name":"chip","roots":{"top":{"path":"d"}}}"#;
    let dirs = format!(
        r#""d":{{"files":{{"a.lyk":{{"size":3,"sha256":"{hash}","src":"https://example.org/a.lyk"}},"b.lyk":{{"size":3,"sha256":"{hash}","src":"https://example.org/b.lyk"}},"note.lyk":{{"size":3,"sha256":"{hash}","text":"abc"}}}}}}"#
    );
    let env = parse(&wrap(cfg_entry, &dirs)).unwrap();
    let insp = env.inspect();
    assert_eq!(
        insp.entry_summary,
        Some(EntrySummary {
            mode: "entry".into(),
            root: Some("top".into()),
            file: Some("main.lyk".into()),
            entry_name: Some("chip".into()),
            cell: None,
        })
    );
    assert_eq!(insp.inline_files.len(), 1);
    assert_eq!(insp.inline_files[0].virtual_path, "d/note.lyk");
    assert_eq!(insp.inline_files[0].size, 3);
    assert_eq!(insp.inline_files[0].sha256, hash);
    let json = insp.to_json();
    assert!(json.contains("\"entry_summary\""));
    assert!(json.contains("\"inline_files\""));
    assert!(json.contains("\"d/note.lyk\""));

    let cfg_sc = r#"{"schema":"laylark.eval_config","schema_version":"0.2","single_cell":{"root":"top","file":"cell.lyk","cell":"INV"},"roots":{"top":{"path":"d"}}}"#;
    let sc_insp = parse(&wrap(cfg_sc, &files("cell.lyk"))).unwrap().inspect();
    assert_eq!(
        sc_insp.entry_summary,
        Some(EntrySummary {
            mode: "single_cell".into(),
            root: Some("top".into()),
            file: Some("cell.lyk".into()),
            entry_name: None,
            cell: Some("INV".into()),
        })
    );

    // P1 #4: Cancel during first remote fetch aborts before second fetch and returns Interrupted.
    struct CancellingFetcher<'a> {
        cancel: &'a AtomicBool,
        calls: std::cell::Cell<u32>,
    }
    impl RemoteFetcher for CancellingFetcher<'_> {
        fn fetch(&self, _: &str, _: u64) -> io::Result<Vec<u8>> {
            self.calls.set(self.calls.get() + 1);
            self.cancel.store(true, Ordering::SeqCst);
            Ok(b"abc".to_vec())
        }
    }
    let cancel = AtomicBool::new(false);
    let fetcher = CancellingFetcher { cancel: &cancel, calls: std::cell::Cell::new(0) };
    let opts = EnvelopeOptions {
        allow_remote: true,
        allowed_origins: vec!["https://example.org".into()],
        max_remote_bytes: 1024,
    };
    let err = materialize_cancellable(&env, &opts, &fetcher, Some(&cancel)).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert_eq!(fetcher.calls.get(), 1, "second remote file must not be fetched after cancel");
}
