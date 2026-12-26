//! Development-only input and output bridge for differential.py.
//! The Rust side still runs exclusively against MemHost.
use laylark_diag::{Kind, VPath};
use laylark_eval::{
    ArgumentValue as Arg, Config, EvalError, Event, GenerateOptions, SingleCell, evaluate,
};
use laylark_host::{MemHost, RootKind};
use laylark_testkit::{read_text, record_equal};

fn decode(s: &str) -> Vec<u8> {
    s.as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

// Language and generation suites. Python is never run by a pure crate or its tests.
#[test]
#[ignore = "run python -I -B tests/differential.py from the crate"]
fn compare_oracle() -> std::io::Result<()> {
    use std::fmt::Write;
    let data = read_text("impl/crates/laylark-eval/.oracle-input");
    let mut out = String::new();
    for line in data.lines() {
        let mut fields = line.split('\t');
        let mut host = MemHost::new();
        let root = host.add_root(RootKind::Workspace, "work");
        let path = |name| VPath::new(root, name).unwrap();
        let input = fields.next().unwrap();
        let (file, entry) = input
            .trim_start_matches('!')
            .split_once('|')
            .unwrap_or((input.trim_start_matches('!'), ""));
        let mut cfg = Config::new(path(file));
        for file in fields {
            let (name, body) = file.split_once(':').unwrap();
            host.insert_file(&path(name), decode(body)).unwrap();
        }
        let mut gds = None;
        let outcome = if input.starts_with('!') {
            let mut options = GenerateOptions::default();
            match entry {
                arg if arg.starts_with("#cell:") => {
                    let parts: Vec<_> = arg.split(':').collect();
                    let parse = |s: &str| {
                        s.parse::<i64>()
                            .map_or_else(|_| Arg::String(s.into()), |n| Arg::Int(n.into()))
                    };
                    options.single_cell = Some(SingleCell {
                        libname: None,
                        units: None,
                        gds_header: None,
                        netlists: None,
                        cell: parts[1].into(),
                        root: "workspace".into(),
                        file: "top.lyk".into(),
                        name: None,
                        netlist_binding: None,
                        tech: laylark_eval::Tech {
                            root: "workspace".into(),
                            file: "top.lyk".into(),
                            class: parts[2].into(),
                        },
                        dbu: laylark_num::Num::ratio(1, 1000).unwrap(),
                        grid: laylark_num::Num::ratio(5, 1000).unwrap(),
                        args: parts[3].split_terminator(',').map(parse).collect(),
                        kwargs: parts[4]
                            .split_terminator(',')
                            .map(|p| {
                                let (k, v) = p.split_once('=').unwrap();
                                (k.into(), parse(v))
                            })
                            .collect(),
                    });
                }
                arg if arg.starts_with("#gds:") => {
                    options.gds_search_paths = arg[5..].split(',').map(path).collect()
                }
                "#single" => {
                    options.single_cell = Some(SingleCell {
                        libname: None,
                        units: None,
                        gds_header: None,
                        netlists: None,
                        cell: "TOP".into(),
                        root: "workspace".into(),
                        file: "top.lyk".into(),
                        name: None,
                        netlist_binding: None,
                        tech: laylark_eval::Tech {
                            root: "workspace".into(),
                            file: "top.lyk".into(),
                            class: "Process".into(),
                        },
                        dbu: laylark_num::Num::ratio(1, 1000).unwrap(),
                        grid: laylark_num::Num::ratio(5, 1000).unwrap(),
                        args: vec![Arg::Int(1.into()), Arg::Num(1.into()), Arg::Num(1.into())],
                        kwargs: vec![
                            ("w".into(), Arg::Num(1.into())),
                            ("nf".into(), Arg::Int(1.into())),
                        ],
                    })
                }
                "" | "#print" | "#loc" | "#flatten" => (),
                name => cfg.entry_name = Some(name.into()),
            }
            if options.single_cell.is_some() {
                cfg.entry_root.clear();
                cfg.entry_file.clear();
            }
            laylark_eval::generate(&host, &cfg, &options).map(|g| {
                if entry == "#flatten" {
                    let seq: Vec<_> =
                        g.placements[0].iter().map(|p| (p.place_seq, p.flatten_copy)).collect();
                    assert_eq!(seq, [(0, Some(0)), (0, Some(1)), (1, None)]);
                }
                if entry != "#print" {
                    gds = Some(g.gds);
                }
                g.evaluation
            })
        } else {
            evaluate(&host, &cfg)
        };
        match outcome {
            Ok(result) => {
                out.push_str("ok");
                for event in result.events {
                    if let Event::Print(text) = event {
                        out.push(' ');
                        for b in text.bytes() {
                            write!(&mut out, "{b:02x}").unwrap();
                        }
                    }
                }
                for warning in &result.warnings {
                    if warning.code.as_str() != "warning:int-from-num" {
                        continue;
                    }
                    let laylark_diag::Value::Exact(x) = &warning.extra[0].1 else {
                        panic!("missing warning value")
                    };
                    write!(&mut out, " !{}", x.text).unwrap();
                }
                if let Some(bytes) = gds {
                    out.push_str(" gds=");
                    for b in bytes {
                        write!(&mut out, "{b:02x}").unwrap();
                    }
                }
            }
            Err(EvalError::Diagnostic(d)) if d.kind == Kind::ResourceAbort => out.push_str("abort"),
            Err(EvalError::Diagnostic(d)) => {
                out.push_str(d.code.as_str());
                if entry == "#loc" {
                    let Some(laylark_diag::Loc::Text(loc)) = &d.loc else {
                        panic!("missing netlist location")
                    };
                    write!(&mut out, "@{}", loc.start.line).unwrap();
                }
            }
            Err(EvalError::NotImplemented(reason)) => write!(&mut out, "NI {reason}").unwrap(),
            Err(other) => panic!("oracle failure {other:?}"),
        }
        out.push('\n');
    }
    record_equal!("oracle", out.as_bytes())
}
