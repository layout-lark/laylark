//! Spec 5.6, 10.2.4, 19.2 and 19.6.
use laylark_compare::RecordScope;
use laylark_conformance::{Json, Role, RunError, Verdict, gds, generate, run_suite};
use laylark_diag::VPath;
use laylark_eval::Config;
use laylark_host::{MemHost, RootKind};

const SRC: &str = r#"from __future__ import laylark_0_2
class Tech(BaseTech):
    dbu = 0.001
    grid = 0.001
@cell(tech=BaseTech, name="top")
def TOP():
    place(box((0,0),(2,1)), layer=layer(1,0))
@entry(tech=Tech, dbu=0.001, grid=0.001)
def main():
    place(TOP())
"#;

fn fixture() -> (MemHost, VPath) {
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "fixture"));
    host.insert_file(&root.join("top.lyk").unwrap(), SRC).unwrap();
    (host, root)
}

#[test]
fn timestamp_values_are_ignored_but_the_wire_shape_is_checked() {
    let (host, root) = fixture();
    let cfg = Config::new(root.join("top.lyk").unwrap());
    let (obs, output) = generate(&host, &cfg, &Default::default()).unwrap();
    assert_eq!(obs.exit, 0);
    let bytes = output.unwrap();
    let mut other = bytes.clone();
    let mut at = 0;
    let mut changed = vec![];
    while at < other.len() {
        let size = usize::from(u16::from_be_bytes([other[at], other[at + 1]]));
        if matches!(other[at + 2], 1 | 5) {
            assert_eq!(size, 28);
            for (chunk, value) in other[at + 4..at + size]
                .chunks_exact_mut(2)
                .zip([124_i16, 6, 1, 9, 30, 0, 124, 6, 1, 9, 31, 0])
            {
                chunk.copy_from_slice(&value.to_be_bytes());
            }
            changed.push(at);
        }
        assert!(size >= 4);
        at += size;
    }
    assert_eq!(changed.len(), 2);
    assert_ne!(bytes, other);
    assert_eq!(
        gds(&bytes, &other, RecordScope::Library).unwrap(),
        Json::parse(r#"{"geometry":true,"record":true}"#).unwrap()
    );
    for start in changed {
        let mut bad = other.clone();
        bad[start + 3] = 3;
        assert!(gds(&bytes, &bad, RecordScope::Library).is_err());
    }
}

#[test]
fn full_only_cases_compare_independent_geometry() {
    let (mut host, root) = fixture();
    host.insert_file(&root.join("manifest.json").unwrap(),r#"{"cases":[
        {"id":"correct","role":"full","file":"top.lyk","expect":{"result":"success","gds":["structures top","top rect 1/0 0,0 2,1"]}},
        {"id":"wrong","role":"full","file":"top.lyk","expect":{"result":"success","gds":["structures top","top rect 1/0 0,0 3,1"]}}
    ]}"#).unwrap();
    for role in [Role::Interpreter, Role::Checker] {
        let summary = run_suite(&host, &root, role, &mut |case| {
            assert_eq!(case.verdict, Verdict::NotApplicable);
            Ok(())
        })
        .unwrap();
        assert_eq!(summary.not_applicable, 2);
    }
    let summary = run_suite(&host, &root, Role::Full, &mut |case| {
        assert_eq!(case.verdict, if case.id == "correct" { Verdict::Pass } else { Verdict::Fail });
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.passed, summary.failed), (1, 1));
}

#[test]
fn absent_and_present_versions_are_incompatible_in_either_order() {
    for versioned in ["a", "b"] {
        let (mut host, root) = fixture();
        for name in ["a", "b"] {
            let version = if name == versioned { r#""suite_version":"v1","# } else { "" };
            let json = format!(
                r#"{{{version}"cases":[{{"id":"{name}","role":"viewer","file":"x.lyk"}}]}}"#
            );
            host.insert_file(&root.join(&format!("{name}/manifest.json")).unwrap(), json).unwrap();
        }
        assert!(matches!(run_suite(&host,&root,Role::Full,&mut |_|Ok(())),
            Err(RunError::Manifest(message)) if message=="mixed suite versions"));
    }
}

#[test]
fn rejected_call_has_no_partial_layout() {
    let (mut host, root) = fixture();
    let path = root.join("error.lyk").unwrap();
    host.insert_file(
        &path,
        SRC.replace("    place(TOP())", "    place(TOP())\n    fail(\"stop\")"),
    )
    .unwrap();
    let (obs, bytes) = generate(&host, &Config::new(path), &Default::default()).unwrap();
    assert_eq!(obs.exit, 1);
    assert!(bytes.is_none());
}
