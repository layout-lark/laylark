use super::{Case, fs, library};
use laylark_serve::ArgumentJson;
const SOURCE: &str = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
    m1=layer(1,0)
    metal1=m1
    via1=layer(2,0)

@cell(name="unit",tech=T)
def unit():
    place(box((0,0),(2,2)),layer=tech().m1)
    place(box((1,0),(3,2)),layer=tech().m1)
    place(text((1,1),"A&B"),layer=tech().m1)
    place(box((1,1),(2,2)),layer=tech().via1)
@cell(name="top",tech=T)
def top():
    place(unit())
    place(unit(),x=6,orient="MY")
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
fn project() -> Case {
    let c = Case::new();
    fs::write(c.0.join("main.lyk"), SOURCE).unwrap();
    fs::write(c.0.join("eval-config.json"),r#"{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"workspace","entry_file":"main.lyk","roots":{"workspace":{"path":"."}}}"#).unwrap();
    c
}
#[test]
fn render_sources_and_annotations() {
    let c = project();
    assert!(c.run(&["render", "--help"], 0).0.contains("--grid VALUE"));
    for args in [
        &["render", "main.lyk"][..],
        &["render", "eval-config.json"],
        &["--config", "eval-config.json", "render"],
        &["render", "--config=eval-config.json"],
    ] {
        let json = c
            .run(
                &[
                    args,
                    &[
                        "--json",
                        "--width",
                        "480",
                        "--height=200",
                        "--layers",
                        "metal1,2/*",
                        "--hide-layers",
                        "2",
                        "--annotate",
                        "--grid",
                        "-o",
                        "out.svg",
                    ],
                ]
                .concat(),
                0,
            )
            .0;
        assert_eq!(json.lines().count(), 1);
        ArgumentJson::parse(&json).unwrap();
        assert!(json.contains(r#""name":"m1""#) && json.contains(r#""visible":false"#), "{json}");
        let doc = fs::read_to_string(c.0.join("out.svg")).unwrap();
        for token in
            ["<svg ", "<defs>", "<clipPath", "<pattern", "<use ", "<text ", "A&amp;B", "</svg>"]
        {
            assert!(doc.contains(token), "{token}")
        }
    }
    c.run(
        &[
            "render",
            "--cell=main.lyk:unit",
            "--tech=main.lyk:T",
            "--dbu=1nm",
            "--grid=1nm",
            "--grid",
            "--labels",
            "--axes",
            "--legend",
            "--scale-bar",
            "--scale=50",
            "--pad=2um",
            "--theme=print",
            "-o",
            "out.png",
        ],
        0,
    );
    c.run(&["build", "main.lyk", "--out-dir", "out"], 0);
    let json = c
        .run(
            &[
                "render",
                "out/layout.gds",
                "--cell",
                "unit",
                "--width",
                "100",
                "--bbox",
                "0,0,3,2",
                "--json",
                "--out",
                "unit.png",
            ],
            0,
        )
        .0;
    assert!(json.contains(r#""cell":"unit""#) && json.contains(r#""height":67"#));
    c.run(&["render", "out/layout.gds", "--depth", "0", "--height", "100", "-o", "out.svg"], 0);
    assert!(!fs::read_to_string(c.0.join("out.svg")).unwrap().contains("<use "));
}
#[test]
fn render_styles_and_limits() {
    let c = project();
    fs::write(
        c.0.join("main.lyk"),
        SOURCE.replace(
            "    grid=nm",
            "    grid=nm\n    tool_config={\"viewer\":\"test.styles.json\"}",
        ),
    )
    .unwrap();
    fs::write(c.0.join("test.styles.json"),r##"{"format":"laylark-layer-styles/1","layers":[{"source":{"name":"m1"},"color":"#123456"}]}"##).unwrap();
    let json = c.run(&["render", "main.lyk", "--json", "-o", "out.svg"], 0).0;
    assert!(json.contains("#123456") && json.contains("#808080"), "{json}");
    fs::write(c.0.join("laylark.styles.json"),r##"{"format":"laylark-layer-styles/1","use":["test.styles.json"],"layers":[{"id":"name:m1","color":"#abcdef"}]}"##).unwrap();
    let json = c.run(&["render", "main.lyk", "--json", "-o", "out.svg"], 0).0;
    assert!(json.contains("#abcdef"));
    for flags in [
        &["--max-shapes", "1"][..],
        &["--scale=20", "--width=8", "--height=8"],
        &["--max-pixels=20"],
        &["--dpr=5"],
        &["--bbox=1,2,0,3"],
        &["--compression=10"],
    ] {
        c.run(&[&["render", "main.lyk", "-o", "out.svg"][..], flags].concat(), 4);
    }
    c.run(&["render", "main.lyk", "--format", "png", "-o", "."], 4);
    c.run(&["render", "main.lyk", "-o", "missing/a.png"], 4);
}
#[test]
fn render_gds_overwrite() {
    let c = Case::new();
    fs::write(c.0.join("top.gdsii"), library(68)).unwrap();
    let mut sizes = vec![];
    for level in ["none", "fast", "default", "best", "6"] {
        let json = c
            .run(
                &[
                    "--json",
                    "render",
                    "top.gdsii",
                    "--format",
                    "png",
                    "--compression",
                    level,
                    "--preset",
                    "translucent",
                    "--workers",
                    "2",
                    "--width",
                    "144",
                    "--bbox-dbu=0,0,10,10",
                    "--bg",
                    "transparent",
                    "--dpr",
                    "2",
                    "-o",
                    "out.dat",
                ],
                0,
            )
            .0;
        assert!(json.contains(r#""width":144"#));
        let data = fs::read(c.0.join("out.dat")).unwrap();
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&data[12..16], b"IHDR");
        assert_eq!(&data[16..20], &144u32.to_be_bytes());
        sizes.push(data.len())
    }
    assert!(sizes[0] > sizes[1]);
    assert_eq!(sizes[2], sizes[4])
}

#[test]
fn render_precision_cli_and_validation() {
    let c = project();
    assert!(c.run(&["render", "--help"], 0).0.contains("--precision exact|fine|hd|light|minimal"));
    for tier in ["exact", "fine", "hd", "light", "minimal"] {
        let json = c
            .run(
                &[
                    "render",
                    "main.lyk",
                    "--precision",
                    tier,
                    "--annotate",
                    "--width",
                    "256",
                    "--json",
                    "-o",
                    "out.png",
                ],
                0,
            )
            .0;
        assert!(json.contains(&format!(r#""precision":"{tier}""#)), "{json}");
        let data = fs::read(c.0.join("out.png")).unwrap();
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
    }
    c.run(&["build", "main.lyk", "--out-dir", "out"], 0);
    let gds_json = c
        .run(
            &[
                "render",
                "out/layout.gds",
                "--precision=hd",
                "--annotate",
                "--width",
                "256",
                "--json",
                "-o",
                "gds_hd.png",
            ],
            0,
        )
        .0;
    assert!(gds_json.contains(r#""precision":"hd""#), "{gds_json}");
    assert_eq!(&fs::read(c.0.join("gds_hd.png")).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    for bad_args in [
        &["render", "main.lyk", "--precision", "bogus", "-o", "out.png"][..],
        &["render", "main.lyk", "--precision", "hd", "-o", "out.svg"],
        &["render", "main.lyk", "--precision", "hd", "--depth", "1", "-o", "out.png"],
    ] {
        c.run(bad_args, 4);
    }
}
