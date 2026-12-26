#![forbid(unsafe_code)]
use laylark_diag::{render::*, *};
#[test]
fn staged_preflight_never_copies_submitted_values() {
    for (stage, step) in [(PreflightStage::Assembly, 1), (PreflightStage::NetlistMap, 6)] {
        let d = Diagnostic::error(codes::E4_10, "C:/secret")
            .at(Loc::config("/secret"))
            .with_related(Loc::config("root"), "/secret")
            .with_context(Context::ConfigPreflight {
                stage,
                json_pointer: "/roots/a~1b/path".into(),
            });
        let clean = redacted(&d);
        let json = to_json(&clean, &PlainSources);
        assert!(json.contains(&format!(r#""step":{step}"#)));
        assert!(json.contains("config_precheck") && json.contains("not_applicable"));
        for s in [json, to_text(&clean, &PlainSources)] {
            assert!(s.contains("/roots/a~1b/path") && !s.contains("secret"));
        }
    }
}

#[test]
fn logical_root_is_separate_from_file() {
    struct Mounted;
    impl Sources for Mounted {
        fn display(&self, _: &VPath) -> String {
            panic!("must not use host display")
        }
        fn root_id(&self, _: RootId) -> Option<&str> {
            Some("pdk")
        }
    }
    let loc = TextLoc::of(
        VPath::new(RootId(2), "tech.lyk").unwrap(),
        "x",
        &LineIndex::new("x"),
        Span { start: 0, end: 1 },
    );
    assert_eq!(loc.root(), RootId(2));
    let d = Diagnostic::error(codes::E4_9, "unmounted").at(loc);
    assert_eq!(d.loc.as_ref().unwrap().root(), Some(RootId(2)));
    assert!(to_json(&d, &Mounted).contains(r#""root":"pdk","file":"tech.lyk","line":1,"col":1"#));
}
