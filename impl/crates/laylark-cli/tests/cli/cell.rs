use super::{Case, delivery::configured_view, fs};

const SOURCE: &str = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=BaseTech,name="chip")
def chip(k=1, x=1):
    place(box((0,0),(k,x)), layer=layer(1,0))
def ordinary():
    pass
"#;
const SELECT: [&str; 4] =
    ["--cell=src/c.lyk:chip", "--tech=src/c.lyk:T", "--dbu=1nm", "--grid=0.001um"];

fn project() -> Case {
    let c = Case::new();
    fs::create_dir(c.0.join("src")).unwrap();
    fs::write(c.0.join("src/c.lyk"), SOURCE).unwrap();
    c
}

#[test]
fn single_cell_runs_without_an_entry_or_generated_module() {
    let c = project();
    let args = [
        &SELECT[..],
        &["--args=[2]", "--kwargs={\"x\":3.125,\"name\":\"chosen\"}", "--libname=demo"],
    ]
    .concat();
    c.run(&[&["build"][..], &args, &["--out-dir=out", "--record=sidecar", "--check"]].concat(), 0);
    let m = fs::read_to_string(c.0.join("out/structure-manifest.json")).unwrap();
    assert!(m.contains("chosen") && m.contains("3.125"));
    assert_eq!(fs::read_dir(c.0.join("src")).unwrap().count(), 1);
    configured_view(&c, &args);
    c.run(&[&["build"][..], &args, &["--out=src/out.gds", "--force"]].concat(), 4);
}

#[test]
fn mounted_technology_and_configured_locators() {
    let c = project();
    fs::create_dir(c.0.join("pdk")).unwrap();
    fs::write(c.0.join("pdk/t.lyk"), SOURCE).unwrap();
    let args = [
        "--cell=src/c.lyk:chip",
        "--mount=pdk=pdk",
        "--tech=@pdk/t.lyk:T",
        "--dbu=.001",
        "--grid=1nm",
    ];
    c.run(&[&["build"][..], &args].concat(), 0);
    configured_view(&c, &args);
    let base = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"lib":{"path":"src"},"fab":{"path":"pdk"}}}"#;
    fs::write(c.0.join("assembly"), base).unwrap();
    c.run(
        &[
            "build",
            "--config=assembly",
            "--cell=lib:c.lyk:chip",
            "--mount=extra=pdk",
            "--tech=@extra/t.lyk:T",
            "--dbu=1nm",
            "--grid=.001",
        ],
        0,
    );
    let flags = [
        "--config=assembly",
        "--cell=lib:c.lyk:chip",
        "--tech=fab:t.lyk:T",
        "--dbu=1nm",
        "--grid=.001",
    ];
    c.run(&[&["build"][..], &flags, &["--out=generated.gds"]].concat(), 0);
    configured_view(&c, &flags);
    let cell = r#""single_cell":{"root":"lib","file":"c.lyk","cell":"chip","tech":{"root":"fab","file":"t.lyk","class":"T"},"dbu":{"num":"1","den":"1000","text":"0.001"},"grid":{"num":"1","den":"1000","text":"0.001"}}"#;
    fs::write(c.0.join("assembly"), format!("{},{cell}}}", &base[..base.len() - 1])).unwrap();
    c.run(&["build", "--config=assembly", "--record=record", "--out=direct.gds"], 0);
    assert_eq!(
        fs::read(c.0.join("generated.gds")).unwrap(),
        fs::read(c.0.join("direct.gds")).unwrap()
    );
    c.run(&[&["build"][..], &flags].concat(), 4);
}

#[test]
fn usage_and_evaluation_errors_are_distinct() {
    let c = project();
    for command in ["build", "view"] {
        for flag in [
            "--args={}",
            "--kwargs=[]",
            "--args=[1,]",
            "--entry=x",
            "src/c.lyk",
            "--grid=2nm",
            "--tech=x",
        ] {
            c.run(&[&[command][..], &SELECT, &[flag]].concat(), 4);
        }
        for (i, bad) in
            [(0, "--cell=old@1:chip"), (1, "--tech=old@1:T"), (2, "--dbu=-1"), (3, "--grid=0")]
        {
            let mut opts = SELECT;
            opts[i] = bad;
            c.run(&[&[command][..], &opts].concat(), 4);
        }
        for (target, code) in
            [("--cell=src/c.lyk:ordinary", "E5-5"), ("--cell=src/c.lyk:missing", "E4-2")]
        {
            let mut flags = SELECT;
            flags[0] = target;
            let (_, err) = c.run(&[&[command][..], &flags].concat(), 1);
            assert!(err.contains(code), "{err}");
        }
    }
}

#[test]
fn mounted_only_selection_grants_no_implicit_working_directory() {
    let c = project();
    fs::create_dir(c.0.join("pdk")).unwrap();
    fs::write(c.0.join("pdk/t.lyk"), SOURCE.replace("class T(", "class Fab(")).unwrap();
    let args = [
        "build",
        "--cell=@lib/c.lyk:chip",
        "--mount=lib=src",
        "--tech=@fab/t.lyk:Fab",
        "--mount=fab=pdk",
        "--dbu=1nm",
        "--grid=1nm",
    ];
    for output in ["--out-dir=out", "--out=direct.gds", "--record=record"] {
        c.run(&[&args[..], &[output]].concat(), 0);
    }
    assert_eq!(
        fs::read(c.0.join("direct.gds")).unwrap(),
        fs::read(c.0.join("out/layout.gds")).unwrap()
    );
    assert!(fs::read(c.0.join("record")).unwrap().starts_with(b"LLRC"));
    let report = fs::read_to_string(c.0.join("out/eval-report.json")).unwrap();
    assert!(!report.contains(r#""workspace""#));
    for output in ["--out-dir=src/out", "--out=pdk/generated.gds", "--record=src/record"] {
        c.run(&[&args[..], &[output, "--force"]].concat(), 4);
    }
    assert_eq!(fs::read_dir(c.0.join("src")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(c.0.join("pdk")).unwrap().count(), 1);
}
