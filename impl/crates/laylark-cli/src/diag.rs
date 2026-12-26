//! Read the entire I-00 registry, including retired identifiers.
use crate::output::{Failure, Reply, Sink, quote};
use laylark_diag::ErrorCode;

pub(crate) const HELP: &str = "List or explain registered diagnostics
Usage: laylark diag list [--json]
       laylark diag explain CODE [--json]";

fn advice(code: ErrorCode) -> &'static str {
    if code.is_retired() {
        return "This identifier is retired. Check the producer version.";
    }
    match code.id() {
        "E2-1" => "Check the divisor before dividing and handle zero explicitly.",
        "E3-1" => "Check spelling and bind or import the name before using it.",
        "E10-4" => "Inspect the record header, payload and ordering at the reported byte offset.",
        "E8-1" => "Align the placement coordinates to the active grid before placing the shape.",
        "E1-1" => "Use the supported file marker: from __future__ import laylark_0_2.",
        _ => {
            "Check the reported location and related notes against the listed specification sections."
        }
    }
}

pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let explain = match args {
        [op] if op == "list" => None,
        [op, id] if op == "explain" => {
            Some(ErrorCode::lookup(id).ok_or_else(|| Failure::usage("unknown diagnostic code"))?)
        }
        _ => return Err(Failure::usage(HELP)),
    };
    let mut count = 0;
    for code in ErrorCode::all().filter(|&c| explain.is_none_or(|selected| c == selected)) {
        let status = if code.is_retired() { "retired" } else { "active" };
        let id = code.id();
        let title = code.title();
        let sections = code.sections();
        let (hint, field) = if explain.is_some() {
            let fix = advice(code);
            (format!("\nSuggestion: {fix}"), format!(r#","suggestion":{}"#, quote(fix)))
        } else {
            (String::new(), String::new())
        };
        sink.row(format_args!("{id} [{status}] {title} (sections {sections}){hint}"),
            format_args!(r#""event":"code","code":"{id}","status":"{status}","title":{},"sections":{}{field}"#,quote(title),quote(sections)))?;
        count += 1;
    }
    Ok(sink.count("codes", count))
}
