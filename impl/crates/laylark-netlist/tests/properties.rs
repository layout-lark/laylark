//! Deterministic mutation and boundary checks for G.11, H.11, 14.4.1 and 14.4.2.
use laylark_diag::{Kind, RootId, VPath};
use laylark_netlist::{
    Dialect::{self, *},
    Netlist, parse,
};
use laylark_num::Num;
use std::fmt::Write;

fn read(d: Dialect, bytes: &[u8]) -> laylark_netlist::Result<Netlist> {
    parse(VPath::new(RootId(0), "test").unwrap(), bytes, d)
}

fn outcome(d: Dialect, bytes: &[u8]) -> String {
    match read(d, bytes) {
        Err(e) => format!("{:?} {} {:?}", e.kind, e.code.as_str(), e.loc),
        Ok(nl) => {
            let mut s = String::new();
            for p in nl.root().parameters() {
                let value = nl.root().param(&p.name);
                write!(s, "{}={:?} ", p.name, value.map_err(|e| e.code.as_str().to_owned()))
                    .unwrap();
            }
            for sub in &nl.subckts {
                let view = nl.subckt(&sub.name).unwrap();
                write!(s, "{} {:?}", sub.name, view.cache_key()).unwrap();
                for m in &sub.members {
                    if let Some(e) = m.elements.first() {
                        let child = view.member(&m.name, e.index.as_ref()).unwrap();
                        write!(s, " {:?}", child.cache_key()).unwrap();
                    }
                }
            }
            s
        }
    }
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        self.0
    }
    fn index(&mut self, len: usize) -> usize {
        usize::try_from(self.next()).unwrap() % len
    }
}

#[test]
fn repeatable_mutations() -> std::io::Result<()> {
    let seeds = [
        (Spice, ".param x='1 ? sqrt(4) : x'\n.subckt t a b\nM<2:0> a b 0 0 n w=x\n.ends"),
        (Cdl, "*.BUSDELIMITER []\n.SUBCKT u a[2:0]\nX[0:2] a[2:0] / unit $W=2u\n.ENDS"),
        (Spectre, "parameters x=pow(2,-3) y=x>0 && x<1\nsubckt S(a b)\nX (a b) box m=x\nends"),
        (Spectre, "statistics {\nprocess { vary x }\n}\nsimulator lang=spice\n.param y=2^-2"),
    ];
    let mut rng = Rng(0x12b0_1425);
    let mut log = String::new();
    for i in 0..2048 {
        let (d, seed) = seeds[i % seeds.len()];
        let mut bytes = seed.as_bytes().to_vec();
        let alphabet = b"<>[]:,()+-*/!~^?:.={}'\" \r\n\\$%01239xab_\x00\xfe\xc3";
        for _ in 0..=rng.next() % 5 {
            if bytes.is_empty() {
                break;
            }
            let at = rng.index(bytes.len());
            let c = alphabet[rng.index(alphabet.len())];
            match rng.next() % 4 {
                0 => bytes[at] = c,
                1 => bytes.insert(at, c),
                2 => {
                    bytes.remove(at);
                }
                _ => bytes.truncate(at),
            }
        }
        let a = outcome(d, &bytes);
        assert_eq!(a, outcome(d, &bytes), "mutation {i}");
        writeln!(log, "{i}\t{a}").unwrap();
    }
    laylark_testkit::record_equal!("netlist/mutations.txt", log.as_bytes())
}

#[test]
fn exact_roots_and_short_circuit() {
    let mut rng = Rng(0x1200_000b);
    for _ in 0..256 {
        let a = rng.next() % 99 + 1;
        let b = rng.next() % 97 + 1;
        let q = rng.next() % 80 + 2;
        let source = format!(".param x='(0 && x) || !1 ? gauss(1) : (({a}/{b})^{q})^(1/{q})'");
        let nl = read(Spice, source.as_bytes()).unwrap();
        assert_eq!(
            nl.root().param("x").unwrap(),
            Num::ratio(a.into(), b.into()).unwrap(),
            "{source}"
        );
    }
}

#[test]
fn depth_and_width_limits_are_diagnostics() {
    let nested = format!(".param x={}1{}", "(".repeat(2000), ")".repeat(2000));
    let err = read(Spice, nested.as_bytes()).unwrap_err();
    assert_eq!(err.kind, Kind::ResourceAbort);
    let mut chain = String::new();
    for i in 0..100 {
        writeln!(chain, ".param a{i}=a{}", i + 1).unwrap();
    }
    let nl = read(Spice, chain.as_bytes()).unwrap();
    assert_eq!(nl.root().param("a0").unwrap_err().kind, Kind::ResourceAbort);
    for s in [".param x=1e9999999999999999999999", ".subckt T a<999999999999999:0>\n.ends"] {
        assert_eq!(read(Spice, s.as_bytes()).unwrap_err().kind, Kind::ResourceAbort);
    }
}

#[test] // G.1.3, H.1.2, H.7.3
fn simulation_blocks_are_opaque() {
    let s = r#"simulatorOptions options reltol=1e-5
saveOptions options save=all
save a b
ahdl_include "unused.va"
statistics {
 process { vary x dist=gauss std=2 }
 include "absent"
 parameters leaked=2
}
mc montecarlo numruns=10
{
 sweep1 sweep param=a {
    include "absent"
    save "}"
 }
}
model nch bsim4 {
  1: wmin=1u
}
subckt tran (a b)
sim pss fund=1G
sim2 hbnoise start=0
M0 (a b a b) nch w=2u
ends tran"#;
    let nl = read(Spectre, s.as_bytes()).unwrap();
    assert!(nl.root().parameters().is_empty());
    let sub = nl.subckt("tran").unwrap();
    assert_eq!(sub.definition().unwrap().members.len(), 1);
    assert_eq!(sub.member("M0", None).unwrap().param("w").unwrap(), 2.into());
    for bad in
        ["opt options scale=1u", "simulatorOptions options scalem=2", "if (a) {", "paramset p {"]
    {
        assert!(read(Spectre, bad.as_bytes()).is_err());
    }
    let spice=b".control\n.inc ignored\n.param leaked=1\n.endc\n.tran 1n 10n\n.measure tran y max v(a)\nV1 a b pulse(0 1) delay=bogus[]\n.param x=1";
    assert_eq!(read(Spice, spice).unwrap().root().parameters().len(), 1);
}

#[test] // H.4.1, G.5.4
fn syntax_and_late_errors_are_distinct() {
    for x in [
        "f(,2)",
        "a?b",
        "a?:b",
        "a?b:",
        "a:b",
        "a&&",
        "a || || b",
        "1 ? 2 : bad(",
        "1 < = 2",
        "a!b",
        "3%2",
        "1 2",
    ] {
        let s = format!(".param x='{x}'");
        assert!(read(Spice, s.as_bytes()).is_err(), "{x}");
    }
    let n =
        read(Spectre, b"parameters a=1 b=2 x=a < b && b > a required y=a ? b : a late").unwrap();
    assert_eq!(n.root().param("x").unwrap(), 1.into());
    assert_eq!(n.root().param("y").unwrap(), 2.into());
    assert_eq!(n.root().param("late").unwrap_err().code.as_str(), "E14-6");
    let n = read(Spice, b".param a=b b=c c=a x=log10(1e401) y=log10(1e-401)").unwrap();
    assert!(n.root().param("a").unwrap_err().message.contains("a -> b -> c -> a"));
    assert_eq!(n.root().param("x").unwrap(), 401.into());
    assert_eq!(n.root().param("y").unwrap(), (-401).into());
}

#[test] // G.7.1, H.5.1
fn positional_arithmetic_and_required_instance_location() {
    let n =
        read(Spice, b".subckt s a b\nR1 a b 2*1k\nR2 a b res-poly\nC1 a b (1p+1p)\n.ends").unwrap();
    let s = n.subckt("s").unwrap();
    assert_eq!(s.member("r1", None).unwrap().param("r").unwrap(), 2000.into());
    assert!(s.member("r2", None).unwrap().parameter("r").is_err());
    assert_eq!(
        s.member("c1", None).unwrap().param("c").unwrap(),
        Num::ratio(2, 1_000_000_000_000).unwrap()
    );
    let n = read(Spectre, b"subckt U (a)\nparameters m\nends U\nsubckt T (a)\nX0 (a) U\nends T")
        .unwrap();
    let x = n.subckt("T").unwrap().member("X0", None).unwrap();
    let err = x.count().unwrap_err();
    assert_eq!(err.code.as_str(), "E14-6");
    let Some(laylark_diag::Loc::Text(loc)) = err.loc else { panic!() };
    assert_eq!(loc.start.line, 5);
}

#[test] // G.5.5, H.5.3. Rounded Newton steps must not repeat below the lower bound.
fn nonperfect_roots_terminate() {
    for (d, source) in [
        (Spice, ".param x='9^(1/3)'"),
        (Cdl, ".param x=pwr(9,1/3)"),
        (Spectre, "parameters x=9**(1/3)"),
        (Spice, ".param x=1000001^(1/3)"),
        (Spice, ".param x=(27/10)^(1/3)"),
        (Spice, ".param x=(8/10)^(1/3)"),
    ] {
        let n = read(d, source.as_bytes()).unwrap();
        assert_eq!(n.root().param("x").unwrap_err().code.as_str(), "E14-6", "{source}");
    }
    for k in 3..=64 {
        let source = format!(".param x=(2^{k}+1)^(1/{k}) y=(2^{k})^(1/{k})");
        let n = read(Spice, source.as_bytes()).unwrap();
        assert_eq!(n.root().param("x").unwrap_err().code.as_str(), "E14-6");
        assert_eq!(n.root().param("y").unwrap(), 2.into());
    }
}

#[test] // G.7.1. Recognize complete expressions, not just numeric prefixes.
fn passive_expression_grammar() {
    for (expr, value) in [
        ("base*2", "6"),
        ("base/2", "1.5"),
        ("base?1:2", "1"),
        ("2>1", "1"),
        ("!0", "1"),
        ("base+2", "5"),
        ("base-2", "1"),
        ("base==3", "1"),
        ("base&&0", "0"),
        ("base^2", "9"),
    ] {
        let text = format!(".subckt t a b base=3\nR1 a b {expr}\n.ends");
        let n = read(Spice, text.as_bytes()).unwrap();
        assert_eq!(
            n.subckt("t").unwrap().member("r1", None).unwrap().param("r").unwrap().to_string(),
            value,
            "{expr}"
        );
    }
    let s = format!(".subckt t a b\nR1 a b 2{} rpoly\n.ends", "^2".repeat(100));
    assert_eq!(read(Spice, s.as_bytes()).unwrap_err().kind, Kind::ResourceAbort);
}

#[test] // H.1.2, H.2.6, H.4.1
fn analyses_respect_node_groups_and_forward_masters() {
    let n = read(
        Spectre,
        br#"subckt t (a b)
X1(a) pss
X2 (a) pss
X3 ac b unit
X4 dc out inv
X5 options a unit w=1
X6 tran
X7 () dc
dc1 dc
ac1 ac start=1
altergroup {
 include "absent"
}
sweep param=x start=0 stop=1 {
 include "absent"
}
ends t
subckt tran ()
ends tran"#,
    )
    .unwrap();
    let t = n.subckt("t").unwrap();
    assert_eq!(t.definition().unwrap().members.len(), 7);
    for (name, nets) in [
        ("X1", vec!["a"]),
        ("X2", vec!["a"]),
        ("X3", vec!["ac", "b"]),
        ("X4", vec!["dc", "out"]),
        ("X5", vec!["options", "a"]),
        ("X6", vec![]),
        ("X7", vec![]),
    ] {
        assert_eq!(t.member(name, None).unwrap().binding().unwrap().1.port_nets, nets);
    }
    assert!(t.member("X6", None).unwrap().definition().is_some());
    assert!(t.member("dc1", None).is_err());
}
