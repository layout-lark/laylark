//! Laylark 0.2 import grammar, lexical paths and resolution (§4.3).
use std::sync::Arc;

use laylark_diag::{Loc, RootId, VPath};
use laylark_syntax::*;

fn module(body: &str) -> ParsedFile {
    let text = format!("{FILE_MARKER}\n{body}\n");
    let path = VPath::new(RootId(0), "sub/input.lyk").unwrap();
    parse_v2(Source::new(path, Arc::from(text.into_bytes())), &ParseOptions::default())
}

fn syntax_error(body: &str, code: &str) {
    let file = module(body);
    assert!(file.module().is_none(), "{body}");
    assert_eq!(file.diagnostic.unwrap().code.as_str(), code, "{body}");
}

fn resolved(body: &str) -> Resolution {
    let file = module(body);
    assert!(file.diagnostic.is_none(), "{body}: {:?}", file.diagnostic);
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap()
}

#[test]
fn package_and_use_are_ordinary_identifiers() {
    let file = module("package(name='p')\nx = use('lib', version='1')");
    assert!(file.ast.as_ref().unwrap().info().imports.is_empty());
    let error = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
    assert_eq!(error.code.as_str(), "E3-1");
    for name in ["use", "package"] {
        for body in [
            format!("def {name}(x): return x\ny = {name}(1)"),
            format!("{name} = lambda x: x\nif True: {name}(1)"),
            format!("class C:\n    def {name}(self): pass\n    def f(self): return self.{name}()"),
            format!("def f({name}): return [lambda: {name}() for i in []]"),
            format!("load('m.lyk', '{name}')\n{name}()"),
            format!("@cell(tech=BaseTech, name='X{{{name}()}}')\ndef C({name}): pass"),
        ] {
            resolved(&body);
        }
    }
}

#[test]
fn only_direct_literal_items_in_python_argument_order() {
    for body in [
        r#"load("m.lyk", "A", "B", c="C")"#,
        r#"load("@pdk/tech.lyk", TechA="TechX")"#,
        "load('./_a.lyk', 'use', 'package', _x='X',)",
        "load('m.lyk', '_private', local='not an identifier')",
        "load('m.lyk', 'π', r'layer')",
    ] {
        resolved(body);
    }
    for body in [
        "load('m.lyk', c='C', 'A')",
        "load('m.lyk', *xs)",
        "load('m.lyk', **kw)",
        "load(*xs)",
        "load(**kw)",
        "load(f'm.lyk', 'A')",
        "load(path, 'A')",
        "load(('m.lyk'), 'A')",
        "load('m' '.lyk', 'A')",
        "load('m.lyk', b'A')",
        "load('m.lyk', f'A')",
        "load('m.lyk', 'A' + 'B')",
        "load('m.lyk', a=('A'))",
        "load('m.lyk', a='A' 'B')",
        "load('m.lyk', a=f'A')",
        "(load)('m.lyk', 'A')",
        "(load('m.lyk', 'A'))",
    ] {
        syntax_error(body, "E1-3");
    }
    for name in ["", "123", "def", "load", "ｌoad", "None", "True", "as", "a.b", "no space", "a-b"]
    {
        syntax_error(&format!("load('m.lyk', '{name}')"), "E1-3");
    }
    for body in ["load('./a.lyk')", "load('./a.lyk',)"] {
        syntax_error(body, "E4-1");
    }
}

#[test]
fn normalized_load_requires_its_own_line_and_cannot_be_an_alias() {
    for name in ["load", "ｌoad", "ｌｏａｄ"] {
        let call = format!("{name}(\"m.lyk\", \"A\")");
        resolved(&format!("{call}\nY = A"));
        syntax_error(&format!("load(\"m.lyk\", {name}=\"A\")"), "E1-3");
        for prefix in ["", "if True: ", "def f():\n    ", "class C:\n    if True: "] {
            syntax_error(&format!("{prefix}x = 1; {call}"), "E1-3");
            syntax_error(&format!("{prefix}{call}; x = A"), "E1-3");
            syntax_error(&format!("{prefix}{call};"), "E1-3");
        }
        syntax_error(&format!("if True: {call}"), "E4-1");
    }
}

#[test]
fn only_at_module_top_level() {
    for prefix in [
        "def f(): ",
        "class C: ",
        "if True: ",
        "for i in []: ",
        "while False: ",
        "class C:\n    def f(self): ",
        "x = ",
    ] {
        syntax_error(&format!("{prefix}load('m.lyk', 'A')"), "E4-1");
    }
}

#[test]
fn loads_are_file_local_and_cannot_be_redefined() {
    let r = resolved("load('./m.lyk', 'A', _B='B', C='C')\nB = _B\n_hidden = C");
    assert_eq!(r.module_exports().map(|(_, n)| n).collect::<Vec<_>>(), ["B"]);
    for body in [
        "load('a.lyk', 'A', A='B')",
        "load('a.lyk', A='A', A='B')",
        "load('a.lyk', 'A')\nload('b.lyk', 'A')",
        "load('a.lyk', 'A')\nif False: A = 1",
        "load('a.lyk', A='X')\ndef A(): pass",
        "A = 1\nload('a.lyk', 'A')",
    ] {
        let file = module(body);
        let err = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
        assert_eq!(err.code.as_str(), "E3-3", "{body}");
    }
    for name in ["ABSTRACT", "DBU", "GRID"] {
        for item in [format!("'{name}'"), format!("{name}='X'")] {
            let file = module(&format!("load('a.lyk', {item})"));
            let err = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
            assert_eq!(err.code.as_str(), "E3-12");
        }
    }
}

#[test]
fn path_errors_wait_for_execution() {
    for literal in [r#""/bad.lyk""#, r#""\x2fbad.lyk""#] {
        let file = module(&format!("x = 1 / 0\nload({literal}, \"A\")"));
        let checked = file.module().unwrap();
        let layout = resolve(checked, &ResolveOptions::default()).unwrap();
        let ast = file.ast.as_ref().unwrap();
        let [Import::Load { statement, path, symbols }] = ast.info().imports.as_slice() else {
            panic!("expected one load")
        };
        assert_eq!(*statement, ast.body()[2]);
        assert_eq!(symbols[0].local_name(&layout), Some("A"));
        let node = ast.expression(*path);
        assert!(matches!(&node.kind, Expr::String(value) if &**value == "/bad.lyk"));
        assert_eq!(file.source.slice(node.head.span), Some(literal.as_bytes()));
    }
    for (body, code, line) in [("x = missing", "E3-1", 2), ("def f(): pass\nf = 1", "E3-3", 3)] {
        let file = module(&format!("{body}\nload(\"/bad.lyk\", \"A\")"));
        let err = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap_err();
        assert_eq!(err.code.as_str(), code);
        assert!(matches!(&err.loc, Some(Loc::Text(loc)) if loc.start.line == line));
    }
    syntax_error("load('/bad.lyk', 'not a name')", "E1-3");
    syntax_error("load('/bad.lyk')", "E4-1");
}

#[test]
fn lexical_paths_distinguish_local_directories_slots_and_private_targets() {
    for (raw, expected, private) in [
        ("../lib.lyk", "./lib.lyk", false),
        ("./_internal/a.lyk", "./sub/_internal/a.lyk", false),
        ("./@pdk/a.lyk", "./sub/@pdk/a.lyk", false),
        ("@pdk/./a.lyk", "@pdk/a.lyk", false),
        ("@_slot-1/a.lyk", "@_slot-1/a.lyk", false),
        ("@0/_internal/a.lyk", "@0/_internal/a.lyk", true),
        ("@pdk/sub/_a.lyk", "@pdk/sub/_a.lyk", true),
    ] {
        let path = LoadPath::parse(raw).unwrap();
        assert_eq!(
            path.canonical_from_path(&VPath::new(RootId(0), "sub/in.lyk").unwrap()).as_deref(),
            Some(expected)
        );
        assert_eq!(path.crosses_private_path(), private);
        resolved(&format!("load('{raw}', 'A')"));
    }
    assert_eq!(
        LoadPath::parse("../x.lyk")
            .unwrap()
            .canonical_from_path(&VPath::new(RootId(0), "in.lyk").unwrap()),
        None
    );
    resolved("load('../../a.lyk', 'X')");
    for raw in [
        "",
        "/x.lyk",
        "C:/x.lyk",
        "a//x.lyk",
        ".git/x.lyk",
        "a.txt",
        "@bad",
        "@/x.lyk",
        "@-pdk/x.lyk",
        "@a.b/x.lyk",
        "@pdk//x.lyk",
        "@pdk/a/../x.lyk",
        "@pdk/C:/x.lyk",
        "@pdk/a/.git/x.lyk",
        "a\\x.lyk",
        "a\0x.lyk",
    ] {
        assert_eq!(LoadPath::parse(raw), None, "{raw:?}");
        resolved(&format!("load({raw:?}, 'X')"));
    }
}

#[test]
fn drive_prefix_only_applies_at_the_start_of_the_relative_path() {
    let root = VPath::root_dir(RootId(0));
    assert!(root.resolve("C:a.lyk").is_err());
    for prefix in ["", "@slot/"] {
        assert_eq!(LoadPath::parse(&format!("{prefix}C:a.lyk")), None);
        let raw = format!("{prefix}sub/i:cell.lyk");
        let path = LoadPath::parse(&raw).unwrap();
        assert_eq!(root.resolve(path.relative).unwrap().rel(), "sub/i:cell.lyk");
    }
}

#[test]
fn builder_checks_load_items_before_appending() {
    let mut b = ModuleBuilder::new_v2(BuildLimits::default());
    let bare = LoadItem { alias: None, symbol: "A" };
    let alias = LoadItem { alias: Some("local"), symbol: "B" };
    assert!(b.load("./a.lyk", &[]).is_err());
    assert!(b.load("@bad", &[bare]).is_err());
    assert!(b.load("./a.lyk", &[alias, bare]).is_err());
    assert!(b.load("./a.lyk", &[LoadItem { symbol: "def", ..bare }]).is_err());
    assert!(b.load("./a.lyk", &[LoadItem { alias: Some("ｌoad"), ..bare }]).is_err());
    b.load("@pdk/tech.lyk", &[bare, alias]).unwrap();
    let mut text = String::new();
    write_module(&b.finish(), &PrintOptions::default(), |chunk| {
        text.push_str(chunk);
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    let (marker, body) = text.split_once('\n').unwrap();
    assert_eq!(marker, "from __future__ import laylark_0_2");
    assert_eq!(body, "load(\"@pdk/tech.lyk\", \"A\", local=\"B\")\n");
    let result = resolved(body);
    assert!(result.module_exports().next().is_none());
}
