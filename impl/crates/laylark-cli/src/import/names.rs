use super::mounts;
use crate::{
    input::split_path,
    output::{ExitCode, Failure, Reply, Sink},
    publish::{self, Staged},
};
use laylark_import::{Environment, TechClass, draft_layer_names};
use std::{collections::BTreeSet, fs, path::Path};

fn selector(s: &str) -> Result<TechClass<'_>, Failure> {
    let invalid = || Failure::usage("expected ./FILE.lyk:CLASS or @SLOT/FILE.lyk:CLASS");
    let (module, symbol) = s.rsplit_once(':').ok_or_else(invalid)?;
    if !(module.starts_with("./") || module.starts_with('@')) || symbol.starts_with('_') {
        return Err(invalid());
    }
    let mut builder = laylark_syntax::ModuleBuilder::new_v2(Default::default());
    builder
        .load(module, &[laylark_syntax::LoadItem { symbol, alias: Some("Selected") }])
        .map_err(|_| invalid())?;
    Ok(TechClass { module, symbol })
}

pub(super) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let (mut api, mut implementation, mut output) = (None, None, None);
    let mut roots = mounts::Roots::new();
    let mut env = Environment::default();
    let mut force = false;
    let mut seen = BTreeSet::new();
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        if !arg.starts_with("--") {
            return Err(Failure::usage(
                "unexpected layer-names argument, use --out FILE for a draft",
            ));
        }
        let (key, inline) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        if key != "--mount" && !seen.insert(key) {
            return Err(Failure::usage(format!("duplicate {key}")));
        }
        if arg == "--force" {
            force = true;
            continue;
        }
        let v = inline
            .or_else(|| iter.next().filter(|s| !s.starts_with('-')))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Failure::usage(format!("missing value for {key}")))?;
        let count = || v.parse::<u64>().map_err(|_| Failure::usage(format!("invalid {key}")));
        match key {
            "--interface" => api = Some(selector(v)?),
            "--impl" => implementation = Some(selector(v)?),
            "--mount" | "--workspace-root" => mounts::add(&mut roots, key, v)?,
            "--out" => {
                let (dir, _) = split_path(v)?;
                super::output_directory(dir)?;
                publish::spelling(Path::new(v))?;
                output = Some(v);
            }
            "--max-candidates" => env.max_candidates = count()?,
            "--max-probe-runs" => env.max_probe_runs = count()?,
            _ => return Err(Failure::usage(format!("invalid layer-names option {key:?}"))),
        }
    }
    let (Some(api), Some(implementation)) = (api, implementation) else {
        return Err(Failure::usage("expected --interface and --impl"));
    };
    if roots.is_empty() || (force && output.is_none()) {
        return Err(Failure::usage(
            "supply --mount or --workspace-root and use --force only with --out",
        ));
    }
    if let Some(name) = output {
        mounts::preflight(&roots, Path::new(name))?;
        let (dir, leaf) = split_path(name)?;
        publish::check_names(dir, std::iter::once(leaf))?;
        publish::check(Path::new(name), force, None)?;
    }
    mounts::load(&roots, &mut env)?;
    let draft = draft_layer_names(&env, api, implementation, &[]).map_err(super::failure)?;
    sink.progress(&format!(
        "CONFIDENTIAL: private layer mapping. Review unresolved aliases: {:?}",
        draft.unresolved
    ))?;
    if let Some(name) = output {
        let (dir, _) = split_path(name)?;
        fs::create_dir_all(dir)?;
        Staged::new(name.into(), draft.json.as_bytes(), force)?.commit(sink)?;
    }
    let line = if sink.json {
        let data = if output.is_none() { draft.json.trim_end() } else { "null" };
        format!(
            r#"{{"type":"result","status":"ok","unresolved":{},"draft":{data}}}"#,
            draft.unresolved.len()
        )
    } else if output.is_none() {
        draft.json.trim_end().to_owned()
    } else {
        String::new()
    };
    Ok(Reply { line, code: ExitCode::Success })
}
