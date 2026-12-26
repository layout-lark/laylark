//! Discover physical layer aliases from a single evaluated technology binding.
use super::*;
use laylark_eval::GenerateOptions;
use laylark_syntax::{
    BuildArgument::{Named, Positional},
    Decorator, DecoratorKind, LoadItem, ModuleBuilder,
};
use memory::{Job, quoted};
use std::fmt::Write;

/// A public class export requested by a load from the workspace entry.
#[derive(Clone, Copy, Debug)]
pub struct TechClass<'a> {
    pub module: &'a str,
    pub symbol: &'a str,
}

#[derive(Debug)]
pub struct LayerDraft {
    /// Only unambiguous pairs can be handed to Options::layer_names directly.
    pub names: BTreeMap<Layer, String>,
    pub unresolved: Vec<Layer>,
    pub json: String,
}

// Bind an empty cell so W15 checks nominal compatibility and the effective
// technology, including redirects, before we inspect either class.
fn probe(api: TechClass<'_>, implementation: TechClass<'_>) -> Result<String> {
    let mut m = ModuleBuilder::new_v2(BuildLimits::default());
    for (class, alias) in [(api, "Api"), (implementation, "Impl")] {
        if !plan::public_identifier(class.symbol) {
            return Err(Error::InvalidOption);
        }
        m.load(class.module, &[LoadItem { symbol: class.symbol, alias: Some(alias) }])?;
    }
    let a = m.syntax();
    let interface = a.name("Api")?;
    let tech = a.name("Impl")?;
    let body = [a.pass()?];
    let args = [Named("name", a.string("LayerProbe")?), Named("tech", interface)];
    let cell = a.define(
        "Probe",
        &[],
        Some(Decorator { kind: DecoratorKind::Cell, arguments: &args }),
        &body,
    )?;
    let args = [
        Named("tech", tech),
        Named("dbu", a.attribute(tech, "dbu")?),
        Named("grid", a.attribute(tech, "grid")?),
    ];
    let root = emit::call(a, "Probe", &[])?;
    let place = emit::call(a, "place", &[Positional(root)])?;
    let stmt = a.expression_statement(place)?;
    let entry = a.define(
        "main",
        &[],
        Some(Decorator { kind: DecoratorKind::Entry, arguments: &args }),
        &[stmt],
    )?;
    m.push(cell)?;
    m.push(entry)?;
    Ok(render(m, &Options::default())?.0)
}

/// Draft a private mapping. Supply required GDS pairs to make missing names explicit.
pub fn draft_layer_names(
    env: &Environment,
    api: TechClass<'_>,
    implementation: TechClass<'_>,
    required: &[Layer],
) -> Result<LayerDraft> {
    if env.max_probe_runs == 0 {
        return Err(Error::Limit);
    }
    let api_path = plan::load_path(api.module)?;
    let impl_path = plan::load_path(implementation.module)?;
    let api = TechClass { module: &api_path, ..api };
    let implementation = TechClass { module: &impl_path, ..implementation };
    let mut job = Job::new(env)?;
    job.insert("main.lyk", probe(api, implementation)?.into_bytes().into())?;
    let module = laylark_eval::deliver(&job.host, &job.config, &GenerateOptions::default())
        .and_then(|d| d.outcome)
        .map_err(Error::Evaluation)?
        .evaluation
        .module;
    // A cell can bind a tuple of interfaces, but a draft selects one class.
    let class =
        |name| module.get(name).filter(|v| v.class_name().is_some()).ok_or(Error::InvalidInterface);
    let interface = class("Api")?;
    let concrete = class("Impl")?;
    let mut rows = BTreeMap::<Layer, BTreeSet<String>>::new();
    for &ld in required {
        rows.entry(ld).or_default();
    }
    let mut remaining = env.max_candidates;
    for (name, layer) in concrete.interface_layers(interface) {
        if !plan::layer_member(name) {
            continue;
        }
        remaining = remaining.checked_sub(1).ok_or(Error::Limit)?;
        if let Some(pair) = layer.physical() {
            rows.entry(pair).or_default().insert(name.to_owned());
        }
    }
    let mut draft =
        LayerDraft { names: BTreeMap::new(), unresolved: Vec::new(), json: String::new() };
    let mut out = manifest::Buffer::default();
    let id = |p: TechClass<'_>| {
        format!(r#"{{"module":{},"symbol":{}}}"#, quoted(p.module), quoted(p.symbol))
    };
    write!(
        out,
        r#"{{"format":"laylark-layer-names/2","schema_version":"0.2","interface":{},"implementation":{},"warning":"CONFIDENTIAL: private physical layer mapping. Review aliases before use.","layers":["#,
        id(api),
        id(implementation)
    )?;
    for (index, (ld, aliases)) in rows.into_iter().enumerate() {
        if index > 0 {
            out.write_char(',')?;
        }
        write!(out, r#"{{"gds":[{},{}],"name":"#, ld.0, ld.1)?;
        if aliases.len() == 1 {
            let name = aliases.into_iter().next().ok_or(Error::InvalidInterface)?;
            out.write_str(&quoted(&name))?;
            draft.names.insert(ld, name);
        } else {
            push(&mut draft.unresolved, ld)?;
            if aliases.is_empty() {
                out.write_str(r#"null,"note":"unmapped""#)?;
            } else {
                out.write_str(r#"null,"note":"choose an alias","aliases":["#)?;
                for (i, alias) in aliases.iter().enumerate() {
                    if i != 0 {
                        out.write_char(',')?;
                    }
                    out.write_str(&quoted(alias))?;
                }
                out.write_char(']')?;
            }
        }
        out.write_char('}')?;
    }
    out.write_str("]}\n")?;
    draft.json = out.0;
    Ok(draft)
}
