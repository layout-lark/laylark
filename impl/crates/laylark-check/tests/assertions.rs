use laylark_check::*;
#[path = "assertions/v02.rs"]
mod v02;
use laylark_diag::{RootId, VPath};
use laylark_evidence::{CheckEvidence, Value};
use laylark_netlist::{Dialect, Netlist, OpenError};
// Read both the file and the single-step bindings from the fixture's
// frozen E.3 snapshot. The placement override precedes the local target.
struct Target<'a> {
    placement: u64,
    root: &'a str,
    steps: [BindingStep<'a>; 1],
}
struct Pair<'a> {
    reads: std::cell::Cell<u64>,
    netlist: Netlist,
    device: &'a str,
    targets: Vec<Target<'a>>,
}
impl<'a> Pair<'a> {
    fn from_snapshot(e: &'a CheckEvidence) -> Self {
        let snapshot = &e.fields()["netlist_snapshots"].as_array().unwrap()[0];
        let file = &snapshot.get("files").unwrap().as_array().unwrap()[0];
        let bytes = file.get("content").unwrap().as_str().unwrap().as_bytes();
        let netlist = laylark_netlist::parse(
            VPath::new(RootId(0), file.get("rel_path").unwrap().as_str().unwrap()).unwrap(),
            bytes,
            Dialect::Spice,
        )
        .unwrap();
        let generations = e.fields()["generations"].as_array().unwrap();
        let dev = &generations[1].get("devices").unwrap().as_array().unwrap()[0];
        let device = dev.get("name").unwrap().as_str().unwrap();
        let local = &dev.get("netlist_dev").unwrap().as_array().unwrap()[0];
        let mut targets = Vec::new();
        for p in generations[0].get("placements").unwrap().as_array().unwrap() {
            let step = p
                .get("correspondence")
                .and_then(|v| v.get("devmap"))
                .and_then(|v| v.get(device))
                .unwrap_or(local);
            let path = step.get("steps").unwrap().as_array().unwrap();
            assert_eq!(path.len(), 1);
            let member = path[0].as_array().unwrap();
            assert_eq!(member[1], Value::Null);
            targets.push(Target {
                placement: p.get("place_seq").unwrap().as_u64().unwrap(),
                root: step.get("root_subckt").unwrap().as_str().unwrap(),
                steps: [(std::borrow::Cow::Borrowed(member[0].as_str().unwrap()), None)],
            });
        }
        Self { reads: std::cell::Cell::new(0), netlist, device, targets }
    }
}
impl BindingSource for Pair<'_> {
    fn resolve(
        &self,
        occ: &[Occurrence],
        id: u64,
        device: &str,
        _: Option<&Value>,
    ) -> std::result::Result<Option<Binding<'_>>, OpenError> {
        self.reads.set(self.reads.get() + 1);
        assert_eq!(device, self.device);
        let seq = occ[usize::try_from(id).unwrap()].placement;
        let t = self.targets.iter().find(|v| v.placement == seq).unwrap();
        Ok(Some(Binding {
            readers: Readers::Single(&self.netlist),
            root: t.root,
            steps: std::borrow::Cow::Borrowed(&t.steps),
        }))
    }
}
fn unit(mark: &Mark) -> String {
    let c = &mut laylark_geom::GeomContext::new(Limits::default().geometry);
    let (b, area) = match mark {
        Mark::Area(r)
        | Mark::Component { region: r, .. }
        | Mark::Dangling { site: Site::Area(r), .. } => {
            (r.bbox(c).unwrap().unwrap(), r.area(c).unwrap())
        }
        Mark::Segment(a, b) => {
            (laylark_geom::Box2::new(c, a.clone(), b.clone()).unwrap(), 0.into())
        }
        Mark::Point(p) | Mark::Dangling { site: Site::Point(p), .. } => {
            (laylark_geom::Box2::new(c, p.clone(), p.clone()).unwrap(), 0.into())
        }
        _ => return "-@0".into(),
    };
    format!("{} {} {} {}@{}", b.x0(), b.y0(), b.x1(), b.y1(), area)
}
fn summary(e: &CheckEvidence, r: Result<Assessment>) -> String {
    let a = match r {
        Ok(a) => a,
        Err(Error::Diagnostic(d)) => {
            let Some(laylark_diag::Loc::Text(loc)) = &d.loc else {
                return d.code.as_str().to_owned();
            };
            return format!(
                "{}@{}:{}:{}",
                d.code.as_str(),
                loc.path.rel(),
                loc.start.line,
                loc.start.col
            );
        }
        Err(e) => return format!("{e:?}"),
    };
    let mut rows = vec![];
    for item in a.instances {
        let n = match item.selected {
            Selected::Unknown => "unknown".into(),
            Selected::Exact(n) => n.to_string(),
            Selected::Interval(l, h) => format!("{l}-{h}"),
        };
        let state = match item.status {
            AssertionStatus::Satisfied => "S",
            AssertionStatus::Violation => "V",
            AssertionStatus::Unchecked => "U",
        };
        let mut state = state.to_string();
        if !item.units.is_empty() && item.unchecked.is_some() {
            state.push('?')
        }
        if item.dangling != 0 {
            state.push_str(&format!("+{}", item.dangling))
        }
        let mut path = Vec::new();
        let mut occ = &a.occurrences[usize::try_from(item.occurrence).unwrap()];
        let id = &occ.generation;
        let g = e.fields()["generations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g.get("gen_id").unwrap().as_str() == Some(id))
            .unwrap();
        let raw = &g.get("assertions").unwrap().as_array().unwrap()
            [usize::try_from(item.assertion).unwrap()];
        let loc = raw.get("loc").unwrap();
        let field = |v: &Value, k: &str| v.get(k).unwrap().as_u64().unwrap();
        while let Some(parent) = occ.parent {
            let (x, y) = occ.element.unwrap_or_default();
            let copy = occ.flatten_copy.map(|n| format!("~{n}")).unwrap_or_default();
            path.push(format!("/{}[{x},{y}]{copy}", occ.placement));
            occ = &a.occurrences[usize::try_from(parent).unwrap()];
        }
        path.reverse();
        let mut marks = item.units.iter().map(unit).collect::<Vec<_>>();
        marks.sort();
        rows.push(format!(
            "{id}{}:{}.{}.{}:{}:{state}:{n}:{}:{}",
            path.join(""),
            field(loc, "line"),
            field(loc, "col"),
            field(raw, "exec_seq"),
            item.class,
            item.units.len(),
            marks.join(";")
        ));
    }
    rows.sort();
    format!("{}/{}", a.skipped_subcell_assertions, rows.join(","))
}
#[test]
fn frozen_assertions() {
    let mut errors = Vec::new();
    let mut records = String::new();
    for row in include_str!("assertions.txt").lines() {
        let v = row.split('\t').collect::<Vec<_>>();
        let gds = (0..v[2].len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&v[2][i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let e = match CheckEvidence::decode(v[3].as_bytes(), Default::default()) {
            Ok(e) => e,
            Err(err) => {
                errors.push(format!("{} {err:?}", v[0]));
                continue;
            }
        };
        for (i, level) in
            [CheckLevel::Full, CheckLevel::Depth(0), CheckLevel::Depth(1), CheckLevel::Auto]
                .into_iter()
                .enumerate()
        {
            let actual = summary(
                &e,
                evaluate_assertions(
                    Request { evidence: &e, gds: &gds, root: v[1], limits: Limits::default() },
                    level,
                    None,
                ),
            );
            records.push_str(&format!("{} {} {level:?} {actual}\n", v[0], v[1]));
            // ISSUES #3: retain the failing reference row. Truncation cannot
            // turn the full graph's unknown clearance into a pass.
            if v[0] == "opaque-cut" && level == CheckLevel::Depth(0) {
                assert_eq!(v[5], "0/gen:0:19.5.0:keepout:S:1:0:");
                assert_eq!(actual, "0/gen:0:19.5.0:keepout:U:1:0:");
            } else if actual != v[4 + i] {
                errors.push(format!("{} {level:?} {} want {}", v[0], actual, v[4 + i]));
            }
        }
    }
    assert!(errors.is_empty(), "{}\n{}", errors.len(), errors.join("\n"));
    laylark_testkit::record_equal!("assertions.txt", records.as_bytes()).unwrap();
}

fn fixture(name: &str) -> (CheckEvidence, Vec<u8>) {
    let v = include_str!("assertions.txt")
        .lines()
        .find(|s| s.starts_with(name))
        .unwrap()
        .split('\t')
        .collect::<Vec<_>>();
    let gds = (0..v[2].len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&v[2][i..i + 2], 16).unwrap())
        .collect();
    (CheckEvidence::decode(v[3].as_bytes(), Default::default()).unwrap(), gds)
}
fn run(name: &str, level: CheckLevel, limits: Limits) -> Result<Assessment> {
    let (e, gds) = fixture(name);
    evaluate_assertions(Request { evidence: &e, gds: &gds, root: "root:0", limits }, level, None)
}
#[test]
fn thresholds_forcing_and_scheduling() {
    for (name, cost, action) in
        [("z05-", 64, Action::Expanded), ("z06-", 65, Action::Hidden), ("z07-", 65, Action::Forced)]
    {
        let a = run(name, CheckLevel::Auto, Limits::default()).unwrap();
        assert_eq!(a.decisions[0].complexity, cost);
        assert_eq!(a.decisions[0].action, action);
    }
    for level in [CheckLevel::Depth(0), CheckLevel::Depth(u64::MAX), CheckLevel::Auto] {
        let a = run("rotated", level, Limits::default()).unwrap();
        assert_eq!(a.skipped_subcell_assertions, 5);
        assert_eq!(a.decisions[0].action, Action::Forced);
        assert!(
            a.instances.iter().all(|i| i.occurrence == 0 && i.status == AssertionStatus::Satisfied)
        )
    }
}
#[test]
fn unavailable_inputs_cannot_satisfy_dependent_checks() {
    for name in ["no-rules", "pass-through"] {
        let a = run(name, CheckLevel::Full, Limits::default()).unwrap();
        assert!(!a.instances.is_empty());
        assert!(a.instances.iter().all(|i| i.status == AssertionStatus::Unchecked));
    }
    let limits = Limits { occurrences: 32, ..Limits::default() };
    assert!(matches!(run("z05-", CheckLevel::Depth(1), limits), Err(Error::Limit(_))));
    assert!(run("z05-", CheckLevel::Depth(0), limits).is_ok());
    let mut limits = Limits::default();
    limits.geometry.work = 20;
    assert!(matches!(run("edge-window", CheckLevel::Full, limits), Err(Error::Limit(_))));
}

#[test]
fn occurrence_limit_counts_expanded_geometry_including_the_root() {
    let mut failures = Vec::new();
    for name in ["h01-", "h11-", "h12-", "z13-", "w08-", "z07-"] {
        let (e, gds) = fixture(name);
        let request =
            Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
        for level in LEVELS {
            let limited =
                Request { limits: Limits { occurrences: 1, ..request.limits }, ..request };
            let result = check_assertions(limited, level);
            let hidden = (level == CheckLevel::Depth(0) && name != "z07-")
                || (level == CheckLevel::Auto && name == "z13-");
            match result {
                Ok(report) if hidden => {
                    assert_eq!(report.encode(), check_assertions(request, level).unwrap().encode());
                }
                Err(Error::Limit(ref l)) if !hidden && l == "limit:occurrences" => {}
                other => failures.push(format!("{name} {level:?} {:?}", other.map(|_| ()))),
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn occurrence_abort_has_a_non_cacheable_e4_report() {
    let (e, gds) = fixture("w08-");
    let limits = Limits { occurrences: 1, ..Limits::default() };
    let req = Request { evidence: &e, gds: &gds, root: "root:0", limits };
    let level = CheckLevel::Full;
    assert_eq!(check_with(req, level, None).unwrap_err().limit_id(), Some("limit:occurrences"));
    let failure = check_with_incomplete(req, level, None).unwrap_err();
    assert_eq!(failure.error.limit_id(), Some("limit:occurrences"));
    let doc = failure.report.unwrap();
    let top = one_top(&doc);
    assert_eq!(doc.fields()["completed"], Value::Bool(false));
    assert_eq!(top.get("completed"), Some(&Value::Bool(false)));
    let s = top.get("summary").unwrap();
    for key in ["expected_instances", "unvisited_instances"] {
        assert_eq!(s.get(key).unwrap().as_str(), Some("unknown"));
    }
    assert_eq!(s.get("completed_instances").unwrap().as_u64(), Some(0));
    assert_eq!(s.get("abort_location").unwrap().get("col").unwrap().as_u64(), Some(11));
    assert!(report(&doc).unwrap().contains("resource_abort"));
    let key = cache_key(&req, level, &[], &[], &[]).unwrap();
    assert!(store_report(&key, &doc).is_err());
    assert!(matches!(key.evaluate(None), Err(Error::Limit(_))));
    laylark_testkit::record_equal!("w08-incomplete.json", &doc.encode()).unwrap();
    let all = check_all_with_incomplete(req, level, None).unwrap_err().report.unwrap();
    laylark_testkit::record_equal!("w08-all.json", &all.encode()).unwrap();

    let mut bytes = e.encode();
    bytes.extend_from_slice(b"  ");
    let offline = OfflineRequest::decode(&bytes, &gds, req.root, limits).unwrap();
    let other = offline.check_with_incomplete(level, None).unwrap_err().report.unwrap();
    let inputs = one_top(&other).get("inputs_md5").unwrap();
    let mut digest = String::new();
    let mut md = laylark_evidence::Md5State::new().unwrap();
    md.update(&bytes).unwrap();
    md.finish().unwrap().write_hex(&mut digest).unwrap();
    assert_eq!(inputs.get("check_evidence").unwrap().as_str(), Some(digest.as_str()));
    let key = offline.cache_key(level, &[], &[], &[]).unwrap();
    let failure = key.evaluate_with_incomplete(None).unwrap_err();
    assert_eq!(failure.error.limit_id(), Some("limit:occurrences"));
    assert_eq!(failure.report.unwrap().encode(), other.encode());
}

#[test]
fn resource_diagnostics_have_a_separate_bounded_reserve() {
    let (e, gds) = fixture("w08-");
    let mut req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    req.limits.geometry.work = 0;
    for level in LEVELS {
        let failure = check_all_with_incomplete(req, level, None).unwrap_err();
        assert!(matches!(failure.error, Error::Limit(_)));
        let doc = failure.report.unwrap();
        assert_eq!(
            laylark_evidence::CheckReport::decode(&doc.encode(), Default::default()).unwrap(),
            doc
        );
        assert!(report(&doc).unwrap().contains("INCOMPLETE"));
    }
    // Exhaust work just before the completed report would be published.
    let (mut lo, mut hi) = (0, Limits::default().geometry.work);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        req.limits.geometry.work = mid;
        if check_assertions(req, CheckLevel::Full).is_ok() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    req.limits.geometry.work = lo;
    let late = check_with_incomplete(req, CheckLevel::Full, None).unwrap_err().report.unwrap();
    let summary = one_top(&late).get("summary").unwrap();
    assert_eq!(summary.get("expected_instances").unwrap().as_u64(), Some(1));
    assert_eq!(summary.get("unvisited_instances").unwrap().as_u64(), Some(1));
    req.limits = Limits { occurrences: 1, ..Limits::default() };
    req.limits.geometry.scratch_bytes = 1;
    let failure = check_with_incomplete(req, CheckLevel::Full, None).unwrap_err();
    assert!(matches!(failure.error, Error::Limit(_)));
    assert!(failure.report.is_none());
    let key = cache_key(&req, CheckLevel::Full, &[], &[], &[]).unwrap();
    let failure = key.evaluate_with_incomplete(None).unwrap_err();
    assert!(matches!(failure.error, Error::Limit(_)));
    assert!(failure.report.is_none());
    req.limits = Limits::default();
    req.root = "missing";
    let key = cache_key(&req, CheckLevel::Full, &[], &[], &[]).unwrap();
    let failed = key.evaluate_with_incomplete(None).unwrap_err();
    assert!(matches!(failed.error, Error::InvalidEvidence("unknown logical root")));
    assert!(failed.report.is_none());
    let failure = check_with_incomplete(req, CheckLevel::Full, None).unwrap_err();
    assert!(matches!(failure.error, Error::InvalidEvidence(_)));
    assert!(failure.report.is_none());
}

#[test]
fn auto_abort_keeps_actual_generation_and_decision_progress() {
    let (e, gds) = fixture("w08-");
    let mut req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    let level = CheckLevel::Auto;
    let complete = check_assertions(req, level).unwrap();
    let (mut lo, mut hi) = (0, req.limits.geometry.work);
    while hi - lo > 1 {
        req.limits.geometry.work = lo + (hi - lo) / 2;
        if check_assertions(req, level).is_ok() {
            hi = req.limits.geometry.work;
        } else {
            lo = req.limits.geometry.work;
        }
    }
    req.limits.geometry.work = lo;
    let late = check_with_incomplete(req, level, None).unwrap_err().report.unwrap();
    req.limits = Limits { occurrences: 1, ..Limits::default() };
    let early = check_with_incomplete(req, level, None).unwrap_err().report.unwrap();
    let key = "auto_expansion_summary";
    let first = one_top(&early).get(key).unwrap();
    assert_eq!(first.get("expanded_generations").unwrap().as_u64(), Some(1));
    assert_eq!(first.get("max_expanded_depth").unwrap().as_u64(), Some(0));
    assert_eq!(first.get("decisions").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(one_top(&late).get(key), one_top(&complete).get(key));
    for doc in [&early, &late] {
        assert_eq!(doc.fields()["completed"], Value::Bool(false));
        assert_eq!(doc.fields()["auto_policy"], complete.fields()["auto_policy"]);
    }
    laylark_testkit::record_equal!("w08-auto.json", &early.encode()).unwrap();
}

#[test]
fn incomplete_budget_includes_previously_completed_roots() {
    let (e, gds) = fixture("dict-order");
    let mut fields = e.into_fields();
    let Value::Array(rows) = fields.get_mut("logical_roots").unwrap() else { unreachable!() };
    let mut copy = rows[0].as_object().unwrap().clone();
    copy.insert("logical_root_id".into(), "root:1".into());
    rows.push(Value::Object(copy));
    let Value::Array(cells) = fields.get_mut("generations").unwrap() else { unreachable!() };
    let Value::Object(cell) = &mut cells[0] else { unreachable!() };
    let Value::Array(assertions) = cell.get_mut("assertions").unwrap() else { unreachable!() };
    for seq in 1..600 {
        let mut item = assertions[0].as_object().unwrap().clone();
        item.insert("exec_seq".into(), Value::Integer(seq.to_string()));
        assertions.push(Value::Object(item));
    }
    let evidence = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    let mut limits = Limits { occurrences: 1, ..Limits::default() };
    let abort = |limits| {
        let req = Request { evidence: &evidence, gds: &gds, root: "ignored", limits };
        let failure = check_all_with_incomplete(req, CheckLevel::Full, None).unwrap_err();
        assert_eq!(failure.error.limit_id(), Some("limit:occurrences"));
        failure.report
    };
    let doc = abort(limits).unwrap();
    assert_eq!(one_top(&doc).get("instances").unwrap().as_array().unwrap().len(), 600);
    let bytes = doc.encode().len() as u64;
    assert!(bytes > 200_000);
    limits.geometry.scratch_bytes = 200_000;
    assert!(abort(limits).is_none());
    limits.geometry.scratch_bytes = bytes;
    assert!(abort(limits).is_some());
    limits.geometry.scratch_bytes -= 1;
    assert!(abort(limits).is_none());
}

#[test]
fn root_subsets_validate_before_checking_and_share_limits() {
    let (e, gds) = fixture("w08-");
    let mut fields = e.into_fields();
    let Value::Array(rows) = fields.get_mut("logical_roots").unwrap() else { unreachable!() };
    for id in ["root:1", "root:2"] {
        let mut copy = rows[0].as_object().unwrap().clone();
        copy.insert("logical_root_id".into(), id.into());
        rows.push(Value::Object(copy));
    }
    let e = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    let limits = Limits { occurrences: 2, ..Limits::default() };
    let req = Request { evidence: &e, gds: &gds, root: "ignored", limits };
    let level = CheckLevel::Full;
    for bad in [&[][..], &["root:0", "root:0"], &["root:1", "missing"]] {
        let failure = check_roots(req, bad, level, None).unwrap_err();
        assert!(matches!(failure.error, Error::InvalidEvidence(_)));
        assert!(failure.report.is_none());
    }
    let ids = ["root:2", "root:0"];
    let one = check_roots(req, &ids[..1], level, None).unwrap();
    assert_eq!(one.fields()["completed"], Value::Bool(true));
    let failed = check_roots(req, &ids, level, None).unwrap_err();
    assert_eq!(failed.error.limit_id(), Some("limit:occurrences"));
    let doc = failed.report.unwrap();
    let tops = doc.fields()["tops"].as_array().unwrap();
    assert_eq!(tops.len(), 2);
    for (t, id) in tops.iter().zip(["root:0", "root:2"]) {
        let top = t.get("check_top").unwrap();
        assert_eq!(top.get("logical_root_id").unwrap().as_str(), Some(id));
        assert_eq!(top.get("selection_mode").unwrap().as_str(), Some("config_selected"));
        assert_eq!(t.get("completed"), Some(&Value::Bool(id == "root:0")));
    }
    let offline = OfflineRequest::decode(&e.encode(), &gds, req.root, limits).unwrap();
    assert_eq!(offline.check_roots(&ids, level, None).unwrap_err().report, Some(doc));
    let all =
        offline.check_all_with_incomplete(CheckLevel::Auto, None).unwrap_err().report.unwrap();
    assert_eq!(all.fields()["tops"].as_array().unwrap().len(), 3);
    assert_eq!(all.fields()["auto_policy"].get("decisions").unwrap().as_array().unwrap().len(), 1);
    // The first root completes, the second reaches the placement, and the
    // third is not visited. Merge the first two decisions exactly once.
    let partial = Request { limits: Limits { occurrences: 3, ..limits }, ..req };
    let all =
        check_all_with_incomplete(partial, CheckLevel::Auto, None).unwrap_err().report.unwrap();
    let decisions = all.fields()["auto_policy"].get("decisions").unwrap().as_array().unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].get("occurrences").unwrap().as_u64(), Some(2));
    let expanded: Vec<_> = all.fields()["tops"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            t.get("auto_expansion_summary")
                .unwrap()
                .get("expanded_generations")
                .unwrap()
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(expanded, [2, 1, 0]);
    let unlimited = Request { limits: Limits::default(), ..req };
    assert_eq!(
        check_all(unlimited, level, None).unwrap(),
        check_all_with_incomplete(unlimited, level, None).unwrap()
    );
}

#[test]
fn hidden_opaque_hull_is_stable() {
    for level in [CheckLevel::Depth(0), CheckLevel::Depth(1), CheckLevel::Auto, CheckLevel::Full] {
        let a = run("opaque-cut", level, Limits::default()).unwrap();
        assert_eq!(a.instances[0].status, AssertionStatus::Unchecked);
    }
}

fn minimum_work((e, gds): (CheckEvidence, Vec<u8>)) -> u64 {
    let mut lo = 0u64;
    let mut hi = Limits::default().geometry.work;
    while hi - lo > 1 {
        let work = lo + (hi - lo) / 2;
        let mut limits = Limits::default();
        limits.geometry.work = work;
        match evaluate_assertions(
            Request { evidence: &e, gds: &gds, root: "root:0", limits },
            CheckLevel::Full,
            None,
        ) {
            Ok(_) => hi = work,
            Err(Error::Limit(_)) => lo = work,
            Err(other) => panic!("{other:?}"),
        }
    }
    hi
}

#[test]
fn work_scales_with_empty_occurrences() {
    let costs = |name| {
        let [one, two, three] = [1, 2, 3].map(|n| {
            let (e, gds) = fixture(name);
            let mut fields = e.into_fields();
            let Some(Value::Array(gens)) = fields.get_mut("generations") else { panic!() };
            let Value::Object(top) = &mut gens[0] else { panic!() };
            let Some(Value::Array(checks)) = top.get_mut("assertions") else { panic!() };
            checks.truncate(n);
            minimum_work((CheckEvidence::from_fields(fields, Default::default()).unwrap(), gds))
        });
        [two - one, three - two]
    };
    let four = costs("empty-array-2");
    let eight = costs("empty-array-4");
    for i in 0..2 {
        assert!(eight[i] >= four[i] + 4, "{four:?} vs {eight:?}");
    }
    laylark_testkit::record_equal!("empty-work.txt", format!("{four:?} {eight:?}").as_bytes())
        .unwrap();
}

#[test]
fn work_scales_with_array_device_candidates() {
    let [four, sixteen] =
        ["device-work-1", "device-work-4"].map(|name| minimum_work(fixture(name)));
    assert!(sixteen >= four + 12, "{four} vs {sixteen}");
    laylark_testkit::record_equal!("device-work.txt", format!("{four} {sixteen}").as_bytes())
        .unwrap();
}

#[test]
fn diagnostic_keeps_source_and_occurrence() {
    for (name, line, child) in [("e15-", 15, false), ("mixed-child", 14, true)] {
        let Err(Error::Diagnostic(d)) = run(name, CheckLevel::Full, Limits::default()) else {
            panic!()
        };
        assert_eq!(d.code.as_str(), "E16-2");
        let Some(laylark_diag::Loc::Text(loc)) = &d.loc else { panic!() };
        assert_eq!((loc.path.rel(), loc.start.line, loc.start.col), ("top.lyk", line, 5));
        let Some(laylark_diag::Context::Placement { root, path, .. }) = &d.context else {
            panic!()
        };
        assert_eq!(root, "root:0");
        assert_eq!(path.len(), usize::from(child));
        if child {
            assert_eq!(path[0].structure, "leaf");
            assert_eq!(path[0].element, Some((0, 0)));
        }
    }
}

#[test]
fn alternate_electrical_forms_preserve_selection() {
    for (name, old, new) in [
        ("e01-", r#""pins":{"selection""#, r#""target":{"selection""#),
        ("e19-", r#""nets":["A"]"#, r#""nets":"A""#),
    ] {
        let (doc, gds) = fixture(name);
        let original = String::from_utf8(doc.encode()).unwrap();
        let replacement = original.replacen(old, new, 1);
        assert_ne!(original, replacement);
        let other = CheckEvidence::decode(replacement.as_bytes(), Default::default()).unwrap();
        let check = |e: &CheckEvidence| {
            summary(
                e,
                evaluate_assertions(
                    Request { evidence: e, gds: &gds, root: "root:0", limits: Limits::default() },
                    CheckLevel::Full,
                    None,
                ),
            )
        };
        assert_eq!(check(&doc), check(&other))
    }
}

#[test]
fn complete_reports() {
    let mut output = Vec::new();
    let mut hashes = String::new();
    for line in include_str!("assertions.txt").lines() {
        let mut parts = line.split('\t');
        let name = parts.next().unwrap();
        let root = parts.next().unwrap();
        let (e, gds) = fixture(&format!("{name}\t{root}\t"));
        for level in
            [CheckLevel::Full, CheckLevel::Depth(0), CheckLevel::Depth(1), CheckLevel::Auto]
        {
            let req = Request { evidence: &e, gds: &gds, root, limits: Limits::default() };
            let r =
                check_assertions(req, level).unwrap_or_else(|e| panic!("{name} {level:?}: {e:?}"));
            let bytes = r.encode();
            assert_eq!(
                laylark_evidence::CheckReport::decode(&bytes, Default::default()).unwrap().encode(),
                bytes
            );
            assert!(report(&r).unwrap().contains("DRC/LVS"));
            output.extend(bytes);
            r.md5().unwrap().write_hex(&mut hashes).unwrap();
            hashes.push('\n');
        }
    }
    laylark_testkit::record_equal!("reports.jsonl", &output).unwrap();
    for (i, (got, want)) in hashes.lines().zip(include_str!("reports.txt").lines()).enumerate() {
        assert_eq!(got, want, "case {} level {}", i / 4, i % 4)
    }
    assert_eq!(hashes.len(), include_str!("reports.txt").len());
}

#[test]
fn cache_binds_all_inputs_and_detects_corruption() {
    let (e, gds) = fixture("w01-quota");
    let request = || Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    let key = cache_key(&request(), CheckLevel::Full, b"config", b"waivers", b"").unwrap();
    let r = check_assertions(request(), CheckLevel::Full).unwrap();
    let bytes = store_report(&key, &r).unwrap();
    assert_eq!(restore_report(&key, &bytes).unwrap().unwrap().encode(), r.encode());
    for other in [
        cache_key(&request(), CheckLevel::Auto, b"config", b"waivers", b""),
        cache_key(&request(), CheckLevel::Full, b"config", b"waiver", b"s"),
        cache_key(&request(), CheckLevel::Full, b"config", b"waivers", b"other"),
        cache_key(&request(), CheckLevel::Full, b"Config", b"waivers", b""),
        cache_key(
            &Request { root: "root:1", ..request() },
            CheckLevel::Full,
            b"config",
            b"waivers",
            b"",
        ),
        cache_key(
            &Request { limits: Limits { occurrences: 42, ..Limits::default() }, ..request() },
            CheckLevel::Full,
            b"config",
            b"waivers",
            b"",
        ),
    ] {
        assert!(restore_report(&other.unwrap(), &bytes).unwrap().is_none());
    }
    assert!(
        cache_key(&Request { gds: &[], ..request() }, CheckLevel::Full, b"", b"", b"").is_err()
    );
    for i in [0, 16, 32, bytes.len() - 1] {
        let mut broken = bytes.clone();
        broken[i] ^= 1;
        assert!(restore_report(&key, &broken).unwrap().is_none());
        assert!(restore_report(&key, &bytes[..i]).unwrap().is_none());
    }
    let (e, gds) = fixture("e15-");
    let req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    let k = cache_key(&req, CheckLevel::Full, b"", b"", b"").unwrap();
    let aborted = check_assertions(req, CheckLevel::Full).unwrap();
    assert!(store_report(&k, &aborted).is_err());
    assert!(report(&aborted).unwrap().contains("INCOMPLETE"));
    assert_eq!(k.evaluate_with_incomplete(None).unwrap(), (aborted, None));
    laylark_testkit::record_equal!("check-cache.bin", &bytes).unwrap();
}

#[test]
fn display_quotas_leave_full_waiver_audit() {
    let (e, gds) = fixture("w01-quota");
    let request = || Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    let r = check_all(request(), CheckLevel::Full, None).unwrap();
    let before = r.encode();
    let text = render(&r, DisplayLimits { total: 1, ..Default::default() }).unwrap();
    assert!(text.contains("1 omitted"));
    assert_eq!(text.matches("UNRESTRICTED").count(), 2);
    assert_eq!(text.matches("suppressed 1  overflow 1").count(), 2);
    assert!(
        render(&r, DisplayLimits { per_assertion: 0, ..Default::default() })
            .unwrap()
            .contains("2 omitted")
    );
    assert!(matches!(
        render(&r, DisplayLimits { work: 1, ..Default::default() }),
        Err(Error::Limit(_))
    ));
    assert_eq!(before, r.encode());
    let mut req = request();
    req.limits.geometry.work = 1;
    assert!(matches!(check_assertions(req, CheckLevel::Full), Err(Error::Limit(_))));
    laylark_testkit::record_equal!("render.txt", text.as_bytes()).unwrap();
}

#[test]
fn invalid_waiver_filter_is_located() {
    let (doc, gds) = fixture("waiver-element");
    let json = String::from_utf8(doc.encode()).unwrap();
    let invalid =
        json.replace(r#""params":{"param_name":"w"}"#, r#""params":{"actual":{"set":[]}}"#);
    assert_ne!(invalid, json);
    let e = CheckEvidence::decode(invalid.as_bytes(), Default::default()).unwrap();
    {
        let req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
        let Err(Error::Diagnostic(d)) = check_assertions(req, CheckLevel::Full) else { panic!() };
        assert_eq!(d.code.as_str(), "E16-4");
        assert!(d.loc.is_some());
    }
}

const LEVELS: [CheckLevel; 4] =
    [CheckLevel::Full, CheckLevel::Depth(0), CheckLevel::Depth(1), CheckLevel::Auto];

fn one_top(doc: &laylark_evidence::CheckReport) -> &Value {
    &doc.fields()["tops"].as_array().unwrap()[0]
}

#[test]
fn waiver_competitors_use_effective_areas_and_boundary_marks() {
    for (name, hits) in [
        ("reflection-quota", &[false, false][..]),
        ("boundary-quota", &[false, false, false, true]),
        ("enclosure-quota", &[false][..]),
    ] {
        let (e, gds) = fixture(name);
        for level in LEVELS {
            let r = check_assertions(
                Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() },
                level,
            )
            .unwrap();
            let top = one_top(&r);
            let audits = top.get("waivers").unwrap().as_array().unwrap();
            assert_eq!(audits.len(), hits.len());
            for (w, &unused) in audits.iter().zip(hits) {
                assert_eq!(w.get("unused"), Some(&Value::Bool(unused)))
            }
            if name == "reflection-quota" {
                let rows = top.get("instances").unwrap().as_array().unwrap();
                assert_eq!(rows[1].get("status").unwrap().as_str(), Some("unchecked"));
                assert_eq!(audits[0].get("suppressed_count").unwrap().as_u64(), Some(0));
                assert_eq!(audits[1].get("suppressed_count").unwrap().as_u64(), Some(1));
            }
        }
    }
}

#[test]
fn null_connectivity_preserves_waiver_audits() {
    for name in ["no-rules", "waiver-element", "z10-ambiguous"] {
        let (e, gds) = fixture(name);
        let json = String::from_utf8(e.encode()).unwrap();
        let edited =
            json.replace(r#""connectivity_md5":"not_provided""#, r#""connectivity_md5":null"#);
        assert_ne!(edited, json);
        let alternate = CheckEvidence::decode(edited.as_bytes(), Default::default()).unwrap();
        for level in LEVELS {
            let check = |evidence| {
                check_assertions(
                    Request { evidence, gds: &gds, root: "root:0", limits: Limits::default() },
                    level,
                )
                .unwrap()
            };
            let (a, b) = (check(&e), check(&alternate));
            assert_eq!(
                one_top(&b).get("inputs_md5").unwrap().get("connectivity").unwrap().as_str(),
                Some("not_provided")
            );
            for k in ["summary", "instances", "waivers", "unused_waivers"] {
                assert_eq!(one_top(&a).get(k), one_top(&b).get(k))
            }
        }
    }
}

#[test]
fn malformed_targets_are_located_not_unused() {
    let (e, gds) = fixture("waiver-element");
    let original = String::from_utf8(e.encode()).unwrap();
    for invalid in
        ["bad target", "pkg@::LEAF:x", "workspace/top.lyk::TOP:x", "TOP:", "A.B.C:x", "a/b"]
    {
        let changed = original.replace("LEAF:inner", invalid);
        let evidence = CheckEvidence::decode(changed.as_bytes(), Default::default()).unwrap();
        let req =
            Request { evidence: &evidence, gds: &gds, root: "root:0", limits: Limits::default() };
        let Err(Error::Diagnostic(d)) = check_assertions(req, CheckLevel::Depth(0)) else {
            panic!("{invalid}")
        };
        assert_eq!(d.code.as_str(), "E16-4");
        assert!(d.loc.is_some());
    }
}

#[test]
fn incoming_file_hash_survives_decoding_and_cache_roundtrip() {
    let (e, gds) = fixture("dict-order");
    let canonical = e.encode();
    let mut spaced = b"  \n".to_vec();
    spaced.extend(&canonical);
    spaced.extend(b"\t");
    let decode =
        |bytes: &[u8]| OfflineRequest::decode(bytes, &gds, "root:0", Limits::default()).unwrap();
    let (a, b) = (decode(&canonical), decode(&spaced));
    assert_eq!(a.evidence().fields(), b.evidence().fields());
    let mut raw = laylark_evidence::Md5State::new().unwrap();
    raw.update(&spaced).unwrap();
    let mut expected = String::new();
    raw.finish().unwrap().write_hex(&mut expected).unwrap();
    for level in LEVELS {
        let k = a.cache_key(level, b"", b"", b"").unwrap();
        let other = b.cache_key(level, b"", b"", b"").unwrap();
        assert_ne!(k, other);
        let report = b.check_with(level, None).unwrap();
        let input = |r: &laylark_evidence::CheckReport| {
            one_top(r)
                .get("inputs_md5")
                .unwrap()
                .get("check_evidence")
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(input(&report), expected);
        assert_eq!(input(&b.check_all(level, None).unwrap()), expected);
        assert_ne!(input(&a.check_with(level, None).unwrap()), expected);
        assert!(store_report(&k, &report).is_err());
        let (fresh, entry) = other.evaluate(None).unwrap();
        let bytes = entry.unwrap();
        assert_eq!(fresh.encode(), report.encode());
        assert!(restore_report(&k, &bytes).unwrap().is_none());
        assert_eq!(restore_report(&other, &bytes).unwrap().unwrap().encode(), report.encode());
        assert_eq!(other.evaluate_with_incomplete(None).unwrap(), (fresh, Some(bytes)));
    }
}

#[test]
fn cache_cannot_launder_another_invocations_budget() {
    let (e, gds) = fixture("dict-order");
    let r = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    let doc = check_assertions(r, CheckLevel::Full).unwrap();
    let key = cache_key(&r, CheckLevel::Full, b"", b"", b"").unwrap();
    let valid = store_report(&key, &doc).unwrap();
    let mut tiny = r;
    tiny.limits.geometry.work = 0;
    let zero = cache_key(&tiny, CheckLevel::Full, b"", b"", b"").unwrap();
    assert!(matches!(check_assertions(tiny, CheckLevel::Full), Err(Error::Limit(_))));
    assert!(matches!(store_report(&zero, &doc), Err(Error::Limit(_))));
    assert!(matches!(zero.evaluate(None), Err(Error::Limit(_))));
    assert!(restore_report(&zero, &valid).unwrap().is_none());
    let mut transplanted = valid.clone();
    transplanted[..16].copy_from_slice(&zero.digest().bytes());
    assert!(matches!(restore_report(&zero, &transplanted), Err(Error::Limit(_))));
    tiny = r;
    tiny.limits.occurrences = 0;
    let no_occ = cache_key(&tiny, CheckLevel::Full, b"", b"", b"").unwrap();
    assert!(matches!(store_report(&no_occ, &doc), Err(Error::Limit(_))));
}

#[test]
fn ring_sources_charge_peak_before_deduplication() {
    // Eight retained device operands plus the ring (9 * 576 = 5,184 bytes)
    // held live during nested orthogonal rect_sweep geometry (4,736 bytes)
    // need 9,920 bytes; four device operands (depth 2) peak 4 * 576 bytes lower.
    check_ring_peak(2, &[7_615], 7_616);
    check_ring_peak(3, &[8_768, 9_919], 9_920);
    check_ring_peak(10, &[16_384], 1 << 20);
}

fn check_ring_peak(depth: usize, denied: &[u64], admitted: u64) {
    let row =
        include_str!("scope.txt").lines().find(|s| s.starts_with("ring-selection\t")).unwrap();
    let v: Vec<_> = row.split('\t').collect();
    let gds: Vec<_> = (0..v[2].len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&v[2][i..i + 2], 16).unwrap())
        .collect();
    let mut fields =
        CheckEvidence::decode(v[3].as_bytes(), Default::default()).unwrap().into_fields();
    let Value::Array(gens) = fields.get_mut("generations").unwrap() else { unreachable!() };
    let Value::Object(top) = &mut gens[0] else { unreachable!() };
    let Some(Value::Array(rows)) = top.get_mut("assertions") else { unreachable!() };
    let Value::Object(row) = &mut rows[0] else { unreachable!() };
    let Some(Value::Object(params)) = row.get_mut("params") else { unreachable!() };
    let mut operand = params.remove("devices").unwrap();
    for _ in 0..depth {
        let op = Value::Object(
            [
                ("kind".into(), "device".into()),
                ("op".into(), "|".into()),
                ("args".into(), Value::Array(vec![operand.clone(), operand])),
            ]
            .into(),
        );
        operand = Value::Object([("selection".into(), op)].into());
    }
    params.insert("devices".into(), operand);
    let evidence = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    let mut req = Request { evidence: &evidence, gds: &gds, root: v[1], limits: Limits::default() };
    req.limits.geometry.scratch_bytes = admitted;
    let full = check_assertions(req, CheckLevel::Full).unwrap();
    assert_eq!(one_top(&full).get("instances").unwrap().as_array().unwrap().len(), 1);
    for &bytes in denied {
        req.limits.geometry.scratch_bytes = bytes;
        let err = check_assertions(req, CheckLevel::Full).unwrap_err();
        // The shared scratch cap can be reached by either a source reservation
        // or the nested geometry operation while earlier operands are still live.
        assert!(
            matches!(err.limit_id(), Some("limit:check-memory" | "limit:geometry-scratch")),
            "{err:?}"
        );
    }
}

#[test]
fn scope_contacts_and_relevant_layers() {
    let mut records = String::new();
    for line in include_str!("scope.txt").lines() {
        let v = line.split('\t').collect::<Vec<_>>();
        let name = v[0];
        let gds = (0..v[2].len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&v[2][i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let raw = format!("{}\n", v[3]);
        let req = OfflineRequest::decode(raw.as_bytes(), &gds, v[1], Limits::default()).unwrap();
        for (level, expected) in LEVELS.into_iter().zip(&v[4..]) {
            let doc = req.check_with(level, None).unwrap();
            let top = one_top(&doc);
            let mut hash = String::new();
            doc.md5().unwrap().write_hex(&mut hash).unwrap();
            records.push_str(&format!("{name} {level:?} {hash}\n"));
            if name.starts_with("composite-") {
                let rows = top.get("instances").unwrap().as_array().unwrap();
                let audits = top.get("waivers").unwrap().as_array().unwrap();
                let uncertain = level == CheckLevel::Depth(0)
                    && matches!(name, "composite-inside" | "composite-unknown");
                let want = if uncertain { "unchecked" } else { "waived" };
                for (row, waiver) in [(1, 0), (3, 2)] {
                    let state = rows[row].get("status").unwrap().as_str().unwrap();
                    let suppressed =
                        audits[waiver].get("suppressed_count").unwrap().as_u64().unwrap();
                    assert_eq!(state, want, "{name} {level:?} row {row}");
                    assert_eq!(
                        suppressed,
                        u64::from(!uncertain),
                        "{name} {level:?} waiver {waiver}"
                    );
                }
            }
            if name.starts_with("ring-window-") {
                let row = &top.get("instances").unwrap().as_array().unwrap()[0];
                let scope = row.get("unchecked_scope").unwrap();
                let sources = scope.get("sources").unwrap().as_array().unwrap();
                let lines: Vec<_> = sources
                    .iter()
                    .map(|s| s.get("loc").unwrap().get("line").unwrap().as_u64().unwrap())
                    .collect();
                let expected_lines: &[u64] = if name.starts_with("ring-window-box-")
                    || name.starts_with("ring-window-empty-")
                {
                    &[12]
                } else if name == "ring-window-exact-selection" {
                    &[13]
                } else if name == "ring-window-network-bridge" {
                    &[13, 14]
                } else {
                    &[12, 13]
                };
                assert_eq!(lines, expected_lines, "{name} {level:?}");
            }
            if name.starts_with("project-") || name.starts_with("net-") {
                let rows = top.get("instances").unwrap().as_array().unwrap();
                let audits = top.get("waivers").unwrap().as_array().unwrap();
                let status = rows[1].get("status").unwrap().as_str().unwrap();
                let n = audits.last().unwrap().get("suppressed_count").unwrap().as_u64().unwrap();
                let expected_pair = match name {
                    "net-window" | "project-outside" | "project-disjoint" => ("waived", 1),
                    "net-overlap" | "project-unknown" => ("unchecked", 0),
                    _ if level == CheckLevel::Depth(0) => ("unchecked", 0),
                    _ => ("violation", 1),
                };
                assert_eq!((status, n), expected_pair, "{name} {level:?}");
            }
            assert_eq!(hash, *expected, "{name} {level:?}");
            if name == "window-1" {
                // Issue 5. The isolated contact must still contest the quota.
                let rows = top.get("instances").unwrap().as_array().unwrap();
                assert_eq!(rows[1].get("status").unwrap().as_str(), Some("unchecked"));
                let audit = &top.get("waivers").unwrap().as_array().unwrap()[0];
                assert_eq!(audit.get("suppressed_count").unwrap().as_u64(), Some(0));
            }
        }
    }
    laylark_testkit::record_equal!("scope.txt", records.as_bytes()).unwrap();
}

#[test]
fn external_binding_identity_requires_a_provider() {
    let (e, gds) = fixture("h04-devmap");
    let mut bytes = e.encode();
    bytes.push(b' ');
    let offline = OfflineRequest::decode(&bytes, &gds, "root:0", Limits::default()).unwrap();
    let provider = Pair::from_snapshot(offline.evidence());
    let unbound = offline.check_with(CheckLevel::Full, None).unwrap();
    let bound = offline.cache_key(CheckLevel::Full, b"", b"", b"pair").unwrap();
    let bare = offline.cache_key(CheckLevel::Full, b"", b"", b"").unwrap();
    assert!(store_report(&bound, &unbound).is_err());
    assert!(bound.evaluate(None).is_err());
    assert!(bare.evaluate(Some(&provider)).is_err());
    for failure in [
        bound.evaluate_with_incomplete(None).unwrap_err(),
        bare.evaluate_with_incomplete(Some(&provider)).unwrap_err(),
    ] {
        assert!(matches!(
            failure.error,
            Error::InvalidEvidence("cache binding identity and provider must be supplied together")
        ));
        assert!(failure.report.is_none());
    }
    assert_eq!(provider.reads.get(), 0);
    let (doc, entry) = bound.evaluate(Some(&provider)).unwrap();
    assert_eq!(doc.encode(), unbound.encode());
    assert!(store_report(&bound, &doc).is_err());
    let bytes = entry.unwrap();
    assert_eq!(restore_report(&bound, &bytes).unwrap().unwrap().encode(), doc.encode());
    assert!(restore_report(&bare, &bytes).unwrap().is_none());
    let reads = provider.reads.replace(0);
    assert_eq!(reads, 2);
    assert_eq!(bound.evaluate_with_incomplete(Some(&provider)).unwrap(), (doc, Some(bytes)));
    assert_eq!(provider.reads.get(), reads);
    let detached = store_report(&bare, &unbound).unwrap();
    assert!(restore_report(&bound, &detached).unwrap().is_none());
}

#[test]
fn cache_miss_never_replays_bindings_on_check_or_encoding_failure() {
    let (e, gds) = fixture("h04-devmap");
    let provider = Pair::from_snapshot(&e);
    let level = CheckLevel::Full;
    let mut req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    // Find a late check abort, after both occurrences have read their bindings.
    let (mut lo, mut hi) = (0, req.limits.geometry.work);
    while hi - lo > 1 {
        req.limits.geometry.work = lo + (hi - lo) / 2;
        if check_with(req, level, Some(&provider)).is_ok() {
            hi = req.limits.geometry.work;
        } else {
            lo = req.limits.geometry.work;
        }
    }
    req.limits.geometry.work = lo;
    let key = cache_key(&req, level, b"", b"", b"pair").unwrap();
    provider.reads.set(0);
    let failed = key.evaluate_with_incomplete(Some(&provider)).unwrap_err();
    assert!(matches!(failed.error, Error::Limit(_)));
    assert!(failed.report.is_some());
    assert_eq!(provider.reads.get(), 2);

    // Escaping makes the canonical JSON larger than the work needed to
    // evaluate the check. Deny the last byte of the cache payload.
    let root = "\u{1}".repeat(1024);
    let mut fields = e.clone().into_fields();
    let Some(Value::Array(roots)) = fields.get_mut("logical_roots") else { unreachable!() };
    let Value::Object(row) = &mut roots[0] else { unreachable!() };
    row.insert("logical_root_id".into(), Value::String(root.clone()));
    let evidence = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    let mut req =
        Request { evidence: &evidence, gds: &gds, root: &root, limits: Limits::default() };
    let doc = check_with(req, level, Some(&provider)).unwrap();
    req.limits.geometry.work = doc.encode().len() as u64 - 1;
    assert_eq!(check_with_incomplete(req, level, Some(&provider)).unwrap(), doc);
    let key = cache_key(&req, level, b"", b"", b"pair").unwrap();
    assert_eq!(key.evaluate(Some(&provider)).unwrap_err().limit_id(), Some("limit:geometry-work"));
    provider.reads.set(0);
    let failed = key.evaluate_with_incomplete(Some(&provider)).unwrap_err();
    assert_eq!(failed.error.limit_id(), Some("limit:geometry-work"));
    assert!(failed.report.is_none());
    assert_eq!(provider.reads.get(), 2);
}

#[test]
fn unicode_cell_targets_use_identifier_classes() {
    let (e, gds) = fixture("waiver-element");
    let json = String::from_utf8(e.encode()).unwrap();
    for (cell, valid) in
        [("A²", false), ("A\u{301}", true), ("\u{301}A", false), ("器件.A\u{301}", true)]
    {
        let changed = json.replace("LEAF:inner", &format!("{cell}:inner"));
        let evidence = CheckEvidence::decode(changed.as_bytes(), Default::default()).unwrap();
        let req =
            Request { evidence: &evidence, gds: &gds, root: "root:0", limits: Limits::default() };
        match check_assertions(req, CheckLevel::Full) {
            Ok(doc) if valid => assert_eq!(
                one_top(&doc).get("waivers").unwrap().as_array().unwrap()[0].get("unused"),
                Some(&Value::Bool(true))
            ),
            Err(Error::Diagnostic(d)) if !valid => assert_eq!(d.code.as_str(), "E16-4"),
            _ => panic!("cell {cell:?}"),
        }
    }
}

#[test]
fn resource_abort_preserves_specific_limit_and_stage_context() {
    let (e, gds) = fixture("w08-");
    let base_req = Request { evidence: &e, gds: &gds, root: "root:0", limits: Limits::default() };
    let (ew, ew_gds) = fixture("edge-window");
    let ew_req = Request { evidence: &ew, gds: &ew_gds, root: "root:0", limits: Limits::default() };

    // 1. Occurrence limit during extraction preserves requested, limit, stage, and root.
    let occ_req = Request { limits: Limits { occurrences: 1, ..Limits::default() }, ..base_req };
    let occ_fail = check_with_incomplete(occ_req, CheckLevel::Full, None).unwrap_err();
    let occ_lim = occ_fail.error.limit_error().unwrap();
    assert_eq!(occ_lim.resource(), "limit:occurrences");
    assert_eq!(occ_lim.requested(), Some(2));
    assert_eq!(occ_lim.limit(), Some(1));
    assert_eq!(occ_lim.stage(), Some("extraction"));
    assert_eq!(occ_lim.logical_root_id(), Some("root:0"));
    let occ_doc = occ_fail.report.unwrap();
    assert_eq!(
        laylark_evidence::CheckReport::decode(&occ_doc.encode(), Default::default()).unwrap(),
        occ_doc
    );
    let occ_diag = &one_top(&occ_doc).get("diagnostics").unwrap().as_array().unwrap()[0];
    assert_eq!(occ_diag.get("code").unwrap().as_str(), Some("resource_abort"));
    let occ_extra = occ_diag.get("extra").unwrap();
    assert_eq!(occ_extra.get("resource").unwrap().as_str(), Some("limit:occurrences"));
    assert_eq!(occ_extra.get("requested").unwrap().as_u64(), Some(2));
    assert_eq!(occ_extra.get("limit").unwrap().as_u64(), Some(1));
    assert_eq!(occ_extra.get("stage").unwrap().as_str(), Some("extraction"));

    // 2. Geometry work, vertices, scratch, and number-size limits are never flattened.
    let mut work_limits = Limits::default();
    work_limits.geometry.work = 3;
    let work_fail =
        check_with_incomplete(Request { limits: work_limits, ..ew_req }, CheckLevel::Full, None)
            .unwrap_err();
    let work_lim = work_fail.error.limit_error().unwrap();
    assert_eq!(work_lim.resource(), "limit:geometry-work");
    assert_eq!(work_lim.limit(), Some(3));
    assert!(work_lim.requested().unwrap() > 3);
    assert_eq!(work_lim.stage(), Some("extraction"));
    let work_doc = work_fail.report.unwrap();
    let work_diag = &one_top(&work_doc).get("diagnostics").unwrap().as_array().unwrap()[0];
    assert_eq!(work_diag.get("code").unwrap().as_str(), Some("resource_abort"));
    assert_eq!(
        work_diag.get("extra").unwrap().get("resource").unwrap().as_str(),
        Some("limit:geometry-work")
    );

    let mut vert_limits = Limits::default();
    vert_limits.geometry.vertices = 1;
    let vert_fail =
        check_with_incomplete(Request { limits: vert_limits, ..ew_req }, CheckLevel::Full, None)
            .unwrap_err();
    assert_eq!(vert_fail.error.limit_id(), Some("limit:geometry-vertices"));
    assert_eq!(vert_fail.error.limit_error().unwrap().limit(), Some(1));
    let vert_doc = vert_fail.report.unwrap();
    assert_eq!(
        one_top(&vert_doc).get("diagnostics").unwrap().as_array().unwrap()[0]
            .get("extra")
            .unwrap()
            .get("resource")
            .unwrap()
            .as_str(),
        Some("limit:geometry-vertices")
    );

    let mut scratch_limits = Limits::default();
    scratch_limits.geometry.scratch_bytes = 32;
    let scratch_err =
        extract(Request { limits: scratch_limits, ..ew_req }).err().expect("scratch abort");
    assert!(
        matches!(scratch_err.limit_id(), Some("limit:geometry-scratch" | "limit:check-memory")),
        "{scratch_err:?}"
    );
    assert_eq!(scratch_err.limit_error().unwrap().stage(), Some("extraction"));

    let mut bits_limits = Limits::default();
    bits_limits.geometry.number_bits = 1;
    let bits_fail =
        check_with_incomplete(Request { limits: bits_limits, ..ew_req }, CheckLevel::Full, None)
            .unwrap_err();
    assert_eq!(bits_fail.error.limit_id(), Some("limit:number-size"));
    assert_eq!(bits_fail.error.limit_error().unwrap().limit(), Some(1));

    // 3. Selection-stage attribution (including child assertion name and instance path).
    let row = include_str!("scope.txt").lines().find(|s| s.starts_with("child-21\t")).unwrap();
    let cols: Vec<_> = row.split('\t').collect();
    let c21_gds: Vec<_> = (0..cols[2].len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cols[2][i..i + 2], 16).unwrap())
        .collect();
    let mut sel_fields =
        CheckEvidence::decode(cols[3].as_bytes(), Default::default()).unwrap().into_fields();
    {
        let Value::Array(gens) = sel_fields.get_mut("generations").unwrap() else { unreachable!() };
        for g in gens.iter_mut() {
            let Value::Object(o) = g else { unreachable!() };
            o.insert("assertions".into(), Value::Array(Vec::new()));
            o.insert("waivers".into(), Value::Array(Vec::new()));
        }
        let Value::Object(leaf) = &mut gens[1] else { unreachable!() };
        let loc = leaf.get("source_loc").cloned().unwrap();
        let leaf_op = Value::Object(
            [
                ("kind".into(), "geometry".into()),
                ("op".into(), "self".into()),
                (
                    "args".into(),
                    Value::Array(vec![
                        Value::Object(
                            [(
                                "layer".into(),
                                Value::Array(vec![
                                    Value::Integer("21".into()),
                                    Value::Integer("0".into()),
                                ]),
                            )]
                            .into(),
                        ),
                        Value::Null,
                    ]),
                ),
            ]
            .into(),
        );
        let mut sel = Value::Object([("selection".into(), leaf_op)].into());
        for _ in 0..3 {
            let op = Value::Object(
                [
                    ("kind".into(), "geometry".into()),
                    ("op".into(), "|".into()),
                    ("args".into(), Value::Array(vec![sel.clone(), sel])),
                ]
                .into(),
            );
            sel = Value::Object([("selection".into(), op)].into());
        }
        let assertion = Value::Object(
            [
                ("cls".into(), Value::String("count".into())),
                ("exec_seq".into(), Value::Integer("0".into())),
                ("loc".into(), loc),
                ("name".into(), Value::String("child_cnt".into())),
                (
                    "params".into(),
                    Value::Object(
                        [("expect".into(), Value::Integer("1".into())), ("selection".into(), sel)]
                            .into(),
                    ),
                ),
            ]
            .into(),
        );
        leaf.insert("assertions".into(), Value::Array(vec![assertion]));
    }
    let sel_ev = CheckEvidence::from_fields(sel_fields, Default::default()).unwrap();
    let (mut lo, mut hi) = (0u64, 100_000u64);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let mut l = Limits::default();
        l.geometry.work = mid;
        if check_with(
            Request { evidence: &sel_ev, gds: &c21_gds, root: "root:0", limits: l },
            CheckLevel::Depth(0),
            None,
        )
        .is_ok()
        {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut sel_limits = Limits::default();
    sel_limits.geometry.work = hi + 200;
    let sel_req = Request { evidence: &sel_ev, gds: &c21_gds, root: "root:0", limits: sel_limits };
    let sel_fail = check_with_incomplete(sel_req, CheckLevel::Full, None).unwrap_err();
    let sel_lim = sel_fail.error.limit_error().unwrap();
    assert_eq!(sel_lim.resource(), "limit:geometry-work");
    assert_eq!(sel_lim.stage(), Some("selection"));
    assert_eq!(sel_lim.logical_root_id(), Some("root:0"));
    assert_eq!(sel_lim.assertion_class(), Some("count"));
    assert_eq!(sel_lim.assertion_name(), Some("child_cnt"));
    assert_eq!(sel_lim.instance_path(), Some("leaf#0"));
    let sel_doc = sel_fail.report.unwrap();
    assert_eq!(
        laylark_evidence::CheckReport::decode(&sel_doc.encode(), Default::default()).unwrap(),
        sel_doc
    );
    let sel_diag = &one_top(&sel_doc).get("diagnostics").unwrap().as_array().unwrap()[0];
    assert_eq!(sel_diag.get("code").unwrap().as_str(), Some("resource_abort"));
    let sel_extra = sel_diag.get("extra").unwrap();
    assert_eq!(sel_extra.get("stage").unwrap().as_str(), Some("selection"));
    assert_eq!(sel_extra.get("assertion_class").unwrap().as_str(), Some("count"));
    assert_eq!(sel_extra.get("assertion_name").unwrap().as_str(), Some("child_cnt"));
    assert_eq!(sel_extra.get("instance_path").unwrap().as_str(), Some("leaf#0"));

    // 4. Assertion-stage attribution on raw-layer width measurement (edge-window).
    let mut empty_fields = ew.clone().into_fields();
    if let Some(Value::Array(gens)) = empty_fields.get_mut("generations") {
        for g in gens {
            if let Value::Object(o) = g {
                o.insert("assertions".into(), Value::Array(Vec::new()));
                o.insert("waivers".into(), Value::Array(Vec::new()));
            }
        }
    }
    let empty_ev = CheckEvidence::from_fields(empty_fields, Default::default()).unwrap();
    let (mut lo, mut hi) = (0u64, 100_000u64);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let mut l = Limits::default();
        l.geometry.work = mid;
        if evaluate_assertions(
            Request { evidence: &empty_ev, gds: &ew_gds, root: "root:0", limits: l },
            CheckLevel::Full,
            None,
        )
        .is_ok()
        {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut assert_limits = Limits::default();
    assert_limits.geometry.work = hi + 80;
    let assert_fail = check_with_incomplete(
        Request { evidence: &ew, gds: &ew_gds, root: "root:0", limits: assert_limits },
        CheckLevel::Full,
        None,
    )
    .unwrap_err();
    let assert_lim = assert_fail.error.limit_error().unwrap();
    assert_eq!(assert_lim.resource(), "limit:geometry-work");
    assert_eq!(assert_lim.stage(), Some("assertion"));
    assert_eq!(assert_lim.logical_root_id(), Some("root:0"));
    assert!(assert_lim.assertion_class().is_some(), "{assert_lim:?}");
}

#[test]
fn occurrence_path_decodes_logical_name_bytes_and_preserves_deep_leaf() {
    let row = include_str!("scope.txt").lines().find(|s| s.starts_with("child-21\t")).unwrap();
    let cols: Vec<_> = row.split('\t').collect();
    let c21_gds: Vec<_> = (0..cols[2].len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cols[2][i..i + 2], 16).unwrap())
        .collect();
    let c21 = CheckEvidence::decode(cols[3].as_bytes(), Default::default()).unwrap();
    let build_heavy_count_assertion = |loc: Value| {
        let leaf_op = Value::Object(
            [
                ("kind".into(), "geometry".into()),
                ("op".into(), "self".into()),
                (
                    "args".into(),
                    Value::Array(vec![
                        Value::Object(
                            [(
                                "layer".into(),
                                Value::Array(vec![
                                    Value::Integer("21".into()),
                                    Value::Integer("0".into()),
                                ]),
                            )]
                            .into(),
                        ),
                        Value::Null,
                    ]),
                ),
            ]
            .into(),
        );
        let mut sel = Value::Object([("selection".into(), leaf_op)].into());
        for _ in 0..4 {
            let op = Value::Object(
                [
                    ("kind".into(), "geometry".into()),
                    ("op".into(), "|".into()),
                    ("args".into(), Value::Array(vec![sel.clone(), sel])),
                ]
                .into(),
            );
            sel = Value::Object([("selection".into(), op)].into());
        }
        Value::Object(
            [
                ("cls".into(), Value::String("count".into())),
                ("exec_seq".into(), Value::Integer("0".into())),
                ("loc".into(), loc),
                ("name".into(), Value::String("leaf_cnt".into())),
                (
                    "params".into(),
                    Value::Object(
                        [("expect".into(), Value::Integer("1".into())), ("selection".into(), sel)]
                            .into(),
                    ),
                ),
            ]
            .into(),
        )
    };

    // 1. `logical_name` (`bytes` object) differs from `final_strname` and requires `/` escaping.
    let mut fields = c21.clone().into_fields();
    if let Some(Value::Array(gens)) = fields.get_mut("generations") {
        for g in gens.iter_mut() {
            if let Value::Object(o) = g {
                o.insert("assertions".into(), Value::Array(Vec::new()));
                o.insert("waivers".into(), Value::Array(Vec::new()));
            }
        }
        if let Some(Value::Object(leaf)) = gens.get_mut(1) {
            assert_ne!(
                leaf.get("final_strname").and_then(|v| v.get("utf8")).and_then(Value::as_str),
                Some("LogicalChild/Unit")
            );
            leaf.insert(
                "logical_name".into(),
                Value::Object([("utf8".into(), Value::String("LogicalChild/Unit".into()))].into()),
            );
            let loc = leaf.get("source_loc").cloned().unwrap();
            leaf.insert("assertions".into(), Value::Array(vec![build_heavy_count_assertion(loc)]));
        }
    }
    let ev = CheckEvidence::from_fields(fields, Default::default()).unwrap();
    let (mut lo, mut hi) = (0u64, 100_000u64);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let mut l = Limits::default();
        l.geometry.work = mid;
        if check_with(
            Request { evidence: &ev, gds: &c21_gds, root: "root:0", limits: l },
            CheckLevel::Depth(0),
            None,
        )
        .is_ok()
        {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut lims = Limits::default();
    lims.geometry.work = hi + 200;
    let fail = check_with_incomplete(
        Request { evidence: &ev, gds: &c21_gds, root: "root:0", limits: lims },
        CheckLevel::Full,
        None,
    )
    .unwrap_err();
    let lim = fail.error.limit_error().unwrap();
    assert_eq!(lim.instance_path(), Some(r"LogicalChild\/Unit#0"));
    let doc = fail.report.unwrap();
    let diag = &one_top(&doc).get("diagnostics").unwrap().as_array().unwrap()[0];
    assert_eq!(
        diag.get("extra").unwrap().get("instance_path").unwrap().as_str(),
        Some(r"LogicalChild\/Unit#0")
    );

    // 2. Verify `Context::located` resource errors pass through `tag_assert` (`mixed-child`).
    {
        let (mc, mc_gds) = fixture("mixed-child");
        let (mut lo, mut hi) = (0u64, 100_000u64);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            let mut l = Limits::default();
            l.geometry.work = mid;
            match evaluate_assertions(
                Request { evidence: &mc, gds: &mc_gds, root: "root:0", limits: l },
                CheckLevel::Full,
                None,
            ) {
                Err(Error::Diagnostic(_)) => hi = mid,
                Err(Error::Limit(_)) => lo = mid,
                other => panic!("unexpected result: {other:?}"),
            }
        }
        // `lo` is the exact highest work budget that still fails with `Error::Limit` inside
        // `Context::located` (just before `Err(Error::Diagnostic(E16-2))` completes).
        let mut located_limits = Limits::default();
        located_limits.geometry.work = lo;
        let located_err = evaluate_assertions(
            Request { evidence: &mc, gds: &mc_gds, root: "root:0", limits: located_limits },
            CheckLevel::Full,
            None,
        )
        .unwrap_err();
        let located_lim = located_err.limit_error().unwrap();
        assert_eq!(located_lim.stage(), Some("assertion"));
        assert_eq!(located_lim.logical_root_id(), Some("root:0"));
        assert!(located_lim.assertion_class().is_some(), "{located_lim:?}");
        assert!(located_lim.instance_path().is_some(), "{located_lim:?}");
    }
}
