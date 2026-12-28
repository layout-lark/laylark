//! Native application boundary (I-14). Tool libraries do not depend on the CLI.

#![forbid(unsafe_code)]

#[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(not(target_arch = "wasm32"))]
mod cell;
#[cfg(not(target_arch = "wasm32"))]
mod commands;
#[cfg(not(target_arch = "wasm32"))]
mod compare;
#[cfg(not(target_arch = "wasm32"))]
mod config;
#[cfg(not(target_arch = "wasm32"))]
mod delivery;
#[cfg(not(target_arch = "wasm32"))]
mod diag;
#[cfg(not(target_arch = "wasm32"))]
mod format;
#[cfg(not(target_arch = "wasm32"))]
mod gds;
#[cfg(not(target_arch = "wasm32"))]
mod import;
#[cfg(not(target_arch = "wasm32"))]
mod input;
#[cfg(not(target_arch = "wasm32"))]
mod output;
#[cfg(not(target_arch = "wasm32"))]
mod publish;
#[cfg(not(target_arch = "wasm32"))]
mod render;
#[cfg(not(target_arch = "wasm32"))]
mod suite;
#[cfg(not(target_arch = "wasm32"))]
mod viewer;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let mut json = false;
    let mut options = true;
    args.retain(|arg| {
        if arg == "--" {
            options = false;
        }
        if options && arg == "--json" {
            json = true;
            false
        } else {
            true
        }
    });
    let args = args
        .into_iter()
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| output::Failure::usage("arguments must be UTF-8"));
    // Normalize prefixed E.5 input for the scene commands before raw service dispatch.
    let args = args.map(|mut args| {
        let prefix = commands::config_prefix(&args);
        if prefix > 0
            && let Some(parts) = args.get_mut(..=prefix)
            && parts.last().is_some_and(|s| matches!(s.as_str(), "view" | "serve" | "render"))
        {
            parts.rotate_right(1);
        }
        args
    });
    if let Ok(args) = &args
        && let Some(run) = commands::raw(args)
    {
        return std::process::ExitCode::from(run(&args[1..]) as u8);
    }
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let mut sink = output::Sink::new(json, &mut stdout, &mut stderr);
    let result = args.and_then(|args| commands::dispatch(&args, &mut sink));
    let code = sink.finish(result).unwrap_or(output::ExitCode::UsageOrHost);
    std::process::ExitCode::from(code as u8)
}

#[cfg(target_arch = "wasm32")]
fn main() {}
