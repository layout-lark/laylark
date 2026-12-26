//! I-06 §5.2 handoff only. The oracle stands in for a checker reading GDS and evidence.
use laylark_record::{
    Hash,
    display::{Capabilities, VerifiedInputs},
};

#[test]
fn legacy_inputs_cannot_enable_electrical_queries() {
    let all = Capabilities { connectivity: true, assertions: true, check_full: true };
    let bound =
        VerifiedInputs { identity_map: true, complete_evidence: true, connectivity_rules: true };
    assert_eq!(bound.capabilities(all), all);
    for incomplete in [
        VerifiedInputs::default(),
        VerifiedInputs { identity_map: false, ..bound },
        VerifiedInputs { complete_evidence: false, ..bound },
        VerifiedInputs { connectivity_rules: false, ..bound },
    ] {
        assert_eq!(incomplete.capabilities(all), Capabilities::default());
    }
    assert!(!bound.capabilities(Capabilities { assertions: false, ..all }).check_full);
}

#[test]
fn bounded_geometry_is_independent_of_assertion_scope() {
    // W21 supplies the local budget for auto, or k for a numeric level.
    // A truncated edge stops the entire chain even if the grandchild is free.
    let expanded = |budget: u64, flags: &[bool]| {
        let mut remaining = budget;
        flags
            .iter()
            .take_while(|&&check_flatten| {
                if check_flatten {
                    return true;
                }
                if remaining == 0 {
                    return false;
                }
                remaining -= 1;
                true
            })
            .count()
    };
    assert_eq!(expanded(0, &[true, true, false, true]), 2);
    assert_eq!(expanded(0, &[false, true]), 0);
    assert_eq!(expanded(1, &[false, true, false]), 2);
    let input = dependencies();
    for depth in [0, 1, 2] {
        let via_incidence = (expanded(depth, &[false, true]) == 2).then_some(true);
        let cache = Summary { dependencies: input, via_incidence, child_assertions: 4 };
        let report = screen(&cache, input, 2).unwrap();
        assert_eq!(report.root, if depth == 0 { Outcome::Unchecked } else { Outcome::Connected });
        assert_eq!(report.skipped, 8);
        assert_eq!(report.checked_children, 0);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    Connected,
    Disconnected,
    Unchecked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Dependencies {
    sealed: Hash,
    rules: Hash,
    context: Hash,
}

// Local proof cache only. Version 0.1 evidence never delivers interface_summary.
struct Summary {
    dependencies: Dependencies,
    // None means no proof, not absence of a conducting path.
    via_incidence: Option<bool>,
    child_assertions: u64,
}

#[derive(Debug, Eq, PartialEq)]
struct Report {
    root: Outcome,
    skipped: u64,
    checked_children: u64,
}

fn connection(present: bool) -> Outcome {
    if present { Outcome::Connected } else { Outcome::Disconnected }
}

fn screen(summary: &Summary, required: Dependencies, instances: u64) -> Option<Report> {
    let root = summary
        .via_incidence
        .filter(|_| summary.dependencies == required)
        .map_or(Outcome::Unchecked, connection);
    Some(Report {
        root,
        skipped: summary.child_assertions.checked_mul(instances)?,
        checked_children: 0,
    })
}

// No record, summary, source tree or evaluator is available to this path.
fn full(
    instances: u64,
    mut check_instance: impl FnMut(u64) -> Option<(bool, u64)>,
) -> Option<Report> {
    let mut connected = true;
    let mut checked_children = 0u64;
    for member in 0..instances {
        let (via, count) = check_instance(member)?;
        connected &= via; // series path, still visit later instances after a failure
        checked_children = checked_children.checked_add(count)?;
    }
    Some(Report { root: connection(connected), skipped: 0, checked_children })
}

fn dependencies() -> Dependencies {
    Dependencies {
        sealed: Hash::of(b"sealed via"),
        rules: Hash::of(b"via rule"),
        context: Hash::of(b"no parent stop"),
    }
}

#[test]
fn identical_pinless_interfaces_do_not_decide_cut_presence() {
    for cut in [false, true] {
        let input = Dependencies { sealed: Hash::of(&[u8::from(cut)]), ..dependencies() };
        let summary = Summary { dependencies: input, via_incidence: None, child_assertions: 2 };
        assert_eq!(
            screen(&summary, input, 3),
            Some(Report { root: Outcome::Unchecked, skipped: 6, checked_children: 0 })
        );
        let mut visited = Vec::new();
        let report = full(3, |member| {
            visited.push(member);
            Some((cut, 2))
        });
        assert_eq!(visited, [0, 1, 2]);
        assert_eq!(report, Some(Report { root: connection(cut), skipped: 0, checked_children: 6 }));
    }
}

#[test]
fn changed_geometry_rules_or_ancestor_stop_invalidate_proof() {
    let original = dependencies();
    let summary =
        Summary { dependencies: original, via_incidence: Some(true), child_assertions: 2 };
    assert_eq!(screen(&summary, original, 1).unwrap().root, Outcome::Connected);
    for changed in [
        Dependencies { sealed: Hash::of(b"revised cut"), ..original },
        Dependencies { rules: Hash::of(b"within capm"), ..original },
        Dependencies { context: Hash::of(b"parent stop"), ..original },
    ] {
        assert_eq!(screen(&summary, changed, 1).unwrap().root, Outcome::Unchecked);
    }
    assert_eq!(full(1, |_| Some((false, 2))).unwrap().root, Outcome::Disconnected);
    assert_eq!(full(1, |_| None), None); // required evidence missing
    assert_eq!(screen(&summary, original, u64::MAX), None);
}
