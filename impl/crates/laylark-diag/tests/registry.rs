//! The registry `codes.tsv` against the spec, the prototype and the sources (W01 acceptance;
//! toolchain.md 4: "the table is copied from the spec's 20.3 and tests point out what was
//! missed when the spec changes").

use std::collections::BTreeSet;

use laylark_diag::ErrorCode;
use laylark_testkit::{files_under, read_bytes, read_text, try_read_text};

type Codes = BTreeSet<String>;

fn registry() -> (Codes, Codes) {
    let (mut active, mut retired) = (Codes::new(), Codes::new());
    for c in ErrorCode::all() {
        if c.is_retired() { &mut retired } else { &mut active }.insert(c.id().to_string());
    }
    (active, retired)
}

/// Every `E<n>-<n>` in `text`.
fn code_ids(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'E' && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
            let ch = digits(i + 1);
            if ch > 0 && b.get(i + 1 + ch) == Some(&b'-') {
                let seq = digits(i + 2 + ch);
                let end = i + 2 + ch + seq;
                if seq > 0 && !b.get(end).is_some_and(u8::is_ascii_alphanumeric) {
                    out.push(text[i..end].to_string());
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// spec 20.3.2: the registry holds exactly the codes of the summary table, with the same
/// retired ones.
#[test]
fn the_registry_is_the_spec_table() {
    let spec = read_text("docs/spec/20-errors.md");
    let (mut active, mut retired) = (Codes::new(), Codes::new());
    let mut ordered = ErrorCode::all();
    for line in spec.lines().filter(|l| l.starts_with("| `E")) {
        let cells: Vec<&str> = line.split('|').collect();
        let id = cells[1].trim().trim_matches('`').to_string();

        // Count from the right to avoid pipes in the condition. Translate only the
        // registry's punctuation and appendix label, preserving order and ranges.
        let sections = cells[cells.len() - 3]
            .trim()
            .replace('、', ", ")
            .replace('–', "-")
            .replace('（', " (")
            .replace('）', ")")
            .replace("附录", "appendix");
        let code = ErrorCode::lookup(&id).unwrap_or_else(|| panic!("unregistered {id}"));
        assert_eq!(code.sections(), sections, "{id} sections");
        assert_eq!(ordered.next(), Some(code));
        let name = cells[2].trim();
        if name.starts_with("[Retired") || name.contains("已作废") || name.contains("已退役") {
            retired.insert(id);
        } else {
            active.insert(id);
        }
    }
    assert_eq!(ordered.next(), None);
    assert_eq!(registry(), (active, retired));
    assert_eq!((registry().0.len(), registry().1.len()), (110, 20));
}

#[test]
fn override_registry_metadata() {
    let code = laylark_diag::codes::E3_13;
    assert_eq!(ErrorCode::lookup("E3-13"), Some(code));
    assert!(!code.is_retired());
    assert_eq!(code.sections(), "3.7.5, 18.2.4");
    assert_eq!(code.title(), "incompatible method or in-class @cell override");
}

/// Account for the precise delta from the frozen 0.1 prototype.
#[test]
fn the_registry_is_the_prototype_set() {
    let Some(py) = try_read_text("prototype/laylark/errors.py") else {
        return;
    };
    let block = |start: &str, end: &str| -> Codes {
        let from = py.find(start).expect(start);
        let rest = &py[from..];
        code_ids(&rest[..rest.find(end).expect(end)]).into_iter().collect()
    };
    let mut codes = block("CODES = {", "\n}\n");
    let mut retired = block("RETIRED = {", "}\n");
    for id in ["E4-3", "E4-4", "E4-6", "E4-7", "E4-8"] {
        assert!(codes.remove(id));
        retired.insert(id.into());
    }
    codes.extend(["E4-9".into(), "E4-10".into()]);
    assert_eq!(registry(), (codes, retired));
}

/// The Rust sources of every crate but this one, as repository-relative paths.
fn other_sources() -> Vec<String> {
    let mut files = files_under("impl/crates", ".rs");
    files.extend(files_under("impl/bindings", ".rs"));
    files.retain(|f| !f.starts_with("impl/crates/laylark-diag/"));
    files
}

/// Every code spelled in the sources of the other crates is in the registry and not retired
/// (spec 20.2.1 item 2). This crate's own tests spell bad and retired codes on purpose.
#[test]
fn codes_in_the_sources_are_registered() {
    let (active, retired) = registry();
    let files = other_sources();
    assert!(files.len() > 20, "the sources are found");
    let mut problems = Vec::new();
    for f in &files {
        for id in code_ids(&read_text(f)) {
            // Until migration, only the old package tests in the 0.1 consumers
            // may mention the five newly retired codes.
            if ["laylark-cli", "laylark-eval", "laylark-lsp", "laylark-syntax"]
                .iter()
                .any(|name| f.starts_with(&format!("impl/crates/{name}/tests/")))
                && matches!(id.as_str(), "E4-3" | "E4-4" | "E4-6" | "E4-7" | "E4-8")
            {
                continue;
            }
            if retired.contains(&id) {
                problems.push(format!("{f}: retired code {id}"));
            } else if !active.contains(&id) {
                problems.push(format!("{f}: unregistered code {id}"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// toolchain.md 4: every active code has a trigger in the sources (a `codes::E*` constant
/// used outside this crate) and a counterexample in the conformance suite (`# expect: error
/// E*` or `"code": "E*"`). Needs the interpreter, so it waits for W15.
#[test]
#[ignore = "needs the interpreter (W15) and more of the conformance suite"]
fn every_active_code_has_a_trigger_and_a_counterexample() {
    let (active, _) = registry();
    let mut triggered = Codes::new();
    for f in other_sources() {
        for part in read_text(&f).split("codes::E").skip(1) {
            let id: String = part.chars().take_while(|c| c.is_ascii_digit() || *c == '_').collect();
            triggered.insert(format!("E{}", id.replacen('_', "-", 1)));
        }
    }
    let mut cases = Codes::new();
    for f in files_under("conformance", "") {
        let Ok(text) = String::from_utf8(read_bytes(&f)) else { continue };
        for line in text.lines() {
            if line.contains("expect: error") || line.contains("\"code\"") {
                cases.extend(code_ids(line));
            }
        }
    }
    let untriggered: Vec<_> = active.difference(&triggered).collect();
    let uncovered: Vec<_> = active.difference(&cases).collect();
    assert!(
        untriggered.is_empty() && uncovered.is_empty(),
        "no trigger: {untriggered:?}\nno case: {uncovered:?}"
    );
}

#[test]
fn code_ids_are_found_in_text() {
    assert_eq!(code_ids("x E8-1, \"E10-7\" xE2-1 E3-4a E5 E1-"), ["E8-1", "E10-7"]);
}
