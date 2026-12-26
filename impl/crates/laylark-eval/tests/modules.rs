use laylark_diag::{
    Context, Diagnostic, Kind, Loc, VPath,
    render::{PlainSources, to_json},
};
use laylark_eval::{
    Config, EvalError, Evaluation, Module, PRELUDE, PRELUDE_MD5, evaluate, evaluate_with_budget,
};
use laylark_host::{MemHost, RootKind};
use laylark_testkit::{read_text, record_equal};

const MARKER: &str = "from __future__ import laylark_0_2\n";

fn setup(body: &str) -> (MemHost, Config) {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "workspace");
    let path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&path, format!("{MARKER}{body}\n")).unwrap();
    (host, Config::new(path))
}

fn run(body: &str) -> Result<Evaluation, EvalError> {
    let (host, config) = setup(body);
    evaluate(&host, &config)
}

fn diagnostic(result: Result<Evaluation, EvalError>, code: &str) -> Box<Diagnostic> {
    let EvalError::Diagnostic(d) = result.unwrap_err() else { panic!("expected {code}") };
    assert_eq!(d.code.as_str(), code, "{d:?}");
    assert_eq!(d.kind, if code.starts_with("limit:") { Kind::ResourceAbort } else { Kind::Error });
    assert!(matches!(d.context, Some(Context::ModuleLoad(_))));
    d
}

// §2.5.1. Unequal lengths short-circuit equality at every hop of the cycle.
#[test]
fn ordering_tracks_active_ancestors() {
    for cycle in [
        "a = []\na.append([a])\nb = []\nb.append([b, 0])\nb.append(0)",
        "a = []\na.append((a,))\nb = []\nb.append((b, 0))\nb.append(0)",
    ] {
        for expr in ["a < b", "a <= b", "a > b", "a >= b", "sorted([a,b])", "min(a,b)", "max(a,b)"]
        {
            diagnostic(run(&format!("{cycle}\nx = {expr}")), "E2-5");
        }
    }
    let result = run("x = [1]\nok = [x, x] < [x, [2]]").unwrap();
    assert_eq!(result.module.get("ok").unwrap().as_bool(), Some(true));
}

// §§1.1, 1.5 and appendix I.2, I.4. Never read the prototype at runtime.
#[test]
fn version_and_prelude() -> std::io::Result<()> {
    let spec = read_text("docs/spec/appendix-i-prelude.md");
    let code =
        spec.split_once("\x60\x60\x60python\n").unwrap().1.split_once("\x60\x60\x60").unwrap().0;
    assert_eq!(PRELUDE.as_slice(), code.as_bytes());
    assert_eq!(PRELUDE_MD5, "7095291bba5ab78d7a3f0021c7bbeb1b");
    let (mut host, cfg) = setup("kind = type(BaseTech)");
    let value = evaluate(&host, &cfg).unwrap();
    assert_eq!(value.module.get("kind").unwrap().as_str(), Some("class"));
    for source in
        ["from __future__ import laylark_0_1\n", "x=1\n", "from __future__ import laylark_1_0\n"]
    {
        host.insert_file(&cfg.entry_path().unwrap(), source).unwrap();
        diagnostic(evaluate(&host, &cfg), "E1-1");
    }
    record_equal!("prelude", PRELUDE)
}

// §§2.1–2.3, 3.2.4, A.2–3. Include the category even for integral rationals.
#[test]
fn exact_results() -> std::io::Result<()> {
    let result = run(r#"
a = 0.1 + 0.2
b = 4 / 2
c = 2 ** -3
d = -3 // 2
e = -3 % 2
f = 0xFE << 70
g = 2 * um + 180 * nm
h: num = 1
h = 2
i = trunc(-0.37, 0.05)
j = round(-0.5)
k = int(b)
l = floor(2, 1)
m = 1e0
r = floor
n = r(grid=1, x=2.5)
o = num(x=3)
flag = (a == 0.3 and 1 == 1.0 and True != 1 and None is None)
s = "😀x"[-2]
raw = b"\xff"
"#)
    .unwrap();
    let get = |name| result.module.get(name).unwrap();
    let mut record = String::new();
    for (name, kind, text) in [
        ("a", "num", "0.3"),
        ("b", "num", "2"),
        ("c", "num", "0.125"),
        ("d", "int", "-2"),
        ("e", "int", "1"),
        ("f", "int", "299870271662222471069696"),
        ("g", "num", "2.18"),
        ("h", "num", "2"),
        ("i", "num", "-0.35"),
        ("j", "int", "0"),
        ("k", "int", "2"),
        ("l", "num", "2"),
        ("m", "num", "1"),
        ("n", "num", "2"),
        ("o", "num", "3"),
    ] {
        let v = get(name);
        let value = v.as_number().unwrap().to_string();
        assert_eq!((v.type_name(), value.as_str()), (kind, text), "{name}");
        record.push_str(&format!("{name} {} {value}\n", v.type_name()));
    }
    assert_eq!(get("flag").as_bool(), Some(true));
    assert_eq!(get("s").as_str(), Some("😀"));
    assert_eq!(get("raw").as_bytes(), Some([255].as_slice()));
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.warnings[0].code.as_str(), "warning:int-from-num");
    let warning = &result.warnings[0];
    for method in ["floor", "ceil", "round"] {
        assert!(warning.suggestion.as_ref().unwrap().contains(method));
    }
    assert_eq!(warning.extra, [("value".into(), get("b").as_number().unwrap().into())]);
    record.push_str(&to_json(&result.warnings[0], &PlainSources));
    record.push_str(&format!("{:?}", result.usage));
    record_equal!("numbers", record.as_bytes())
}

// §§2.4–2.6, 3.2, 3.4, 5.1.3
#[test]
fn aliases_defaults_cycles_and_control_flow() {
    fn shared<T: Send + Sync>() {}
    shared::<Module>();
    let result = run(r#"
a = []
b = a
d = {1: a, "x": 2}
d[1.0] = b
i = 0
while i < 3:
    if i != 1:
        b += [i]
    i += 1
def f(x=(a,)):
    return x
a.append(a)
a[0] = 7
ok = (d[1][1] == 2 and 1.0 in d) or fail("unreachable")
x = 5 if ok else 1 / 0
"#)
    .unwrap();
    let get = |name| result.module.get(name).unwrap();
    assert_eq!(get("ok").as_bool(), Some(true));
    assert_eq!(get("f").function_name(), Some("f"));
    let list = get("f").default_value(0).unwrap().item(0).unwrap();
    assert!(list.item(2).unwrap().is_frozen());
    assert_eq!(list.item(0).unwrap().as_number().unwrap().to_i64(), Some(7));
    assert_eq!(get("d").entry(0).unwrap().0.type_name(), "int");
    assert_eq!(get("d").entry(1).unwrap().0.as_str(), Some("x"));
}

// §§3.1, 3.6, 20.2
#[test]
fn errors_are_located_and_ordered() -> std::io::Result<()> {
    let mut record = String::new();
    for (body, code) in [
        ("x = True + 1", "E2-2"),
        ("x = 2 ** 1.0", "E2-2"),
        ("x = 1 << -1", "E2-3"),
        ("x = {1: 2, 1.0: 3}", "E2-10"),
        ("x = {[]: 2}", "E2-5"),
        ("x = [1][1]", "E2-7"),
        ("x = [1][0.0]", "E2-2"),
        ("x = []\nx.append(x)\nx == x", "E2-5"),
        ("x = [len]\nx == x", "E2-5"),
        ("x: int = 1\nx = 2.0", "E2-2"),
        ("if False:\n    x = missing", "E3-1"),
        ("x = len\nlen = 1", "E3-2"),
        ("x = GRID", "E3-11"),
        ("tech()", "E3-11"),
        ("len()", "E3-8"),
        ("1(x=2)", "E2-2"),
        ("BaseTech(x=1)", "E2-2"),
        ("x: int = 1\nx: str = 1 / 0", "E2-2"),
        ("x: int = 1\nx: int = 1 / 0", "E2-1"),
        ("{1: 2} * 3", "E2-2"),
        ("3 * {}", "E2-2"),
        ("[1] * 3.0", "E2-2"),
        ("{((), ([],)): 1}", "E2-5"),
        ("if True:\n    [[len]] == [[len]]", "E2-5"),
        ("len(x=[])", "E3-8"),
        ("floor(1,x=1)", "E3-8"),
        ("floor(grid=0)", "E3-8"),
        ("floor(other=1,x=1/0)", "E2-1"),
        ("len < 1", "E2-5"),
        ("256 in b'abc'", "E2-10"),
        ("x = fail(\"first\") + 1 / 0", "E2-9"),
        ("x = 1 / 0", "E2-1"),
    ] {
        let d = diagnostic(run(body), code);
        assert!(matches!(d.loc, Some(Loc::Text(_))));
        record.push_str(&to_json(&d, &PlainSources));
    }
    let d = diagnostic(run("x = (\"😀\", 1 / 0)"), "E2-1");
    let Some(Loc::Text(loc)) = d.loc else { panic!("expected text location") };
    assert_eq!((loc.start.line, loc.start.col), (2, 11));
    record_equal!("errors", record.as_bytes())
}

// §§4.1.4, 4.3.2, 2.6.2
#[test]
fn load_once_and_freeze_bound_receivers() -> std::io::Result<()> {
    let (mut host, cfg) =
        setup("load(\"lib.lyk\", \"x\")\nload(\"./lib.lyk\", y=\"x\")\nz = x == y");
    let lib = VPath::new(cfg.entry_path().unwrap().root(), "lib.lyk").unwrap();
    host.insert_file(&lib, format!("{MARKER}x = [int(1.0)]\nadd = x.append\n_hidden = 0\n"))
        .unwrap();
    let result = evaluate(&host, &cfg).unwrap();
    assert_eq!(result.usage.modules, 2);
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.module.get("z").unwrap().as_bool(), Some(true));
    for body in ["load(\"lib.lyk\", \"x\")\nx[0] = 5", "load(\"lib.lyk\", \"add\")\nadd(1)"] {
        host.insert_file(&cfg.entry_path().unwrap(), format!("{MARKER}{body}\n")).unwrap();
        diagnostic(evaluate(&host, &cfg), "E2-6");
    }
    host.insert_file(&cfg.entry_path().unwrap(), format!("{MARKER}load(\"lib.lyk\", \"x\")\n"))
        .unwrap();
    host.insert_file(&lib, format!("{MARKER}load(\"main.lyk\", \"x\")\n")).unwrap();
    let d = diagnostic(evaluate(&host, &cfg), "E4-5");
    assert!(matches!(&d.context,Some(Context::ModuleLoad(stack)) if stack.len()==2));
    record_equal!("cycle", to_json(&d, &PlainSources).as_bytes())
}

#[test]
fn attribute_lookup_order() {
    let (mut host, cfg) = setup("");
    for (body, code) in [
        ("'a'.upper += 1/0", "E2-1"),
        ("x = 1\nx.missing += 1", "E2-11"),
        ("x: d.T = 1", "E2-2"),
        ("x: s.upper = 1", "E2-2"),
        ("x: s.upper.bad = 1", "E2-11"),
        ("x: d.get.bad = 1", "E2-11"),
        ("x: len.bad = 1", "E2-11"),
        ("x: um.bad = 1", "E2-11"),
        ("x: DBU.bad = 1", "E3-11"),
        ("x: GRID.bad = 1", "E3-11"),
        ("x: Unknown.T = 1", "E3-1"),
        ("x = list[d.T]", "E2-2"),
        ("x = list[s.upper]", "E2-2"),
        ("x = list[s.upper.bad]", "E2-11"),
    ] {
        let src = format!("{MARKER}d = {{'T': Box}}\ns = 'abc'\n{body}\n");
        host.insert_file(&cfg.entry_path().unwrap(), src).unwrap();
        diagnostic(evaluate(&host, &cfg), code);
    }
    for body in ["x: sel.all = 1", "x = list[sel.all]"] {
        assert!(matches!(run(body), Err(EvalError::NotImplemented("selection namespace"))));
    }
}

// §§3.4.2, 20.2.3. Operand failures precede binding, then phase checks.
#[test]
fn layout_signatures_during_module_load() {
    for body in [
        "place()",
        "place(1,2)",
        "place(layer=1)",
        "place(1,obj=2)",
        "place(1,x=1,x=2)",
        "set_bbox()",
        "set_bbox(x=1)",
        "set_bbox(1,box=2)",
        "gds_file()",
        "gds_file('a',{})",
        "gds_file('a',bad=1)",
        "gds_file('a',path='b')",
        "gds_file('a',layers={},layers={})",
    ] {
        diagnostic(run(body), "E3-8");
    }
    for body in ["place(1,layer=2)", "place(obj=1)", "set_bbox(box=1)", "f = set_bbox\nf(1)"] {
        diagnostic(run(body), "E3-6");
    }
    for body in [
        "gds_file('a.gds',layers={})",
        "gds_file(path='a',config={},root='',rename={},prefix='',layers={},dbu=1,md5='')",
    ] {
        diagnostic(run(body), "E3-7");
    }
    diagnostic(run("gds_file(1, 1/0)"), "E2-1");
    run("def f(x):\n    pass\nf(x=1)").unwrap();
    run("[1] * 2").unwrap();
}

#[test]
fn canonical_paths_and_snapshot_lifetime() {
    let (mut host, mut cfg) = setup("");
    let root = cfg.entry_path().unwrap().root();
    cfg = Config::new(VPath::new(root, "dir/main.lyk").unwrap());
    let link = VPath::new(root, "dir/lib.lyk").unwrap();
    host.insert_file(&cfg.entry_path().unwrap(), format!("{MARKER}load(\"lib.lyk\", \"n\")\n"))
        .unwrap();
    host.insert_file(&VPath::new(root, "other.lyk").unwrap(), format!("{MARKER}n = 2\n")).unwrap();
    host.insert_link(&link, "../other.lyk").unwrap();
    diagnostic(evaluate(&host, &cfg), "E4-1");
    cfg.roots.get_mut("workspace").unwrap().host_root = VPath::root_dir(root);
    cfg.entry_file = "dir/main.lyk".into();
    let first = evaluate(&host, &cfg).unwrap();
    host.insert_file(
        &VPath::new(root, "other.lyk").unwrap(),
        "from __future__ import laylark_1_0\nn = 4\n",
    )
    .unwrap();
    let d = diagnostic(evaluate(&host, &cfg), "E1-1");
    assert!(matches!(&d.context,Some(Context::ModuleLoad(stack)) if stack.len()==2));
    assert_eq!(first.module.get("n").unwrap().as_number().unwrap().to_i64(), Some(2));
}

// §5.6 is outside this development slice. Never return a successful
// generation or a fabricated language diagnostic.
#[test]
fn incomplete_features_are_explicit() {
    assert!(matches!(
        run("@cell(tech=BaseTech)\ndef f():\n    pass"),
        Err(EvalError::NotImplemented(_))
    ));
}

// §3.6.2. The hook can veto growth independently of the local ceiling.
#[test]
fn limits() -> std::io::Result<()> {
    let (host, mut cfg) = setup("x = 2 ** 127");
    let baseline = evaluate(&host, &cfg).unwrap().usage;
    cfg.limits.memory_bytes = baseline.memory_bytes;
    assert_eq!(evaluate(&host, &cfg).unwrap().usage, baseline);
    cfg.limits.memory_bytes -= 1;
    diagnostic(evaluate(&host, &cfg), "limit:memory");
    cfg.limits.memory_bytes += 1;
    diagnostic(
        evaluate_with_budget(&host, &cfg, &mut |u| u.memory_bytes < baseline.memory_bytes),
        "limit:memory",
    );
    cfg.limits.number_bits = 127;
    diagnostic(evaluate(&host, &cfg), "limit:number-size");
    let (host, mut cfg) = setup("while True:\n    pass");
    cfg.limits.steps = 12;
    let d = diagnostic(evaluate(&host, &cfg), "limit:steps");
    diagnostic(run(&format!("x = {}1", "1 + ".repeat(48))), "limit:depth");
    record_equal!("limit", to_json(&d, &PlainSources).as_bytes())
}

#[test]
fn repeated_blockers_charge_endpoints_and_unions() {
    let (host, mut cfg) = setup(
        "A=layer(1,0)\nB=layer(2,0)\nc=connectivity([A], stop={A:[B]*1024})\n\
         class T(BaseTech):\n    dbu=nm\n    grid=nm\n\
         @cell(name='top',tech=T)\ndef top():pass\n\
         @entry(tech=T,dbu=nm,grid=nm)\ndef main():place(top())",
    );
    let run = |cfg: &Config| {
        laylark_eval::generate(&host, cfg, &Default::default()).map(|g| g.evaluation)
    };
    let steps = run(&cfg).unwrap().usage.steps;
    cfg.limits.steps = 150;
    diagnostic(run(&cfg), "limit:steps");
    assert!(steps >= 1024 + 1023, "{steps} steps");
}

// §§3.7.4–5. Retain the last binding and the ordered ancestor sites.
#[test]
fn class_contract_locations() -> std::io::Result<()> {
    let mut record = String::new();
    for (source, code, line, col, related) in [
        (
            "class A:\n    def f(self, x): pass\nclass B(A):\n    def f(self, x): pass\ndef g(self, y): pass\nB.f = g",
            "E3-13",
            7,
            1,
            vec![3],
        ),
        (
            "class A:\n    def f(self, x): pass\nclass B:\n    def f(self, y): pass\nclass C(A,B): pass",
            "E3-13",
            6,
            1,
            vec![3, 5],
        ),
        ("class A:\n    x: int = 1\nclass B(A): pass\nB.x = 1\nB.x = 's'", "E2-2", 6, 1, vec![3]),
        (
            "class A:\n    def f(self, x:int=1): pass\nclass B(A):\n    def f(self, x=(2.0)): pass",
            "E2-2",
            5,
            20,
            vec![],
        ),
    ] {
        let d = diagnostic(run(source), code);
        let Loc::Text(loc) = d.loc.as_ref().unwrap() else { panic!() };
        assert_eq!((loc.start.line, loc.start.col), (line, col), "{source}");
        let lines = d
            .related
            .iter()
            .map(|r| {
                let Loc::Text(t) = &r.loc else { panic!() };
                t.start.line
            })
            .collect::<Vec<_>>();
        assert_eq!(lines, related);
        record.push_str(&format!("{code} {line} {col} {lines:?}\n"));
    }
    record_equal!("class-locations", record.as_bytes())
}

// §3.6.3. Comprehensions and literals share the insertion site. A
// failing value expression still precedes the key's hashability check.
#[test]
fn dictionary_key_locations() {
    let source = read_text("conformance/third_party/starlark-go/cases/dict-04.lyk")
        .replace("laylark_0_1", "laylark_0_2");
    for (body, code, line, col) in [
        (source.strip_prefix(MARKER).unwrap(), "E2-5", 7, 5),
        ("x = {\n    ([]): 42\n}", "E2-5", 3, 6),
        ("x = {1: 0,\n    1: 1}", "E2-10", 3, 5),
        ("x = {\n    k: fail('value') for k in [[]]}", "E2-9", 3, 8),
    ] {
        let d = diagnostic(run(body), code);
        let Loc::Text(loc) = d.loc.as_ref().unwrap() else { panic!() };
        assert_eq!((loc.start.line, loc.start.col), (line, col), "{body}");
    }
}

#[test]
fn resolved_load_slot_and_unused_sources() {
    let (mut host, cfg) = setup("load('lib.lyk', K='value')\nok = K == 42");
    let root = cfg.entry_path().unwrap().root();
    let path = |name: &str| VPath::new(root, name).unwrap();
    host.insert_file(&path("lib.lyk"), format!("{MARKER}value = 42\n")).unwrap();
    host.insert_file(&path("libs/ignored.lyk"), "unmarked ???\n").unwrap();
    let result = evaluate(&host, &cfg).unwrap();
    assert_eq!(result.module.get("ok").unwrap().as_bool(), Some(true));
}
