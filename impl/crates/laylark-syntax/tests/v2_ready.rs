//! I-09 v2 handoff checks with Laylark 0.2 markers.
use std::{fmt::Write as _, sync::Arc};

use laylark_diag::{Loc, RootId, VPath};
use laylark_syntax::*;

fn parse_bytes(bytes: Vec<u8>) -> ParsedFile {
    let path = VPath::new(RootId(0), "input.lyk").unwrap();
    parse_v2(Source::new(path, Arc::from(bytes)), &ParseOptions::default())
}

#[test]
fn frozen_prelude_and_default_names() -> std::io::Result<()> {
    let Some(bytes) = laylark_testkit::try_read_bytes("prototype/laylark/prelude/prelude.lyk")
    else {
        return Ok(());
    };
    assert_eq!(bytes.len(), 1191);
    assert!(!bytes.contains(&b'\r'));
    let file = parse_bytes(
        String::from_utf8(bytes).unwrap().replace("laylark_0_1", "laylark_0_2").into_bytes(),
    );
    assert!(file.diagnostic.is_none(), "{:?}", file.diagnostic);
    let ast = file.ast.as_ref().unwrap();
    let [_, _, base] = *ast.body() else { panic!() };
    assert!(ast.is_abstract_class(base));
    let Stmt::Class { name, .. } = &ast.statement(base).kind else { panic!() };
    let cst = file.cst.as_ref().unwrap();
    assert_eq!(name.text(cst), "BaseTech");
    let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let mut names = predeclared_v2().collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(layout.predeclared, names);
    let mut original = Vec::new();
    cst.write_original(|chunk| std::io::Write::write_all(&mut original, chunk))?;
    assert_eq!(original, file.source.bytes());
    laylark_testkit::record_equal!("v2/prelude", &original)
}

#[test]
fn each_name_literal_is_checked_before_dynamic_binding() -> std::io::Result<()> {
    let mut record = String::new();
    for invalid in ["'{}'", "'bad}'", "'{x:2}'", "42"] {
        for args in [format!("name={invalid}, name='ok'"), format!("name='ok', name={invalid}")] {
            let text = format!("{FILE_MARKER_V2}\n@cell(tech=BaseTech, {args})\ndef C(x): pass\n");
            let file = parse_bytes(text.into_bytes());
            let diagnostic = file.diagnostic.as_ref().unwrap();
            assert_eq!(diagnostic.code.as_str(), "E5-3");
            let Some(Loc::Text(loc)) = &diagnostic.loc else { panic!() };
            assert_eq!(file.source.slice(loc.span).unwrap(), invalid.as_bytes());
            assert!(file.module().is_none());
            writeln!(record, "{diagnostic:?}").unwrap();
        }
    }
    let args = ["name = ('α{x}')", "tech=BaseTech", "name  =  'β{x}'"];
    let text = format!("{FILE_MARKER_V2}\n@cell({})\ndef C(x): pass\n", args.join(",\n  "));
    let file = parse_bytes(text.into_bytes());
    resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Def(def) = &ast.statement(ast.body()[1]).kind else { panic!() };
    let Expr::Call { args: actual, .. } = &ast.expression(def.decorators[0]).kind else { panic!() };
    assert_eq!(actual.len(), args.len());
    for (arg, expected) in actual.iter().zip(args) {
        let span = arg.named_span(ast).unwrap();
        assert_eq!(file.source.slice(span).unwrap(), expected.as_bytes());
        writeln!(record, "{span:?}").unwrap();
    }
    laylark_testkit::record_equal!("v2/name-arguments", record.as_bytes())
}

#[test]
fn special_argument_order_and_loading_boundary() -> std::io::Result<()> {
    let mut record = String::new();
    for line in include_str!("v2_arguments.txt").lines().filter(|s| !s.starts_with('#')) {
        let (expected, case) = line.split_once('|').unwrap();
        let suffix = if case.starts_with('@') { "\ndef C(): pass" } else { "" };
        let file = parse_bytes(format!("{FILE_MARKER_V2}\n{case}{suffix}\n").into_bytes());
        let status = if let Some(module) = file.module() {
            if case.starts_with('@') && case.contains("**") {
                let ast = file.ast.as_ref().unwrap();
                let Stmt::Def(def) = &ast.statement(ast.body()[1]).kind else { panic!() };
                let Expr::Call { args, .. } = &ast.expression(def.decorators[0]).kind else {
                    panic!()
                };
                assert!(matches!(args.last(), Some(Argument::DoubleStar(_))), "{case}");
            }
            resolve(module, &ResolveOptions::default()).err().map(|d| ("resolve", d))
        } else {
            Some(("parse", file.diagnostic.unwrap()))
        };
        let actual = match status {
            Some((phase, d)) => {
                let Some(Loc::Text(loc)) = &d.loc else { panic!() };
                format!("{phase} {} {}:{}", d.code.as_str(), loc.start.line, loc.start.col)
            }
            None => "ok".to_owned(),
        };
        assert_eq!(actual, expected, "{case}");
        writeln!(record, "{case}|{actual}").unwrap();
    }
    laylark_testkit::record_equal!("v2/argument-order", record.as_bytes())
}

#[test]
fn argument_ranges_exclude_trailing_trivia_and_expansions() {
    let text = format!("{FILE_MARKER_V2}\nf(*args, a = (1) # comment\n, b=2 \\\n, **kwargs)\n");
    let file = parse_bytes(text.into_bytes());
    let ast = file.ast.as_ref().unwrap();
    let Stmt::Expr(call) = ast.statement(ast.body()[1]).kind else { panic!() };
    let Expr::Call { args, .. } = &ast.expression(call).kind else { panic!() };
    assert!(matches!(
        &**args,
        [Argument::Star(_), Argument::Named(..), Argument::Named(..), Argument::DoubleStar(_)]
    ));
    let spans = args
        .iter()
        .map(|a| a.named_span(ast).map(|span| file.source.slice(span).unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(spans, [None, Some(b"a = (1)".as_slice()), Some(b"b=2".as_slice()), None]);
}

#[test]
fn load_symbols_share_the_resolvers_module_slots() -> std::io::Result<()> {
    let text = format!(
        "{FILE_MARKER_V2}\nx = 1\nload('./a.lyk', 'K', K='other')\ny = K\nload('./b.lyk', alias='K')\n"
    );
    let file = parse_bytes(text.into_bytes());
    let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    let ast = file.ast.as_ref().unwrap();
    let mut record = String::new();
    let mut names = Vec::new();
    for import in &ast.info().imports {
        let Import::Load { symbols, .. } = import;
        for item in symbols {
            let slot = item.slot(&layout).unwrap();
            let local = item.local_name(&layout).unwrap();
            let binding = layout.scopes[ScopeId::MODULE.index()].bindings[slot.index()];
            assert_eq!(binding.kind, BindingKind::Load);
            assert_eq!(layout.symbol(binding.symbol), local);
            names.push((local, slot.index()));
            writeln!(record, "{local} {slot:?} {:?}", item.alias).unwrap();
        }
    }
    assert_eq!(names, [("K", 1), ("K", 2), ("alias", 4)]);
    let Stmt::Assign(_, read) = ast.statement(ast.body()[3]).kind else { panic!() };
    let Some(Reference::Module(slot)) = layout.tree(TreeId::MODULE).reference(read) else {
        panic!()
    };
    assert_eq!(slot.index(), names[1].1);
    laylark_testkit::record_equal!("v2/load-slots", record.as_bytes())
}
