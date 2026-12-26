use laylark_diag::{Loc, RootId, VPath};
use laylark_netlist::{Dialect::*, *};
use laylark_num::Num;

#[test] // G.2.7, G.7.1, H.4.1, H.8.2
fn positional_and_required_parameters() {
    let nl = read(Spice, ".subckt s a b\nR1 a b '2 * 1k' rm\n.ends").unwrap();
    let r = nl.subckt("s").unwrap().member("r1", None).unwrap();
    assert_eq!(r.param("r").unwrap(), 2000.into());
    assert_eq!(r.binding().unwrap().1.port_nets, ["a", "b"]);
    let nl =
        read(Spectre, "subckt T (a)\nX (a) U\nends\nsubckt U (p)\nparameters w=2u m l=w + w\nends")
            .unwrap();
    let x = nl.subckt("T").unwrap().member("X", None).unwrap();
    assert_eq!(x.param("l").unwrap(), Num::ratio(4, 1_000_000).unwrap());
    assert_eq!(x.count().unwrap_err().code.as_str(), "E14-6");
}
fn read(d: Dialect, s: &str) -> Result<Netlist> {
    parse(VPath::new(RootId(0), "main").unwrap(), s.as_bytes(), d)
}

#[test] // G.12.1, 14.5.1
fn units_and_black_boxes() {
    let nl = read(
        Spice,
        ".subckt si d g s b\nM0 d g s b n w=2u l=0.5u nf=2 m=4 as=1p\nXM d g s b mock w=2\n.ends",
    )
    .unwrap();
    let s = nl.subckt("SI").unwrap();
    let m = s.member("M0", None).unwrap();
    assert_eq!(m.param("W").unwrap(), 2.into());
    assert_eq!(m.param("l").unwrap(), Num::ratio(1, 2).unwrap());
    assert_eq!(m.param("as").unwrap(), 1.into());
    assert_eq!(m.count().unwrap(), 4.into());
    assert_eq!(m.terminals().unwrap(), &["d", "g", "s", "b"]);
    let x = s.member("xm", None).unwrap();
    assert_eq!(x.param("w").unwrap(), 2.into());
    assert!(x.terminals().is_none());
    assert_eq!(x.count().unwrap(), 1.into());
    assert_eq!(x.param("m").unwrap_err().code.as_str(), "E14-5");
}

#[test] // 14.3.2, G.12.2, G.3
fn physical_lines_and_exact_values() {
    let nl = read(
        Spice,
        "\u{feff}* title\r.param a=1 ; comment\r\n+ b=9007199254740993 c=1/3 d=1M p=-2^2",
    )
    .unwrap();
    let r = nl.root();
    assert_eq!(r.param("b").unwrap(), Num::from(9007199254740993_i64));
    assert_eq!(r.param("c").unwrap(), Num::ratio(1, 3).unwrap());
    assert_eq!(r.param("d").unwrap(), Num::ratio(1, 1000).unwrap());
    assert_eq!(r.param("p").unwrap(), (-4).into());
    assert_eq!(r.parameters()[1].loc.start.line, 2);
    assert_eq!(r.parameters()[1].loc.span.start, 11);
    let err = parse(VPath::new(RootId(0), "main").unwrap(), b"a\r\n\xff", Cdl).unwrap_err();
    let Some(Loc::Text(loc)) = err.loc else { panic!() };
    assert_eq!((loc.start.line, loc.span.start, loc.span.end), (2, 3, 4));
}

#[test] // G.12.3 and 14.4.1
fn lazy_scopes() {
    let body = ".subckt mirror in out src bulk\n.param trim=3u\nXREF in in src bulk unit w=trim\n.ends\n.subckt unit d g s b wide='2*w' w=1u l=1u\nM0 d g s b nmos_mock w=w l=l\n.ends";
    for (prefix, want) in [(".param trim=1u\n", "spice:variant-divergence"), ("", "")] {
        let nl = read(Spice, &format!("{prefix}{body}")).unwrap();
        let child = nl.subckt("mirror").unwrap().member("XREF", None).unwrap();
        if want.is_empty() {
            assert_eq!(child.param("wide").unwrap(), Num::ratio(6, 1_000_000).unwrap());
            assert_eq!(child.member("m0", None).unwrap().param("w").unwrap(), 3.into());
        } else {
            assert_eq!(child.param("w").unwrap_err().code.as_str(), want)
        }
    }
    let nl = read(Spice, &body.replace("w=trim", "w=gone")).unwrap();
    let err = nl.subckt("mirror").unwrap().member("xref", None).unwrap().param("w").unwrap_err();
    assert_eq!(err.code.as_str(), "E14-6");
    assert_eq!(err.extra.len(), 2);
    let nl = read(Spice, ".param a=b b=a z=1/0 good=42").unwrap();
    assert_eq!(nl.root().param("good").unwrap(), 42.into());
    for key in ["a", "z"] {
        assert_eq!(nl.root().param(key).unwrap_err().code.as_str(), "E14-6")
    }
}

#[test] // H.3, H.7, H.8
fn spectre_case_and_multiplicity() {
    let nl=read(Spectre,"parameters a=1M b=1m c=1F \\\n d=1pF\nsubckt S (D G)\nM (D G 0 0) nch m=2 mult=7 w=2u\nends S\nmodel nch bsim4").unwrap();
    for (k, v) in [("a", "1000000"), ("b", "0.001"), ("c", "1"), ("d", "0.000000000001")] {
        assert_eq!(nl.root().param(k).unwrap().to_string(), v);
    }
    assert!(nl.subckt("s").is_err());
    let m = nl.subckt("S").unwrap().member("M", None).unwrap();
    assert_eq!(m.count().unwrap(), 2.into());
    assert_eq!(m.param("mult").unwrap(), 7.into());
    assert_eq!(m.param("w").unwrap(), 2.into());
    assert!(read(Spectre, "parameters x=1meg").is_err());
}

#[test] // G.8, G.9.3, G.10
fn sliced_bus_and_lazy_count() {
    let nl=read(Spice,".global vdd\n.subckt a vdd\nx<0:6:2> d<7:0> vdd b m=1.5\n.ends\n.subckt b p<1:0> q m=3\n.ends").unwrap();
    let s = nl.subckt("a").unwrap();
    assert!(!s.definition().unwrap().is_global(&nl, "vdd"));
    let x = s.member("X", Some(&2.into())).unwrap();
    assert_eq!(x.binding().unwrap().1.port_nets, ["d<5>", "d<4>", "vdd"]);
    assert_eq!(x.count().unwrap_err().code.as_str(), "spice:bad-multiplier");
    assert_eq!(nl.subckt("b").unwrap().count().unwrap(), 1.into());
    assert_eq!(s.member("X", Some(&1.into())).unwrap_err().code.as_str(), "E14-5");
}

#[test] // G.11, H.11
fn structural_errors() {
    for (d, s, id) in [
        (Spice, "+ a=1", "spice:continuation"),
        (Cdl, ".param a=1e", "cdl:bad-number"),
        (Spice, ".subckt a\n.ends b", "spice:ends-mismatch"),
        (Spice, ".subckt a\nx<0:2> d<0:1> b\n.ends", "spice:port-width"),
        (Cdl, ".subckt A\nX1 b\n.ends\n.subckt B\n.ends", "cdl:case-mismatch"),
        (Spice, ".subckt a\nx<1:0> b\nx<0> b\n.ends", "spice:duplicate-instance"),
        (Spectre, "parameters a=1 \\", "spectre:continuation"),
        (Cdl, "*.SCALE MICRON\n.option scale=1", "cdl:two-scales"),
        (Spice, ".subckt a\nx<0:9:0> b\n.ends", "spice:bad-range"),
        (Spice, ".subckt a p<0:999999999999999999999>", "limit:sequence-length"),
    ] {
        assert_eq!(read(d, s).unwrap_err().code.as_str(), id)
    }
}

#[test] // 14.3.5, G.5.4, H.5.2
fn syntax_errors_are_eager() {
    for expr in [
        "'1+2)'", "'()2'", "'1 2 +'", "'* 2 3'", "1.2.3", "1pF2", "1k_bad", "'(1+2'", "'2(3)'",
        "'1+'", "'1/*2'", "'f(1,)'", "''",
    ] {
        let err = read(Spice, &format!(".param x={expr}")).unwrap_err();
        assert_eq!(err.code.as_str(), "spice:bad-expression", "{expr}");
    }
    let nl =
        read(Spice, ".param x=2^-2 y=3*-(-2) z=unknown(1,2) empty=unknown() missing=gone").unwrap();
    assert_eq!(nl.root().param("x").unwrap(), Num::ratio(1, 4).unwrap());
    assert_eq!(nl.root().param("y").unwrap(), 6.into());
    let power = read(Spice, ".param p=2**-3").unwrap();
    assert_eq!(power.root().param("p").unwrap(), Num::ratio(1, 8).unwrap());
    for key in ["z", "empty", "missing"] {
        assert_eq!(nl.root().param(key).unwrap_err().code.as_str(), "E14-6")
    }
}

#[test] // G.2.4-5, H.2.3-4
fn physical_delimiters_and_continuation_operators() {
    let nl = read(Spectre, "parameters a=3 b=5 x = a \\\n// keep the operator\n+ b\n+ y = x + 1")
        .unwrap();
    assert_eq!(nl.root().param("x").unwrap(), 8.into());
    assert_eq!(nl.root().param("y").unwrap(), 9.into());
    for (d, s, id) in [
        (Spice, ".param a='1\n+ +2'", "spice:unclosed-quote"),
        (Cdl, ".param a={1\n+ +2}", "cdl:unclosed-brace"),
        (Spectre, "parameters a=\"1 \\\n+ 2\"", "spectre:unclosed-quote"),
    ] {
        let err = read(d, s).unwrap_err();
        assert_eq!(err.code.as_str(), id);
        let Some(Loc::Text(loc)) = err.loc else { panic!() };
        assert_eq!(loc.start.line, 1);
    }
    let nl = read(Spectre, "global a' // comment").unwrap();
    assert!(nl.globals.contains("a'"));
}

#[test] // G.2.4, G.4.2
fn dollar_comments_and_cdl_parameters() {
    for (d, width) in [(Spice, 1), (Cdl, 2)] {
        let nl = read(
            d,
            ".param a=1 $ === bias ===\n.subckt T d g s b\nM1 d g s b nch w=1u $W=2u\n.ends",
        )
        .unwrap();
        assert_eq!(nl.root().param("a").unwrap(), 1.into());
        let m = nl.subckt("T").unwrap().member("M1", None).unwrap();
        assert_eq!(m.param("w").unwrap(), width.into());
    }
    let nl = read(Spice, ".param a=1 $note=2").unwrap();
    assert_eq!(nl.root().parameters().len(), 1);
}

#[test] // H.2.4, H.4.1
fn spectre_requires_an_instance_name() {
    for line in ["(a b) inv", "() inv"] {
        let err = read(Spectre, &format!("subckt T (a b)\n{line}\nends T")).unwrap_err();
        assert_eq!(err.code.as_str(), "spectre:bad-statement");
    }
    let nl = read(Spectre, "subckt T (a b)\n\\\nX1 a b inv\nends T").unwrap();
    let x = nl.subckt("T").unwrap().member("X1", None).unwrap();
    assert_eq!(x.binding().unwrap().1.port_nets, ["a", "b"]);
}

#[test] // H.4.1, G.2.6, H.2.5.
fn spectre_node_groups_and_inline_definitions() {
    let nl = read(
        Spectre,
        "inline subckt inv(in out)\nends inv\nsubckt Top(a b)\nX0 (a b)inv\nX1(b a) inv\nends Top",
    )
    .unwrap();
    let top = nl.subckt("Top").unwrap();
    let x = top.member("X0", None).unwrap();
    assert_eq!(x.definition().unwrap().ports, ["in", "out"]);
    assert_eq!(x.binding().unwrap().1.port_nets, ["a", "b"]);
    assert_eq!(top.member("X1", None).unwrap().binding().unwrap().1.port_nets, ["b", "a"]);
    assert!(read(Spectre, "subckt T (a b)\nX (a) b inv\nends").is_err());
    for d in [Spice, Cdl, Spectre] {
        let nl=read(d,"simulator lang=spice\n.param a=1M\nsimulator lang=veriloga\ninvalid ' text\nsimulator lang=spectre\nparameters B=1M").unwrap();
        assert_eq!(nl.root().param("A").unwrap(), Num::ratio(1, 1000).unwrap());
        assert_eq!(nl.root().param("B").unwrap(), 1_000_000.into());
        assert!(nl.root().param("b").is_err());
    }
}

#[test] // G.9, H.9. Reject malformed syntax even outside subcircuits.
fn invalid_ranges_and_empty_columns() {
    for text in [".subckt s a, b\n.ends", ".subckt s a,,b\n.ends", "X1 a,,b u"] {
        assert_eq!(read(Spice, text).unwrap_err().code.as_str(), "spice:bad-bus");
    }
    for name in ["Xbuf<>", "Xbuf<-1>", "Xbuf<abc>", "Xbuf<\u{ff12}>", "Xbuf<2:>"] {
        let text = format!(".subckt s a\n{name} a u\n.ends");
        assert_eq!(read(Spice, &text).unwrap_err().code.as_str(), "spice:bad-range");
    }
    assert_eq!(read(Spice, "X1 a<1:0:0> u").unwrap_err().code.as_str(), "spice:bad-range");
    assert!(read(Spice, ".subckt s a\nXbuf<2> a u\n.ends").is_ok());
}

#[test] // G.9.1-3, 3.6.2. No individual range exceeds 65,536.
fn ports_and_arguments_share_the_expansion_budget() {
    let ports = (0..8).map(|i| format!(" p{i}<0:65535>")).collect::<String>();
    let text = format!(".subckt T{ports}\nX1{ports} blackbox\n.ends");
    let err = read(Spice, &text).unwrap_err();
    assert_eq!(err.code.as_str(), "limit:sequence-length");
    let Some(Loc::Text(loc)) = err.loc else { panic!() };
    assert_eq!(loc.start.line, 2);
    let text = format!(".subckt T{ports}\nX1<0:65535> a b c d e f g h blackbox\n.ends");
    assert_eq!(read(Spice, &text).unwrap_err().code.as_str(), "limit:sequence-length");
}

#[test] // G.4, G.7, H.4
fn scales_names_and_model_types() {
    for alias in [".option", ".options", ".opt"] {
        for zero in ["0", "+0", "-1"] {
            assert!(read(Spice, &format!("{alias} scale={zero}")).is_err())
        }
        let nl = read(Spice, &format!("{alias} scale=1u\n.subckt s a\nM1 a a a a n w=2\n.ends"))
            .unwrap();
        assert_eq!(
            nl.subckt("s").unwrap().member("m1", None).unwrap().param("w").unwrap(),
            2.into()
        );
    }
    for (d, s) in [
        (Spice, ".model n (w=1)"),
        (Spectre, "parameters"),
        (Spectre, "parameters 123"),
        (Spectre, "parameters $a=2"),
        (Cdl, ".param $$W=1"),
        (Cdl, ".param a$b=1"),
        (Spice, ".param $w=1"),
    ] {
        assert!(read(d, s).is_err(), "{s}");
    }
    assert_eq!(read(Cdl, ".param $W=2").unwrap().root().param("w").unwrap(), 2.into());
}

#[test] // G.7.1, G.5.2
fn positional_values_are_checked_before_overrides() {
    for k in ["r", "c", "l"] {
        let text = format!(".subckt t a b\n{k}1 a b 3_sub model {k}=1k\n.ends");
        let nl = read(Spice, &text).unwrap();
        let s = nl.subckt("t").unwrap();
        let m = s.member(&format!("{k}1"), None).unwrap();
        assert_eq!(m.binding().unwrap().1.port_nets, ["a", "b", "3_sub"]);
        assert_eq!(m.param(k).unwrap(), 1000.into());
        for invalid in ["1e", "'1+2)'"] {
            assert!(read(Spice, &text.replace("3_sub model", invalid)).is_err());
        }
    }
}

#[test] // 14.3.3. Reject cycles while allowing shared descendants.
fn recursive_definitions() {
    for s in
        [".subckt a x\nX1 x a\n.ends", ".subckt a x\nX1 x b\n.ends\n.subckt b y\nX2 y a\n.ends"]
    {
        assert_eq!(read(Spice, s).unwrap_err().code.as_str(), "spice:recursive-subckt");
    }
    assert!(read(Spice, ".subckt a x\nX1 x b\nX2 x b\n.ends\n.subckt b y\n.ends").is_ok());
}
