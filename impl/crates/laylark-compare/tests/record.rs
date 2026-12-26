use laylark_compare::{RecordLimits, RecordReport, RecordScope, RecordStatus, compare_record};
use laylark_gds::{
    reader::{Input, ReadLimits},
    record::RecordKind as Kind,
};

#[path = "record/element_matrix.rs"]
mod element_matrix;
#[path = "record/fixture.rs"]
mod fixture;
#[path = "flat/geometry.rs"]
mod flat_geometry;
#[path = "flat/graph.rs"]
mod flat_graph;
#[path = "flat/references.rs"]
mod flat_references;
#[path = "flat/text.rs"]
mod flat_text;
#[path = "geometry/structure.rs"]
mod geometry_structure;
#[path = "geometry/units.rs"]
mod geometry_units;
#[path = "record/input.rs"]
mod input;
#[path = "record/matrix.rs"]
mod matrix;
#[path = "record/meaning.rs"]
mod meaning;
#[path = "record/rename.rs"]
mod rename;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LIMITS: RecordLimits = RecordLimits {
    read: ReadLimits {
        max_bytes: 8 * 1024 * 1024,
        max_records: 100_000,
        max_structures: 1_000,
        max_record_bytes: 65_534,
        max_reference_depth: 16,
    },
    max_model_bytes: 16 * 1024 * 1024,
};

fn library_report(left: &[u8], right: &[u8]) -> RecordReport {
    compare_record(Input::Slice(left), Input::Slice(right), RecordScope::Library, None, LIMITS)
        .expect("valid fixture")
}

fn assert_change(
    label: &str,
    left: &[u8],
    right: &[u8],
    expected: Kind,
    evidence: &mut String,
) -> TestResult {
    for (a, b) in [(left, right), (right, left)] {
        let report = library_report(a, b);
        assert_eq!(report.status(), RecordStatus::Different, "{label}");
        let difference = report.difference.as_ref().expect("field difference");
        assert_eq!(difference.field, expected, "{label}");
        for (observation, input) in [(&difference.left, a), (&difference.right, b)] {
            if let Some(observation) = observation {
                assert_eq!(
                    input[usize::try_from(observation.offset)? + 2],
                    observation.record as u8,
                    "{label} returned the wrong absolute offset",
                );
            }
        }
        report.write_json(evidence)?;
        evidence.push('\n');
    }
    Ok(())
}
