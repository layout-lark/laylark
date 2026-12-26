//! laylark-num against the prototype's `values/num.py` (W02 acceptance). The vectors are
//! random expressions with what the prototype prints for each, written by
//! `impl/tools/difftest/drivers/num/driver.py`. Here they are evaluated with laylark-num and
//! must print the same, character for character. The results are also recorded for the
//! comparison of the native and the wasm32 builds (`cargo xtask ci`, check `equality`).

mod common;

use laylark_testkit::{read_text, try_read_text};

/// Checks every vector of `text`; returns the results in order.
fn check(text: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut wrong = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let (expr, want) = line.split_once('\t').unwrap_or_else(|| panic!("no tab in {line:?}"));
        let got = common::run(expr);
        if got != want {
            wrong.push(format!("{expr}\n  prototype: {want}\n  laylark-num: {got}"));
        }
        results.push(format!("{expr}\t{got}"));
    }
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), results.len(), wrong.join("\n"));
    results
}

/// The batch kept in the repository (`driver.py`, seed 1).
#[test]
fn the_kept_vectors_agree_with_the_prototype() -> std::io::Result<()> {
    let Some(vectors) = try_read_text("impl/tools/difftest/drivers/num/vectors.tsv") else {
        return Ok(());
    };
    let results = check(&vectors);
    assert!(results.len() > 2000, "the vectors are all there");
    let mut out = results.join("\n");
    out.push('\n');
    laylark_testkit::record_equal!("difftest/vectors.tsv", out.as_bytes())
}

/// A fresh random batch, e.g. nightly: write it with
/// `python driver.py --seed N --count M --out ../../../../target/difftest/num.tsv` in the
/// driver's directory, then run this test with `--ignored`.
#[test]
#[ignore = "needs a batch written by driver.py into impl/target/difftest/num.tsv"]
fn a_random_batch_agrees_with_the_prototype() {
    check(&read_text("impl/target/difftest/num.tsv"));
}
