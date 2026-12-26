//! Spec 14.2, 14.4, 14.5, G.7-9, H.7-9. Golden data from tests/oracle.py.
use laylark_diag::{RootId, VPath};
use laylark_evidence::Md5Digest;
use laylark_host::{MemHost, RootKind};
use laylark_netlist::{Dialect, Input, Snapshots, Target, View, parse};
use std::fmt::Write;

fn params(view: &View<'_>) -> String {
    view.parameters()
        .iter()
        .map(|p| {
            let v = match view.param(&p.name) {
                Ok(n) => n,
                Err(e) => return format!("{}={}", p.name, e.code.as_str()),
            };
            if v.is_integer() {
                format!("{}={v}", p.name)
            } else {
                format!("{}={}/{}", p.name, v.numerator(), v.denominator())
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}
fn walk(view: &View<'_>, path: &str, out: &mut String) {
    for m in &view.definition().unwrap().members {
        for e in &m.elements {
            let child = view.member(&m.name, e.index.as_ref()).unwrap();
            let suffix = e.index.as_ref().map_or_else(String::new, |i| format!("<{i}>"));
            let name = format!("{path}/{}{suffix}", m.name);
            let (kind, master) = match &m.target {
                Target::Subckt(n) => ("subckt".to_owned(), n.as_str()),
                Target::Device { kind, model } => {
                    (format!("{kind:?}").to_lowercase(), model.as_deref().unwrap_or_default())
                }
            };
            writeln!(
                out,
                "{name}|{kind}|{master}|{}|{}|{}",
                e.port_nets.join(","),
                child.count().unwrap(),
                params(&child)
            )
            .unwrap();
            if child.definition().is_some() {
                walk(&child, &name, out)
            }
        }
    }
}
#[test]
fn frozen_prototype() -> std::io::Result<()> {
    let expected = include_str!("oracle.txt").replace("\r\n", "\n");
    let mut out = String::new();
    let mut cases = 0;
    for line in expected.lines().filter(|l| l.starts_with("file|")) {
        let fields: Vec<_> = line.split('|').collect();
        let (fmt, path) = (fields[1], fields[2]);
        let d = match fmt {
            "spice" => Dialect::Spice,
            "cdl" => Dialect::Cdl,
            "spectre" => Dialect::Spectre,
            _ => panic!("bad dialect"),
        };
        let Some(bytes) = laylark_testkit::try_read_bytes(path) else {
            assert!(path.starts_with("examples/open-pdk/review/"), "missing fixture {path}");
            return Ok(());
        };
        let nl = parse(VPath::new(RootId(0), path).unwrap(), &bytes, d).unwrap();
        let globals = nl.globals.iter().cloned().collect::<Vec<_>>().join(",");
        writeln!(out, "file|{fmt}|{path}|{globals}|{}", params(&nl.root())).unwrap();
        for sub in &nl.subckts {
            let view = nl.subckt(&sub.name).unwrap();
            writeln!(out, "sub|{}|{}|{}", sub.name, sub.ports.join(","), params(&view)).unwrap();
            walk(&view, &sub.name, &mut out);
        }
        cases += 1;
    }
    assert_eq!(cases, 12);
    let mut documents = 0;
    for line in expected.lines().filter(|l| l.starts_with("doc|")) {
        let fields: Vec<_> = line.split('|').collect();
        let (fmt, path, offset, names) =
            (fields[1], fields[2], fields[3].parse::<usize>().unwrap(), fields[4]);
        let d = match fmt {
            "cdl" => Dialect::Cdl,
            "spectre" => Dialect::Spectre,
            "spice" => Dialect::Spice,
            _ => panic!("unknown dialect"),
        };
        let Some(text) = laylark_testkit::try_read_text(path) else {
            assert!(path.starts_with("docs/cases/"), "missing fixture {path}");
            return Ok(());
        };
        let body = if path.starts_with("docs/spec/") {
            text.split_once(if d == Dialect::Spice { "## G.12 " } else { "## H.12 " }).unwrap().1
        } else {
            &text
        };
        let blocks = body
            .split("```")
            .skip(1)
            .step_by(2)
            .filter_map(|s| s.strip_prefix("spice\n").or_else(|| s.strip_prefix("spectre\n")))
            .collect::<Vec<_>>();
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, "example"));
        for (i, name) in names.split(',').enumerate() {
            let block = blocks[if name == "corners.scs" { 1 } else { offset + i }];
            let text = match name {
                "ff.scs" => block.replace("section=TT", "section=FF"),
                "resolved.spi" | "resolved.cdl" => block.replace("trim=1u", "trim_top=1u"),
                _ => block.to_owned(),
            };
            host.insert_file(&root.join(name).unwrap(), text).unwrap();
        }
        let roots = [root];
        let mut input = Input::new(&roots, names.split(',').next().unwrap());
        input.dialect = Some(d);
        let opened = Snapshots::new(&host).open(input).unwrap();
        let nl = opened.single().unwrap();
        writeln!(
            out,
            "doc|{fmt}|{path}|{offset}|{names}|{}|{}",
            hex(opened.h_nl),
            params(&nl.root())
        )
        .unwrap();
        for f in opened.manifest() {
            writeln!(
                out,
                "source|{}|{}|{}",
                f.rel_path,
                f.section.as_deref().unwrap_or(""),
                hex(f.md5)
            )
            .unwrap();
        }
        if let Ok(mirror) = nl.subckt("mirror")
            && !names.starts_with("resolved.")
        {
            let err = mirror.member("XREF", None).unwrap().param("w").unwrap_err();
            writeln!(out, "mirror/XREF/w|{}", err.code.as_str()).unwrap();
        } else {
            for sub in &nl.subckts {
                let view = nl.subckt(&sub.name).unwrap();
                writeln!(out, "sub|{}|{}|{}", sub.name, sub.ports.join(","), params(&view))
                    .unwrap();
                walk(&view, &sub.name, &mut out);
            }
        }
        documents += 1;
    }
    assert_eq!(documents, 17);
    omitted(&mut out);
    entries(&expected, &mut out);
    expressions(&expected, &mut out);
    assert_eq!(out, expected);
    laylark_testkit::record_equal!("views/oracle.txt", out.as_bytes())
}

fn hex(md5: Md5Digest) -> String {
    let mut text = String::new();
    md5.write_hex(&mut text).unwrap();
    text
}

// review-r1/m11-omitted, spec 14.1.4. Read the actual scalar observations of
// support/scalars.lyk. Runtime int/num tags are the language projection's job.
fn omitted(out: &mut String) {
    let path = "conformance/review-r1/support/values.spi";
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "workspace"));
    host.insert_file(&root.join(path).unwrap(), laylark_testkit::read_bytes(path)).unwrap();
    let opened = Snapshots::new(&host).open(Input::new(&[root], path)).unwrap();
    let dialects = opened.dialects().map(Dialect::as_str).collect::<Vec<_>>().join(",");
    let indices = opened
        .read("test/mbank.indices", |nl| {
            let s = nl.subckt("test")?;
            let bank = s.definition().unwrap().members.iter().find(|m| m.name == "mbank").unwrap();
            let indices = bank
                .elements
                .iter()
                .map(|e| e.index.as_ref().unwrap().to_string())
                .collect::<Vec<_>>()
                .join(",");
            Ok((bank.loc.clone(), indices))
        })
        .unwrap();
    writeln!(out, "omitted|{path}|{dialects}|{indices}").unwrap();
    for key in ["root", "test", "m1", "m2", "mbank"] {
        let (count, values) = opened
            .read(key, |nl| {
                let view = match key {
                    "root" => nl.root(),
                    "test" => nl.subckt(key)?,
                    "mbank" => nl.subckt("test")?.member(key, Some(&0.into()))?,
                    _ => nl.subckt("test")?.member(key, None)?,
                };
                let count = if key == "root" { String::new() } else { view.count()?.to_string() };
                Ok((view.loc().clone(), (count, params(&view))))
            })
            .unwrap();
        writeln!(out, "values|{count}|{values}").unwrap();
    }
}

fn dialect(name: &str) -> Dialect {
    match name {
        "cdl" => Dialect::Cdl,
        "spice" => Dialect::Spice,
        "spectre" => Dialect::Spectre,
        _ => panic!("unknown dialect"),
    }
}

fn entries(expected: &str, out: &mut String) {
    let mut count = 0;
    for line in expected.lines().filter(|s| s.starts_with("entry|")) {
        let fields = line.split('|').collect::<Vec<_>>();
        let (entry, path, fmt) = (fields[1], fields[2], fields[3]);
        let source = laylark_testkit::read_text(entry);
        assert!(source.contains(&format!("\"path\": \"{path}\"")));
        assert_eq!(source.contains("\"format\""), !fmt.is_empty());
        if !fmt.is_empty() {
            assert!(source.contains(&format!("\"format\": \"{fmt}\"")))
        }
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, "conformance"));
        let file = format!("{}/{path}", entry.rsplit_once('/').unwrap().0);
        host.insert_file(&root.join(path).unwrap(), laylark_testkit::read_bytes(&file)).unwrap();
        let roots = [root];
        let mut input = Input::new(&roots, path);
        input.dialect = (!fmt.is_empty()).then(|| dialect(fmt));
        let opened = Snapshots::new(&host).open(input).unwrap();
        let compared = opened.dialects().map(Dialect::as_str).collect::<Vec<_>>().join(",");
        let names = opened
            .read("subckts.keys", |nl| {
                Ok((
                    nl.root().loc().clone(),
                    nl.subckts.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                ))
            })
            .unwrap();
        writeln!(out, "entry|{entry}|{path}|{fmt}|{compared}|{}", names.join(",")).unwrap();
        count += 1;
    }
    assert_eq!(count, 15);
}

fn expressions(expected: &str, out: &mut String) {
    let mut count = 0;
    for line in expected.lines().filter(|s| s.starts_with("expr\t")) {
        let fields = line.split('\t').collect::<Vec<_>>();
        let (fmt, source) = (fields[1], fields[2]);
        let nl = parse(VPath::new(RootId(0), "expr").unwrap(), source.as_bytes(), dialect(fmt))
            .unwrap_or_else(|e| panic!("{line}: {e:?}"));
        let value = match nl.root().param("x") {
            Ok(n) if n.is_integer() => n.to_string(),
            Ok(n) => format!("{}/{}", n.numerator(), n.denominator()),
            Err(e) => e.code.as_str().to_owned(),
        };
        assert_eq!(value, fields[3], "{line}");
        writeln!(out, "expr\t{fmt}\t{source}\t{value}").unwrap();
        count += 1;
    }
    assert_eq!(count, 234);
}
