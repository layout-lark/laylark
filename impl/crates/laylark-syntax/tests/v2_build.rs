use std::{convert::Infallible, sync::Arc};

use laylark_diag::{RootId, VPath};
use laylark_syntax::*;

fn parsed(text: &str) -> ParsedFile {
    let source =
        Source::new(VPath::new(RootId(0), "generated.lyk").unwrap(), Arc::from(text.as_bytes()));
    let file = parse_v2(source, &ParseOptions::default());
    assert!(file.diagnostic.is_none(), "{text}\n{:?}", file.diagnostic);
    file
}

#[test]
fn generated_interface_and_implementation_reparse_with_ranges() -> std::io::Result<()> {
    let mut module = ModuleBuilder::new_v2(BuildLimits::default());
    let b = module.syntax();
    let base = b.name("BaseTech").unwrap();
    let layer = b.type_name("Layer").unwrap();
    let placeholder = b.name("ABSTRACT").unwrap();
    let attr = b.name("metal").unwrap();
    let attr = b.annotated_assign(b.target(attr).unwrap(), layer, placeholder).unwrap();
    let ret = b.type_name("Structure").unwrap();
    let coords = b.container_type(ContainerType::VariadicTuple(layer)).unwrap();
    let text = b.type_name("str").unwrap();
    let mapping = b.container_type(ContainerType::Dict(text, coords)).unwrap();
    let none = b.type_name("None").unwrap();
    let optional = b.union_type(mapping, none).unwrap();
    let parameters = [
        AnnotatedParameter {
            parameter: BuildParameter { name: "cls", kind: ParameterKind::Normal, default: None },
            annotation: None,
        },
        AnnotatedParameter {
            parameter: BuildParameter {
                name: "xs",
                kind: ParameterKind::Normal,
                default: Some(none.expression()),
            },
            annotation: Some(optional),
        },
    ];
    let body = b.expression_statement(placeholder).unwrap();
    let decl = b
        .define_v2("via", &parameters, Some(ret), FunctionStyle::ClassCell(None), &[body])
        .unwrap();
    let interface = b.abstract_class("Interface", &[base], &[attr, decl]).unwrap();
    let parent = b.name("Interface").unwrap();
    let name = b.string("via_{arg_hash()}").unwrap();
    let flatten = b.boolean(true).unwrap();
    let args = [BuildArgument::Named("name", name), BuildArgument::Named("check_flatten", flatten)];
    let implementation = b
        .define_v2("via", &parameters, Some(ret), FunctionStyle::ClassCell(Some(&args)), &[])
        .unwrap();
    let concrete = b.class("Impl", &[parent], &[implementation]).unwrap();
    let duplicate = [args[1], args[1]];
    assert!(
        b.define_v2("bad", &parameters, None, FunctionStyle::ClassCell(Some(&duplicate)), &[])
            .is_err()
    );
    assert!(b.class("via", &[], &[decl]).is_err());
    assert!(b.define_v2("missing", &[], None, FunctionStyle::ClassCell(None), &[]).is_err());
    assert!(
        b.define_v2(
            "bad",
            &parameters,
            None,
            FunctionStyle::ClassCell(Some(&[BuildArgument::Named("tech", base)])),
            &[]
        )
        .is_err()
    );
    assert!(module.push(decl).is_err());
    module.push(interface).unwrap();
    module.push(concrete).unwrap();
    let mut out = String::new();
    let ranges = write_module(
        &module.finish(),
        &PrintOptions { record_ranges: true, ..PrintOptions::default() },
        |chunk| {
            out.push_str(chunk);
            Ok::<_, Infallible>(())
        },
    )
    .unwrap();
    assert!(out.contains(
        "@abstract\nclass Interface(BaseTech):\n    metal: Layer = ABSTRACT\n    @cell\n"
    ));
    assert!(out.starts_with("from __future__ import laylark_0_2\n"));
    assert!(out.contains("@cell(name=\"via_{arg_hash()}\", check_flatten=True)\n"));
    let occurrences = ranges
        .ranges
        .iter()
        .filter(|r| r.id == BuildId::Expression(optional.expression()))
        .map(|r| &out[r.span.start as usize..r.span.end as usize])
        .collect::<Vec<_>>();
    assert_eq!(occurrences, ["dict[str, tuple[Layer, ...]] | None"; 2]);
    let file = parsed(&out);
    let layout = resolve(file.module().unwrap(), &ResolveOptions::default()).unwrap();
    assert_eq!(layout.template_fields.len(), 1);
    laylark_testkit::record_equal!("v2/generated", format!("{out}{ranges:?}").as_bytes())
}

#[test]
fn regenerate_with_categories_and_replace_only_annotation_span() -> std::io::Result<()> {
    let text = format!("{FILE_MARKER_V2}\r\nx: int = [1, 1.0, 1e0, 0xFE]  # keep\r\n");
    let file = parsed(&text);
    let cst = file.cst.as_ref().unwrap();
    let ast = file.ast.as_ref().unwrap();
    let mut b = FragmentBuilder::default();
    let print = |b: &FragmentBuilder, id| {
        let mut out = String::new();
        write_fragment(
            b.fragment(Fragment::Expression(id)).unwrap(),
            FragmentPosition::default(),
            &PrintOptions::default(),
            |chunk| {
                out.push_str(chunk);
                Ok::<_, Infallible>(())
            },
        )
        .unwrap();
        out
    };
    let numbers = ast
        .expressions()
        .filter_map(|(_, e)| match e.kind {
            Expr::Number(n) => {
                let id = b.number_literal(n, cst).unwrap();
                Some(print(&b, id))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(numbers, ["1", "1.0", "1.0", "254"]);
    let id = ast.assignment_annotation(ast.body()[1]).unwrap();
    let range = ast.expression(id).head.span;
    let ty = b.type_name("num").unwrap();
    let list = b.container_type(ContainerType::List(ty)).unwrap();
    let mut edited = text.clone();
    edited.replace_range(range.start as usize..range.end as usize, &print(&b, list.expression()));
    assert_eq!(edited, text.replace(": int", ": list[num]"));
    parsed(&edited);
    laylark_testkit::record_equal!("v2/edit", format!("{edited}{numbers:?}").as_bytes())
}
