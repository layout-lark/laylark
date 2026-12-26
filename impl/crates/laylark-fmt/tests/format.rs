use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_fmt::{FormatError, FormatOptions, check_formatted, format_source, format_with_map};
use laylark_syntax::{FILE_MARKER_V2, Limits, ParseOptions, Source, parse_v2};
use laylark_testkit::record_equal;

fn source(bytes: &[u8]) -> Source {
    Source::new(VPath::new(RootId(0), "format.lyk").unwrap(), Arc::from(bytes))
}

fn stable(raw: &str, options: FormatOptions) -> String {
    let input = source(raw.as_bytes());
    let formatted = format_source(&input, &options).unwrap();
    assert_eq!(check_formatted(&input, &options).unwrap(), raw == formatted);
    let next = source(formatted.as_bytes());
    assert!(check_formatted(&next, &options).unwrap(), "{formatted}");
    assert!(!formatted.contains('\r'));
    formatted
}

#[test]
fn standalone_comment_before_dedent() {
    let tabs =
        format!("{FILE_MARKER_V2}\ndef f():\n\tif True:\n\t\tpass\n        # outer\n\tpass\n");
    let formatted = stable(&tabs, FormatOptions::default());
    assert!(formatted.ends_with("        pass\n    # outer\n    pass\n"), "{formatted}");
    let raw = format!(
        "{FILE_MARKER_V2}\ndef f():\n  if True:\n    pass\n    # inner\n  # outer\n  pass\n"
    );
    let formatted = stable(&raw, FormatOptions::default());
    assert!(
        formatted.ends_with("        pass\n        # inner\n    # outer\n    pass\n"),
        "{formatted}"
    );
}

#[test]
fn comments_docstrings_and_literals() -> std::io::Result<()> {
    let raw = concat!(
        "# 首行\r\n'''header  \r\n\r\n\r\n尾  '''\rfrom __future__ import laylark_0_2\r\n",
        "package (name = 'p',version= '1')\r\n",
        "# 数值\r\nx=[1.0,1,0.0,1e3,1.,.5,0x1F,0o71,1E-9,1/3]# keep  \r",
        "s=(r'a\\b',b'\\x00\\101', f'{x[1]  + 2}', '''a  \r\n\r\n\r\nb''',)\n",
        "K=1 .real\n# end\n\n"
    );
    let formatted = stable(raw, FormatOptions::default());
    assert_eq!(
        formatted,
        concat!(
            "# 首行\n'''header  \n\n\n尾  '''\nfrom __future__ import laylark_0_2\n",
            "package(name='p', version='1')\n",
            "# 数值\nx = [1.0, 1, 0.0, 1e3, 1., .5, 0x1F, 0o71, 1E-9, 1 / 3]  # keep\n",
            "s = (r'a\\b', b'\\x00\\101', f'{x[1]  + 2}', '''a  \n\n\nb''',)\n",
            "K = 1 .real\n# end\n"
        )
    );
    record_equal!("literals", formatted.as_bytes())
}

#[test]
fn definitions_comments_and_hanging_indent() -> std::io::Result<()> {
    let raw = format!(
        "{FILE_MARKER_V2}\n{}",
        concat!(
            "# 接口\n@abstract\nclass P(BaseTech):\n  # before member\n  metal:Layer=ABSTRACT\n",
            "  @cell(check_flatten = True)\n  def Via(self,w:num=1.0)->Structure:\n    ABSTRACT\n",
            "@cell(tech=BaseTech)\ndef C(check_flatten=False):\n  \"doc\"\n\n\n  pass # tail\n",
            "@entry(tech=P, dbu=nm, grid=nm)\ndef main():\n  place(C(check_flatten=True))"
        )
    );
    let formatted = stable(&raw, FormatOptions::default());
    assert!(formatted.contains("\n\n\n# 接口\n@abstract\nclass P(BaseTech):\n    # before member\n    metal: Layer = ABSTRACT\n"));
    assert!(formatted.contains("    @cell(check_flatten=True)\n    def Via(self, w: num=1.0) -> Structure:\n        ABSTRACT"));
    assert!(
        formatted.contains("    \"doc\"\n\n    pass  # tail\n\n\n@entry(tech=P, dbu=nm, grid=nm)")
    );
    record_equal!("definitions", formatted.as_bytes())
}

#[test]
fn wraps_without_editing_the_grammar() -> std::io::Result<()> {
    let raw = format!(
        "{FILE_MARKER_V2}\n{}",
        concat!(
            "a=(1,)\nb=-(x+y)**2\nc=1,\\\n 2\n",
            "f=fn(a,b,c, *args, k = 1,**kw)\n",
            "data=[first, second, # attached\n third,]\n",
            "xs=[n*2 for n in data if n>0]\n",
            "d={k:v for k,v in pairs}\n",
            "r=data[1:3:2]\ng=lambda x,y:x+y\n"
        )
    );
    let options = FormatOptions { line_width: Some(18), ..FormatOptions::default() };
    let formatted = stable(&raw, options);
    assert!(formatted.contains("a = (1,)\nb = -(x + y) ** 2\nc = 1, \\\n    2\n"));
    assert!(
        formatted.contains("f = fn(\n    a,\n    b,\n    c,\n    *args,\n    k=1,\n    **kw\n)")
    );
    assert!(formatted.contains("[\n    first,\n    second,  # attached\n    third,\n]"));
    assert!(formatted.contains("xs = [\n    n * 2\n    for n in data\n    if n > 0\n]"));
    assert!(formatted.contains("r = data[1:3:2]\ng = lambda x, y: x + y\n"));
    record_equal!("wrap", formatted.as_bytes())
}

#[test]
fn mapped_occurrences_and_budget_boundaries() -> std::io::Result<()> {
    let input = source(format!("{FILE_MARKER_V2}\nx=[1.0,1.0]# 注").as_bytes());
    let mut options = FormatOptions::default();
    let formatted = format_with_map(&input, &options).unwrap();
    let numbers: Vec<_> =
        formatted.ranges.iter().filter(|r| input.slice(r.original) == Some(b"1.0")).collect();
    assert_eq!(numbers.len(), 2);
    assert!(numbers[0].formatted.end < numbers[1].formatted.start);
    for range in &formatted.ranges {
        assert_eq!(
            input.slice(range.original).unwrap(),
            &formatted.text.as_bytes()
                [range.formatted.start as usize..range.formatted.end as usize]
        );
    }
    options.max_output_bytes = formatted.text.len() as u64;
    assert_eq!(format_source(&input, &options).unwrap(), formatted.text);
    options.max_output_bytes -= 1;
    assert!(matches!(format_with_map(&input, &options), Err(FormatError::OutputLimit { .. })));
    assert!(matches!(check_formatted(&input, &options), Err(FormatError::OutputLimit { .. })));
    record_equal!("ranges", format!("{formatted:?}").as_bytes())
}

#[test]
fn syntax_and_resource_failures_are_unchanged() -> std::io::Result<()> {
    let mut record = String::new();
    for (body, limits) in [
        ("x = 1_000", Limits::default()),
        ("x = (", Limits::default()),
        ("x: num", Limits::default()),
        ("x=0", Limits { source_bytes: 3, ..Limits::default() }),
        ("x=0", Limits { tokens: 4, ..Limits::default() }),
        ("x=(((1)))", Limits { nesting: 2, ..Limits::default() }),
    ] {
        let input = source(format!("{FILE_MARKER_V2}\n{body}\n").as_bytes());
        let expected = parse_v2(input.clone(), &ParseOptions { limits }).diagnostic.unwrap();
        let options = FormatOptions { limits, ..FormatOptions::default() };
        let FormatError::Syntax(d) = format_source(&input, &options).unwrap_err() else { panic!() };
        assert_eq!(d, expected);
        record.push_str(d.code.as_str());
    }
    record_equal!("errors", record.as_bytes())
}

#[test]
fn wide_and_deep_sources() {
    let raw = format!(
        "{FILE_MARKER_V2}\nn=[{}]\nm={}x{}\n",
        "1.0,".repeat(20000),
        "(".repeat(48),
        ")".repeat(48)
    );
    stable(&raw, FormatOptions { line_width: Some(80), ..FormatOptions::default() });
}

#[test]
fn output_must_fit_the_same_token_budget() {
    let input = source(format!("{FILE_MARKER_V2}\nx=1\n").as_bytes());
    let parsed = parse_v2(input.clone(), &ParseOptions::default());
    let tokens = u32::try_from(parsed.cst.unwrap().tokens().len()).unwrap();
    let mut options = FormatOptions::default();
    options.limits.tokens = tokens;
    assert!(matches!(format_source(&input, &options), Err(FormatError::TokenLimit)));
    options.limits.tokens += 2;
    let text = format_source(&input, &options).unwrap();
    assert!(check_formatted(&source(text.as_bytes()), &options).unwrap());
}

#[test]
fn generated_breaks_and_mixed_line_endings_are_stable() {
    let mut seed = 0x18_01_u32;
    let mut raw = format!("{FILE_MARKER_V2}\n");
    for n in 0..256 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let sep = [",", ", ", ",\r\n", ",  # 注\n", ", \\\n"][(seed % 5) as usize];
        let value = ["-1", "1.0", "1e3", "0xFE", "b'\\x01'", "f'K{x}'"][(seed % 6) as usize];
        raw.push_str(&format!("x{n} = [({value},){sep}{{'k': {value}}}{sep}xs[::2],]\r"));
    }
    for width in [None, Some(1), Some(32), Some(100)] {
        stable(&raw, FormatOptions { line_width: width, ..FormatOptions::default() });
    }
}

#[test]
fn ordered_loads_wrap_and_keep_section_boundaries() {
    let raw = "from  __future__  import  laylark_0_2\nload ( './a.lyk' , 'A', 'B' , c = 'C', )\nload (\"@pdk/tech.lyk\",TechA = \"TechX\")\npackage ( A )\nx=use ( TechA )\n";
    let flat = stable(raw, FormatOptions::default());
    assert_eq!(
        flat,
        format!(
            "{FILE_MARKER_V2}\nload('./a.lyk', 'A', 'B', c='C',)\nload(\"@pdk/tech.lyk\", TechA=\"TechX\")\n\n\npackage(A)\nx = use(TechA)\n"
        )
    );
    let wrapped = stable(raw, FormatOptions { line_width: Some(22), ..Default::default() });
    assert_eq!(
        wrapped,
        format!(
            "{FILE_MARKER_V2}\nload(\n    './a.lyk',\n    'A',\n    'B',\n    c='C',\n)\nload(\n    \"@pdk/tech.lyk\",\n    TechA=\"TechX\"\n)\n\n\npackage(A)\nx = use(TechA)\n"
        )
    );
}

#[test]
fn load_formatting_does_not_validate_the_path() {
    let raw = format!("{FILE_MARKER_V2}\nload (\"/bad.lyk\",\"A\")");
    let formatted = stable(&raw, FormatOptions::default());
    assert_eq!(formatted, format!("{FILE_MARKER_V2}\nload(\"/bad.lyk\", \"A\")\n"));
    assert_eq!(stable(&formatted, FormatOptions::default()), formatted);
}

#[test]
fn formatting_reports_version_and_order_errors_without_reordering() {
    for (text, code) in [
        ("from __future__ import laylark_0_1\n", "E1-1"),
        ("from __future__ import laylark_0_2\nload('a.lyk', c='C', 'A')\n", "E1-3"),
        ("from __future__ import laylark_0_2\nx = 1; ｌoad('m.lyk', 'A')\n", "E1-3"),
        ("from __future__ import laylark_0_2\nｌoad('m.lyk', 'A'); x = A\n", "E1-3"),
    ] {
        let Err(FormatError::Syntax(d)) =
            format_source(&source(text.as_bytes()), &Default::default())
        else {
            panic!()
        };
        assert_eq!(d.code.as_str(), code);
    }
}
