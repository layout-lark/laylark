//! Static binding checks against 3710592, independent of the Python oracle.
use std::sync::Arc;

use laylark_diag::{Diagnostic, Loc, RootId, VPath};
use laylark_syntax::*;

fn checked(body: &str) -> ParsedFile {
    let text = format!("{FILE_MARKER_V2}\n{body}");
    let source =
        Source::new(VPath::new(RootId(0), "names.lyk").unwrap(), Arc::from(text.into_bytes()));
    let file = parse_v2(source, &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{body}: {:?}", file.diagnostic);
    file
}

fn failure(body: &str, code: &str, line: u32) -> Box<Diagnostic> {
    let file = checked(body);
    let d = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    assert_eq!(d.code.as_str(), code, "{body}");
    let Some(Loc::Text(loc)) = &d.loc else { panic!() };
    assert_eq!(loc.start.line, line);
    d
}

#[test]
fn signature_name_order() -> std::io::Result<()> {
    use std::fmt::Write as _;
    let mut records = String::new();
    let mut differences = Vec::new();
    for case in include_str!("v2_signatures.txt").split("@@ ").skip(1) {
        let (header, body) = case.split_once('\n').unwrap();
        let (name, expected) = header.split_once(' ').unwrap();
        let file = checked(body);
        let actual = match resolve(file.module().unwrap(), &ResolveOptions::default()) {
            Ok(_) => "ok".to_owned(),
            Err(d) => {
                let Some(Loc::Text(loc)) = &d.loc else { panic!("{name}: {d:?}") };
                format!("{} {} {}", d.code.as_str(), loc.start.line, loc.start.col)
            }
        };
        if actual != expected {
            differences.push(format!("{name}: expected {expected}, got {actual}"));
        }
        writeln!(records, "{name} {actual}").unwrap();
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    laylark_testkit::record_equal!("v2/signatures", records.as_bytes())
}

#[test]
fn class_annotation_alias() -> std::io::Result<()> {
    let mut plans = Vec::new();
    for prefix in ["", "T = BaseTech\n"] {
        let file = checked(&format!(
            "{prefix}class A: pass\nclass C:\n    T = A\n    def f(self, x: T) -> T: return x"
        ));
        let result = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
        let ast = file.ast.as_ref().unwrap();
        let class = *ast.body().last().unwrap();
        let Stmt::Class { body, .. } = &ast.statement(class).kind else { panic!() };
        let Stmt::Assign(target, _) = &ast.statement(body[0]).kind else { panic!() };
        let written = result.target_binding(TreeId::MODULE, target[0]).unwrap();
        let refs =
            ast.expressions().filter_map(|(id, _)| result.type_reference(id)).collect::<Vec<_>>();
        assert_eq!(refs.len(), 2);
        for reference in refs {
            let TypeReference::Class(id) = reference else { panic!("{reference:?}") };
            let access = result.class_accesses[id.index()];
            assert_eq!(access.slot, written);
            if prefix.is_empty() {
                assert_eq!(access.fallback, None);
            } else {
                let Some(ClassFallback::Module(slot)) = access.fallback else { panic!() };
                assert_eq!(result.symbol(result.scopes[0].bindings[slot.index()].symbol), "T");
            }
            plans.push(access);
        }
    }
    laylark_testkit::record_equal!("v2/class-type-slots", format!("{plans:?}").as_bytes())
}

#[test]
fn class_fallback_and_builtin_priority() {
    let file = checked(concat!(
        "class T: pass\nBox = T\n",
        "class C:\n    early: T = T\n    T = BaseTech\n",
        "    BaseTech = T\n    Box = T\n    boxed: Box = Box\n",
        "    def build(self, x: BaseTech, y: T.Part) -> Box:\n",
        "        local: T = x\n        return y\n",
    ));
    let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let ast = file.ast.as_ref().unwrap();
    let roots =
        ast.expressions().filter_map(|(id, _)| layout.type_reference(id)).collect::<Vec<_>>();
    let [
        TypeReference::Class(early),
        TypeReference::Predeclared(boxed),
        TypeReference::Class(base),
        TypeReference::Class(path),
        TypeReference::Predeclared(ret),
        TypeReference::Module(local),
    ] = roots[..]
    else {
        panic!("{roots:?}")
    };
    let first = layout.class_accesses[early.index()];
    assert_eq!(first.fallback, Some(ClassFallback::Module(local)));
    assert_eq!(layout.class_accesses[path.index()], first);
    let Some(ClassFallback::Predeclared(p)) = layout.class_accesses[base.index()].fallback else {
        panic!()
    };
    assert_eq!(layout.predeclared[p.index()], "BaseTech");
    assert_eq!(boxed, ret);
    assert_eq!(layout.predeclared[boxed.index()], "Box");
    // The method signature sees the class. Its body has no lexical class parent.
    failure("class C:\n    T = BaseTech\n    def f(self):\n        x: T = 0", "E3-1", 5);
}

#[test]
fn abstract_annotation() {
    failure("def never_called():\n    x: ABSTRACT = 1", "E2-12", 3);
}

#[test]
fn removed_annotation() {
    for name in ["float", "dir", "getattr", "hasattr"] {
        let error = failure(&format!("def never_called():\n    x: {name} = 1"), "E2-8", 3);
        assert!(error.suggestion.is_some());
    }
    let file = checked(
        "class float: pass\ndef f(x: float): pass\nclass C:\n    dir = float\n    t: dir = float",
    );
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
}

#[test]
fn missing_annotation() {
    failure("def never_called():\n    x: Missing = 1", "E3-1", 3);
    failure("def f(x: Missing): pass", "E3-1", 2);
    failure("def f() -> Missing: pass", "E3-1", 2);
    failure("def f(Missing):\n    if False: x: Missing = 0", "E3-1", 3);
    failure("def f():\n    x: dict[str, Missing | float] = {}", "E3-1", 3);
    failure("x: dict[float, Missing] = {}", "E2-8", 2);
    failure("x: Missing = 0\nGRID = 1", "E3-12", 3);
}

#[test]
fn original_slots_without_package_binding() {
    let original = concat!(
        "class T: pass\n",
        "def f(list, T, x: list[T], *args: int, **kw: dict[str, num]) -> None:\n",
        "    x: tuple[Layer, ...] = ()\n",
        "    x = list[Box](x)\n",
        "    other: pkg.Class = x\n",
        "    return None\n",
    );
    let error = failure(original, "E3-1", 6);
    let Some(Loc::Text(loc)) = &error.loc else { panic!() };
    assert_eq!(loc.start.col, 12);
    assert_eq!(loc.span.end - loc.span.start, 3);
    failure("def f():\n    y: pkg.Unknown = 1", "E3-1", 3);
}

#[test]
fn template_grid() {
    failure(
        "@cell(tech=BaseTech, name=\"X{[GRID for GRID in [0]][0]}\")\ndef C(): pass",
        "E3-12",
        2,
    );
    let file = checked("@cell(tech=BaseTech, name=\"X{GRID}\")\ndef C(): pass");
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    failure(
        "x: ABSTRACT = 1\n@cell(tech=BaseTech, name=\"X{[GRID for GRID in [0]][0]}\")\ndef C(): pass",
        "E3-12",
        3,
    );
}
