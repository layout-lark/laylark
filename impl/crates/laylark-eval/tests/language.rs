use laylark_diag::VPath;
use laylark_eval::{Config, EvalError, Evaluation, Event, evaluate};
use laylark_host::{MemHost, RootKind};
use laylark_testkit::record_equal;

const HEADER: &str = "from __future__ import laylark_0_2\n";
fn run(src: &str) -> Result<Evaluation, EvalError> {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "work");
    let path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&path, format!("{HEADER}{src}\n")).unwrap();
    evaluate(&host, &Config::new(path))
}
fn logs(src: &str) -> String {
    run(src)
        .unwrap()
        .events
        .into_iter()
        .filter_map(|e| match e {
            Event::Print(s) => Some(s),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn check_err(src: &str, code: &str) {
    let err = run(src).unwrap_err();
    let EvalError::Diagnostic(d) = err else { panic!("{src}: {err:?}") };
    assert_eq!(d.code.as_str(), code, "{src}: {d:?}");
}

// §§3.1–3.4. Recursion, late-bound slots and expansion across a signature.
#[test]
fn calls_and_captures() -> std::io::Result<()> {
    let out = logs(
        r#"
def counter(n):
    def inc(x=1, *args, y, **kw):
        state[0] += x + y
        return (state[0], args, kw)
    state = [n]
    return inc
f = counter(7)
print(f(*[3, 4], y=5, **{"z": 9}), f(y=1))
def fact(n):
    if n < 2:
        return 1
    return n * fact(n - 1)
print(fact(10))
def outer(x):
    return lambda y: lambda z: x + y + z
print(outer(1)(2)(3))
fs = [lambda: i for i in range(4)]
print([f() for f in fs])
"#,
    );
    assert_eq!(out, "(15, (4,), {\"z\": 9}) (17, (), {})\n3628800\n6\n[3, 3, 3, 3]");
    record_equal!("closures", out.as_bytes())
}

// §§2.4.6, 3.2, 3.4.2. Only direct literal edges acquire labels.
#[test]
fn contracts_and_effects() -> std::io::Result<()> {
    let results = run(r#"
def f(x: list[dict[str, num]], *a: int, y: num | None = None, **kw: num) -> tuple[num, ...]:
    print(type(x[0]["a"]), type(kw["b"]), y)
    return (a[0], x[0]["a"])
print(f([{"a": 1}], 2, b=3))
int(1.0)
s: list[num] = [i for i in range(3)]
a = s[::-1] * 2
a.append(4)
print(type(a[-1]), a)
t = tuple[num, ...]([1,2])
print(type(t[0]))
"#)
    .unwrap();
    assert_eq!(
        results.events,
        [
            Event::Print("num num None".into()),
            Event::Print("(2, 1)".into()),
            Event::Warning(0),
            Event::Print("num [2, 1, 0, 2, 1, 0, 4]".into()),
            Event::Print("num".into())
        ]
    );
    record_equal!("contracts", format!("{:?}", results.events).as_bytes())
}

// §§2.3–2.5, 3.2. Iteration, ordering, mutation, formatting and slices.
#[test]
fn sequences() -> std::io::Result<()> {
    assert_eq!(
        logs("print('ab'.elems() == 'ab'.elems(), b'ab'.elems() == 'ab'.elems())"),
        "True False"
    );
    let out = logs(
        r#"
xs = []
for i, v in enumerate("abcd".elems()):
    if i == 1: continue
    if i == 3: break
    xs.append((v,i))
print(xs, list(range(9, 0, -2)[1:-1]), 2 * b"az", (3,)*2)
d = {i: i*i for i in range(4) if i != 2}
d |= {1.0: 7}
print(d.items(), sorted(d, key=lambda x: -x))
print(["中😀x"[::-1], "1,2,3".rsplit(",",1), b"ab"[::-1]])
print("{1}/{0} {x}".format(3,4,x=7), "%X" % (1<<80), f"{1/3}")
print(set([1,2,1]) ^ set([2,3]), list(zip([1,2],(4,5))))
"#,
    );
    assert_eq!(
        out,
        r#"[("a", 0), ("c", 2)] [7, 5, 3] azaz (3, 3)
[(0, 0), (1, 7), (3, 9)] [3, 1, 0]
["x\U0001f600\u4e2d", ["1,2", "3"], b"ba"]
4/3 7 100000000000000000000 1/3
set([1, 3]) [(1, 4), (2, 5)]"#
    );
    record_equal!("sequences", out.as_bytes())
}

// §§2.6, 3.3–3.6. Errors and resource limits must unwind cleanly.
#[test]
fn failures() {
    for (src, code) in [
        ("def f(a): pass\nf(1,a=1,b=1/0)", "E2-1"),
        ("def f(a: int): pass\nf(1.0,a=2)", "E3-8"),
        ("def f(*,a): pass\nf()", "E3-8"),
        ("def f(x: list[int]): pass\nf(*[[1]])", "E2-2"),
        ("def f(x: list[int]): pass\nx=[1]\nf(x)", "E2-2"),
        ("a: list[num] = []\nb=a\nb.extend([1,True])", "E2-2"),
        ("x: dict[str, int | None] = {}", "E2-2"),
        ("def f() -> int:\n    return 1.0\nf()", "E2-2"),
        ("def f():\n    print(v)\n    v=2\nf()", "E3-2"),
        ("a=[1]\nfor x in a:\n    a.append(0)", "E3-5"),
        ("d={1:2}\nsorted(d,key=lambda x: d.clear())", "E3-5"),
        ("def f(): return f()\nf()", "limit:depth"),
        ("'hello' * (1<<99)", "limit:memory"),
        ("[1][::0]", "E2-10"),
        ("[1][1.0:1/0]", "E2-1"),
        ("sum([1])", "E3-1"),
    ] {
        check_err(src, code)
    }
}

// §§4.1.1, 4.3.2, 5.7.1. The module can be on a different host root.
#[test]
fn mounted_entry_and_frozen_captures() {
    let mut host = MemHost::new();
    let ws = host.add_root(RootKind::Workspace, "workspace");
    let root = host.add_root(RootKind::Mounted, "pkgs");
    let path = |s| VPath::new(root, s).unwrap();
    let mut cfg = Config::new(path("pkg/sub/main.lyk"));
    cfg.roots.get_mut("workspace").unwrap().mounts.insert("helpers".into(), "lib".into());
    cfg.roots.insert("lib".into(), laylark_eval::MountedRoot::new(VPath::new(ws, "pkg").unwrap()));
    host.insert_file(&VPath::new(ws,"pkg/helper.lyk").unwrap(),format!("{HEADER}def make():\n    a=[]\n    return lambda: a.append(1)\nf=make()\nprivate=41\ndef read(): return private+1\n")).unwrap();
    for (body, ok) in [("print(read())", true), ("f()", false)] {
        host.insert_file(
            &cfg.entry_path().unwrap(),
            format!("{HEADER}load('@helpers/helper.lyk','f','read')\n{body}\n"),
        )
        .unwrap();
        let result = evaluate(&host, &cfg);
        if ok {
            assert_eq!(result.unwrap().events, [Event::Print("42".into())]);
        } else {
            assert!(matches!(result,Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E2-6"));
        }
    }
}

#[test]
fn optional_builtins() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "w");
    let mut cfg = Config::new(VPath::new(root, "main.lyk").unwrap());
    cfg.extra_builtins = true;
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!("{HEADER}print(sum(range(4)),isinstance(1,int),isinstance(1.0,int))\n"),
    )
    .unwrap();
    assert_eq!(evaluate(&host, &cfg).unwrap().events, [Event::Print("6 True False".into())]);
}

// §§3.4, 17.2.7. Effects are observed even if publication is aborted.
#[test]
fn effects_before_failure() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "w");
    let cfg = Config::new(VPath::new(root, "main.lyk").unwrap());
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!("{HEADER}print(1)\nint(4.0)\nprint(2)\nfail('stop')\nprint(3)\n"),
    )
    .unwrap();
    let mut seen = Vec::new();
    let result =
        laylark_eval::evaluate_with_events(&host, &cfg, &mut |_| true, &mut |event, warnings| {
            seen.push(match event {
                Event::Warning(i) => warnings[*i].code.as_str().to_string(),
                Event::Print(s) => s.clone(),
            })
        });
    assert!(matches!(result,Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E2-9"));
    assert_eq!(seen, ["1", "warning:int-from-num", "2"]);
}

// §§3.7.1–5. The common ancestor runs exactly once per concrete receiver.
#[test]
fn c3_receivers() -> std::io::Result<()> {
    let out = logs(
        r#"
v = 5
@abstract
class Root:
    v = v + 1
    len = len([1, 2])
    def read(cls: Root, x=v):
        return (cls.v, v, x, cls.len)
    alias = read
    def Root(self):
        print("root", self, self.read())
@abstract
class Left(Root):
    def Left(self): print("left", self)
@abstract
class Right(Root):
    v = 8
    def Right(self): print("right", self)
class Leaf(Left, Right):
    def Leaf(self): print("leaf", self)
saved = Leaf.alias
class Other(Root):
    v = 10
    prior = saved
    size = len
    get = lambda recv: recv.v
Leaf.v += 1
print(Other.prior(), Other.size([0]), Other.get(), type(saved), repr(saved))
"#,
    );
    assert_eq!(
        out,
        "(9, 5, 6, 2) 1 10 function <function read>\nleaf <class Leaf>\nleft <class Leaf>\nright <class Leaf>\nroot <class Leaf> (9, 5, 6, 2)\nroot <class Other> (10, 5, 6, 2)"
    );
    record_equal!("c3-receivers", out.as_bytes())
}

// §3.7.5. A single raw function receives different contracts per class.
// Saved methods see the final contract, saved defaults are never re-evaluated.
#[test]
fn effective_methods() -> std::io::Result<()> {
    let out = logs(
        r#"
def once():
    print("once")
    return 1
def common(cls, x=once()):
    print(type(x))
    return x
@abstract
class Continuous:
    pitch: num = ABSTRACT
    def read(self, x: num = 0) -> num: ABSTRACT
@abstract
class Discrete:
    def read(self, x: int = 0) -> int: ABSTRACT
class C(Continuous):
    pitch = 1
    read = common
    def C(self):
        print(type(self.pitch), type(saved()), type(common(self)))
saved = C.read
class D(Discrete):
    read = common
    def D(self):
        print(type(self.read()))
print(type(C.pitch))
"#,
    );
    assert_eq!(out, "once\nint\nnum\nint\nnum num int\nint\nint");
    record_equal!("effective-methods", out.as_bytes())
}

// §§2.1.7, 2.3.4, 3.1.10, I.2. Distinguish the prelude class from
// same-spelling module slots and from subscripted container types.
#[test]
fn class_types_and_prelude() -> std::io::Result<()> {
    let out = logs(
        r#"
class P(BaseTech):
    dbu = nm
    grid = 5 * nm
    def P(self: P): print("checked", self)
class Names:
    Interface = BaseTech
    target: Interface = P
x: Names.Interface = P
m: LayerMap = x.layer_map
print(type(x), x, type(m), m, bool(m), len(m), list(m), x.connectivity, x.tool_config)
c = list[Box]
print(type(c), str(c), repr(c), c(), list[Names.Interface], dict[str, list[int]], tuple[()])
print("½".isdigit(), "²".isdigit(), "９".isdigit(), "\x1c\x1f".isspace())
s = "\x1ca\x1db\x1ec\x1f"
print(s.strip().split(), s.rsplit(None, 1)[1])
"#,
    );
    assert_eq!(
        out,
        "class <class P> layer_map layer_map({}) False 0 [] None None\ntype <type list[Box]> <type list[Box]> [] <type list[BaseTech]> <type dict[str, list[int]]> <type tuple[()]>\nFalse True True True\n[\"a\", \"b\", \"c\"] c\nchecked <class P>"
    );
    assert_eq!(logs("class BaseTech: pass\nx: BaseTech = BaseTech\nprint(x)"), "<class BaseTech>");
    record_equal!("prelude-classes", out.as_bytes())
}

#[test]
fn class_errors() {
    for (src, code) in [
        ("x: BaseTech = 1\nBaseTech = 123", "E3-2"),
        ("BaseTech = 123\nx: BaseTech = 1", "E2-2"),
        ("class X(BaseTech): pass", "E2-12"),
        ("class X(BaseTech):\n    dbu=2\n    grid=3", "E2-9"),
        ("class X(BaseTech):\n    dbu=0\n    grid=1", "E2-9"),
        ("class X(int, fail('all bases first')): pass", "E2-9"),
        ("class X(Box): pass", "E2-2"),
        ("class X: pass\nY=X\nclass Z(Y, X): pass", "E3-9"),
        (
            "class X: pass\nclass Y: pass\nclass A(X,Y): pass\nclass B(Y,X): pass\nclass C(A,B): pass",
            "E3-9",
        ),
        ("class X: pass\nX()", "E2-2"),
        ("class X: pass\nX == X", "E2-5"),
        ("class X: pass\n{X: 1}", "E2-5"),
        ("class X: pass\nX.missing", "E2-11"),
        ("@abstract\nclass X:\n    a = ABSTRACT\n    b = a", "E2-12"),
        ("@abstract\nclass X:\n    def a(self): ABSTRACT\n    b = a", "E2-12"),
        ("@abstract\nclass X:\n    a = ABSTRACT\nclass Y:\n    a = 1\nclass Z(X,Y): pass", "E2-12"),
        ("class X:\n    def f(self: int): pass", "E2-2"),
        ("class X:\n    def X(self): self.a = 1", "E3-10"),
        ("class X:\n    a = []\n    def X(self): self.a.append(1)", "E2-6"),
        ("class X:\n    a: int = 1\nX.a = 'bad'", "E2-2"),
        ("class X:\n    def f(self): pass\nclass Y(X):\n    f = 1", "E2-2"),
        ("class X:\n    def f(self, x): pass\nclass Y(X):\n    def f(self, x:int): pass", "E3-13"),
        ("class X:\n    def f(self,*a,**k): pass\nclass Y(X):\n    def f(self,*a): pass", "E3-13"),
        (
            "class X:\n    def f(self, *, a): pass\nclass Y(X):\n    def f(self, *, a=0): pass",
            "E3-13",
        ),
        (
            "class X:\n    def f(self, x:list[int]=[]): pass\nclass Y(X):\n    def f(self,x=[]): x.append(1)\n    def Y(self): self.f()",
            "E2-6",
        ),
    ] {
        check_err(src, code);
    }
}

// §§3.7.3–5 and 4.3. The active module controls writes even inside
// imported helpers, while the declaring program supplies default ASTs.
#[test]
fn imported_class_contracts() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "w");
    let path = |s| VPath::new(root, s).unwrap();
    let cfg = Config::new(path("main.lyk"));
    let library = r#"
@abstract
class Interface:
    def take(self, x:list[num]=[]): ABSTRACT
def install(cls):
    cls.take = take
def take(self, x=[1]):
    return x
def denied():
    Interface.bad = 42
"#;
    host.insert_file(&path("pkgs/api/a.lyk"), format!("{HEADER}{library}")).unwrap();
    let main = r#"load("./pkgs/api/a.lyk","Interface","install","denied")
class Impl(Interface):
    def Impl(self):
        print(type(saved()[0]))
install(Impl)
saved = Impl.take
x: Interface = Impl
"#;
    host.insert_file(&cfg.entry_path().unwrap(), format!("{HEADER}{main}")).unwrap();
    let result = evaluate(&host, &cfg).unwrap();
    assert_eq!(result.events, [Event::Print("num".into())]);
    let class = result.module.get("Impl").unwrap();
    assert!(class.is_frozen());
    let api = result.module.get("Interface").unwrap();
    assert!(api.member("take").is_none());
    for method in [class.member("take").unwrap(), result.module.get("saved").unwrap()] {
        assert_eq!(method.function_name(), Some("take"));
        let default = method.default_value(0).unwrap();
        assert!(default.is_frozen());
        assert_eq!(default.item(0).unwrap().type_name(), "num");
    }
    host.insert_file(&cfg.entry_path().unwrap(), format!("{HEADER}{main}denied()\n")).unwrap();
    assert!(
        matches!(evaluate(&host, &cfg),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E3-10")
    );
}

#[test]
fn static_slots_streaming_range_and_literal_cache() {
    // 1. Nested closures, late-binding capture, shadowing, and cross-frame reads.
    let out = logs(
        r#"
x = 100
def outer(a):
    x = a + 1
    fs = [lambda: (x, i) for i in range(3)]
    x = a + 2
    def inner(b):
        return x + b
    return (inner(5), [f() for f in fs])
print(outer(10), x)
"#,
    );
    assert_eq!(out, "(17, [(12, 2), (12, 2), (12, 2)]) 100");
    // Unbound local still raises E3-2 even when module global has same name.
    check_err("x = 1\ndef f():\n    y = x\n    x = 2\n    return y\nf()", "E3-2");
    // Local annotated variable enforces type and rejects conflicting re-annotation.
    check_err("def f():\n    v: int = 1\n    v = 'bad'\nf()", "E2-2");
    check_err("def f():\n    v: int = 1\n    v: str = 'ok'\nf()", "E2-2");

    // 2. Streaming range() does not pre-allocate huge ranges and handles boundaries across i64::MAX.
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "w");
    let mut cfg = Config::new(VPath::new(root, "main.lyk").unwrap());
    cfg.limits.memory_bytes = 2 * 1024 * 1024;
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!(
            "{HEADER}\
acc = []
for i in range(1000000000000):
    if i == 5:
        break
    acc.append(i)
neg = [i for i in range(10, 0, -3)]
empty = [i for i in range(5, 0, 1)]
big_start = 2 ** 63 - 2
across_i64 = [i - big_start for i in range(big_start, big_start + 6, 2)]
huge_step = [i // (10 ** 18) for i in range(0, 3 * (10 ** 18), 10 ** 18)]
print(acc, neg, empty, across_i64, huge_step)
"
        ),
    )
    .unwrap();
    let ev = evaluate(&host, &cfg).unwrap();
    assert_eq!(
        ev.events,
        [Event::Print("[0, 1, 2, 3, 4] [10, 7, 4, 1] [] [0, 2, 4] [0, 1, 2]".into())]
    );

    // 3. Literal cache respects custom number_bits and does not fail on dead branches.
    let mut small_cfg = Config::new(VPath::new(root, "bits.lyk").unwrap());
    small_cfg.limits.number_bits = 16;
    host.insert_file(
        &small_cfg.entry_path().unwrap(),
        format!(
            "{HEADER}\
if False:
    too_big = 1000000
total = 0
for _ in range(4):
    total += 1000 + 0.25
print(total, 'ok' == 'ok')
"
        ),
    )
    .unwrap();
    let ev = evaluate(&host, &small_cfg).unwrap();
    assert_eq!(ev.events, [Event::Print("4001 True".into())]);

    host.insert_file(&small_cfg.entry_path().unwrap(), format!("{HEADER}x = 1000000\n")).unwrap();
    assert!(
        matches!(evaluate(&host, &small_cfg), Err(EvalError::Diagnostic(d)) if d.code.as_str() == "limit:number-size")
    );

    // 4. Streaming range() charges one step per yielded element (matching materialized items()).
    // Difference vs `xs = list(range(n))` is a constant 2 steps (1 statement + 1 list() call)
    // independent of n.
    for n in [10usize, 100usize] {
        let range_ev = {
            let cfg = Config::new(VPath::new(root, &format!("r1_{n}.lyk")).unwrap());
            host.insert_file(
                &cfg.entry_path().unwrap(),
                format!("{HEADER}acc = 0\nfor i in range({n}):\n    acc += i\nprint(acc)\n"),
            )
            .unwrap();
            evaluate(&host, &cfg).unwrap()
        };
        let list_ev = {
            let cfg = Config::new(VPath::new(root, &format!("r2_{n}.lyk")).unwrap());
            host.insert_file(
                &cfg.entry_path().unwrap(),
                format!("{HEADER}xs = list(range({n}))\nacc = 0\nfor i in xs:\n    acc += i\nprint(acc)\n"),
            )
            .unwrap();
            evaluate(&host, &cfg).unwrap()
        };
        assert_eq!(range_ev.events, list_ev.events);
        assert_eq!(list_ev.usage.steps - range_ev.usage.steps, 2);
    }

    // 5. Static lexical slot frames charge upfront memory for dead-branch local slots.
    let mut dead_body = String::from("def f():\n    if False:\n");
    for k in 0..200 {
        dead_body.push_str(&format!("        v{k} = {k}\n"));
    }
    dead_body.push_str("    return 0\nfor _ in range(500):\n    f()\n");
    let mut tight_cfg = Config::new(VPath::new(root, "dead_slots.lyk").unwrap());
    tight_cfg.limits.memory_bytes = 512 * 1024;
    host.insert_file(&tight_cfg.entry_path().unwrap(), format!("{HEADER}{dead_body}")).unwrap();
    let err = evaluate(&host, &tight_cfg).unwrap_err();
    assert!(
        matches!(err, EvalError::Diagnostic(ref d) if d.code.as_str() == "limit:memory"),
        "dead-branch lexical slots must enforce memory budget, got {err:?}"
    );
}

#[test]
fn e2_2_diagnostics_report_context_expected_and_actual_types() {
    let e2_2_msg = |src: &str| {
        let mut host = MemHost::new();
        let root = host.add_root(RootKind::Workspace, "w");
        let cfg = Config::new(VPath::new(root, "main.lyk").unwrap());
        host.insert_file(&cfg.entry_path().unwrap(), format!("{HEADER}{src}")).unwrap();
        match evaluate(&host, &cfg) {
            Err(EvalError::Diagnostic(d)) => {
                assert_eq!(d.code.as_str(), "E2-2", "expected E2-2 for:\n{src}\ngot: {d:?}");
                d.message
            }
            other => panic!("expected E2-2 diagnostic for:\n{src}\ngot: {other:?}"),
        }
    };

    // Parameter type mismatch (int vs num, union, class).
    let msg = e2_2_msg("def f(cols: int):\n    return cols\nf(2.0)\n");
    assert!(
        msg.contains("parameter `cols`") && msg.contains("expected int") && msg.contains("got num"),
        "unexpected parameter E2-2 message: {msg}"
    );

    let msg = e2_2_msg("def g(val: int | str):\n    return val\ng(1.5)\n");
    assert!(
        msg.contains("parameter `val`")
            && msg.contains("expected int | str")
            && msg.contains("got num"),
        "unexpected union parameter E2-2 message: {msg}"
    );

    let msg = e2_2_msg("class Base: pass\ndef h(t: Base):\n    return t\nh(1)\n");
    assert!(
        msg.contains("parameter `t`") && msg.contains("expected Base") && msg.contains("got int"),
        "unexpected class parameter E2-2 message: {msg}"
    );

    // Default value, return value, and annotated assignment contexts.
    let msg = e2_2_msg("def f(n: int = 1.5):\n    return n\n");
    assert!(
        msg.contains("default for parameter `n`")
            && msg.contains("expected int")
            && msg.contains("got num"),
        "unexpected default E2-2 message: {msg}"
    );

    let msg = e2_2_msg("def f() -> int:\n    return 2.5\nf()\n");
    assert!(
        msg.contains("return value") && msg.contains("expected int") && msg.contains("got num"),
        "unexpected return E2-2 message: {msg}"
    );

    let msg = e2_2_msg("count: int = 3.0\n");
    assert!(
        msg.contains("assignment to `count`")
            && msg.contains("expected int")
            && msg.contains("got num"),
        "unexpected assignment E2-2 message: {msg}"
    );

    // Binary, unary, comparison, membership, and indexing operator mismatches.
    let msg = e2_2_msg("x = 'abc' + 1\n");
    assert!(
        msg.contains("`+`") && msg.contains("str") && msg.contains("int"),
        "unexpected `+` E2-2 message: {msg}"
    );

    let msg = e2_2_msg("x = 1.5 & 1\n");
    assert!(
        msg.contains("`&`") && msg.contains("num") && msg.contains("int"),
        "unexpected `&` E2-2 message: {msg}"
    );

    let msg = e2_2_msg("x = 'a' < 1\n");
    assert!(
        msg.contains("`<`") && msg.contains("str") && msg.contains("int"),
        "unexpected `<` E2-2 message: {msg}"
    );

    let msg = e2_2_msg("x = 1 in 'abc'\n");
    assert!(
        msg.contains("`in`") && msg.contains("int") && msg.contains("str"),
        "unexpected `in` E2-2 message: {msg}"
    );

    let msg = e2_2_msg("x = ~1.5\n");
    assert!(
        msg.contains("unary `~`") && msg.contains("num"),
        "unexpected unary `~` E2-2 message: {msg}"
    );

    let msg = e2_2_msg("x = [1, 2][1.0]\n");
    assert!(msg.contains("int") && msg.contains("num"), "unexpected index E2-2 message: {msg}");

    let msg = e2_2_msg("x = range(2.0)\n");
    assert!(
        msg.contains("expected int") && msg.contains("got num"),
        "unexpected range() E2-2 message: {msg}"
    );
}
