use laylark_check::*;
use laylark_evidence::CheckEvidence;
use laylark_testkit::record_equal;

fn fixture(row: &str) -> Vec<&str> {
    row.split('\t').collect()
}
fn input(v: &[&str]) -> (CheckEvidence, Vec<u8>) {
    let gds = (0..v[2].len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&v[2][i..i + 2], 16).unwrap())
        .collect();
    let e = CheckEvidence::decode(v[3].as_bytes(), Default::default())
        .unwrap_or_else(|e| panic!("{} {e:?}", v[0]));
    (e, gds)
}
fn snapshot(g: &Graph) -> String {
    g.components
        .iter()
        .map(|k| {
            let b = &k.bbox;
            let bbox = [b.x0(), b.y0(), b.x1(), b.y1()]
                .map(|n| {
                    if n.is_integer() {
                        n.to_string()
                    } else {
                        format!("{}/{}", n.numerator(), n.denominator())
                    }
                })
                .join(",");
            let cond = k
                .blocks
                .iter()
                .map(|&b| g.blocks[b].conductor.to_string())
                .collect::<Vec<_>>()
                .join(",");
            format!("{bbox}:{cond}:{}", k.labels.join(","))
        })
        .collect::<Vec<_>>()
        .join(";")
}
const DATA: &str = include_str!("oracle.txt");
#[test]
fn frozen_graph_pair() {
    let mut bytes = String::new();
    for row in DATA.lines() {
        let v = fixture(row);
        let (e, gds) = input(&v);
        let got =
            extract(Request { evidence: &e, gds: &gds, root: v[1], limits: Limits::default() })
                .unwrap_or_else(|e| panic!("{} {e:?}", v[0]));
        if v[0] == "tiny-angle" {
            assert!(!got.envelope_uncertain)
        }
        if v[0] == "unknown-chip" {
            assert_eq!(got.connectivity.known.skipped_rules, [0])
        }
        for (i, g) in [&got.connectivity.known, &got.connectivity.optimistic].iter().enumerate() {
            let actual = snapshot(g);
            assert_eq!(actual, v[4 + i], "{} endpoint {i}", v[0]);
            bytes.push_str(&format!("{} {} {i} {actual}\n", v[0], v[1]));
        }
    }
    record_equal!("graph-pair.txt", bytes.as_bytes()).unwrap()
}
#[test]
fn preflight_and_limits() {
    let row = DATA.lines().find(|s| s.starts_with("corner")).unwrap();
    let v = fixture(row);
    let (e, gds) = input(&v);
    let request = |limits| Request { evidence: &e, gds: &gds, root: v[1], limits };
    let altered = row.replace("\"shape\":null", "\"shape\":[]");
    let (bad, _) = input(&fixture(&altered));
    assert!(matches!(
        extract(Request { evidence: &bad, ..request(Limits::default()) }),
        Err(Error::InvalidEvidence("empty declaration geometry"))
    ));
    assert!(matches!(
        extract(Request { gds: b"", ..request(Limits::default()) }),
        Err(Error::InvalidEvidence("GDS MD5"))
    ));
    for limits in [
        Limits { occurrences: 0, ..Limits::default() },
        Limits { gds_records: 2, ..Limits::default() },
        Limits { gds_bytes: 3, ..Limits::default() },
    ] {
        assert!(matches!(extract(request(limits)), Err(Error::Limit(_))))
    }
    let doc = check_assertions(request(Limits::default()), CheckLevel::Full).unwrap();
    assert_eq!(doc.fields()["completed"], laylark_evidence::Value::Bool(true));
}

#[test]
fn evidence_rejects_wrong_master_data() {
    for (key, old, new) in [
        ("box-stop", r#"{"den":"1","num":"4","text":"4"}"#, r#"{"den":"1","num":"3","text":"3"}"#),
        (
            "special-records",
            r#"{"den":"1","num":"4","text":"4"}"#,
            r#"{"den":"1","num":"3","text":"3"}"#,
        ),
        ("missing-type", r#","width":{"den":"1","num":"1","text":"1"}"#, ""),
        ("missing-type", r#""pathtype":null"#, r#""pathtype":0"#),
        (
            "custom-end",
            r#""pathtype":4"#,
            r#""pathtype":4,"bgnext":{"den":"1","num":"0","text":"0"}"#,
        ),
        ("h03-", r#""reflect":false"#, r#""reflect":true"#),
        ("e09-", r#""pathtype":0"#, r#""pathtype":1"#),
        (
            "area-pin",
            r#""label_pos":[{"den":"1","num":"4","text":"4"}"#,
            r#""label_pos":[{"den":"1","num":"5","text":"5"}"#,
        ),
    ] {
        let row = DATA.lines().find(|s| s.starts_with(key)).unwrap();
        let altered = row.replacen(old, new, 1);
        assert_ne!(row, altered);
        let v = fixture(&altered);
        let (e, gds) = input(&v);
        let outcome =
            extract(Request { evidence: &e, gds: &gds, root: v[1], limits: Limits::default() });
        assert!(matches!(outcome, Err(Error::InvalidEvidence(_))), "{key}");
    }
}

#[test]
fn null_bounds_cannot_override_a_declared_box() {
    use laylark_evidence::Value;
    let v = fixture(DATA.lines().find(|s| s.starts_with("area-pin")).unwrap());
    let (e, gds) = input(&v);
    let mut doc = e.into_fields();
    let Value::Array(rows) = doc.get_mut("generations").unwrap() else { panic!() };
    let Value::Object(g) = &mut rows[0] else { panic!() };
    let b = g.insert("bounds".into(), Value::Null).unwrap();
    g.insert("declared_bbox".into(), b);
    let e = CheckEvidence::from_fields(doc, Default::default()).unwrap();
    assert!(matches!(
        extract(Request { evidence: &e, gds: &gds, root: v[1], limits: Limits::default() }),
        Err(Error::InvalidEvidence("empty bounds with declared bbox"))
    ));
}

#[test]
fn missing_rules_never_prove_dangling() {
    let v = fixture(DATA.lines().find(|s| s.starts_with("absent-rules")).unwrap());
    let (e, gds) = input(&v);
    let got = extract(Request { evidence: &e, gds: &gds, root: v[1], limits: Limits::default() })
        .unwrap();
    assert!(got.connectivity.missing_rules);
    for g in [&got.connectivity.known, &got.connectivity.optimistic] {
        assert_eq!(g.attachments.len(), 2);
        assert!(g.attachments.iter().all(|a| !a.certain), "{:?}", g.attachments);
    }
}

#[test]
fn nested_translation_rounding() {
    let rows: Vec<_> = DATA.lines().filter(|s| s.starts_with("nested-")).map(fixture).collect();
    assert_eq!(rows.len(), 6);
    for v in rows {
        let (e, gds) = input(&v);
        let got =
            extract(Request { evidence: &e, gds: &gds, root: v[1], limits: Limits::default() })
                .unwrap();
        assert_eq!(snapshot(&got.connectivity.optimistic), v[5], "{}", v[0]);
        assert_eq!(got.envelope_uncertain, v[0].ends_with("-200"), "{}", v[0]);
    }
}
