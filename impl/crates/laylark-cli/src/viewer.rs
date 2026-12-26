//! Raw service ownership: only the launch URL goes to stdout.
use crate::output::{ExitCode, Failure};
use std::{
    io::{self, Write},
    process::Command,
};
pub(crate) fn run(args: &[String]) -> ExitCode {
    launch(args, false)
}
pub(crate) fn serve(args: &[String]) -> ExitCode {
    launch(args, true)
}
fn launch(args: &[String], headless: bool) -> ExitCode {
    match start(args, headless) {
        Ok(()) => ExitCode::Success,
        Err(err) => {
            let mut out = io::sink();
            let mut stderr = io::stderr().lock();
            let mut sink = crate::output::Sink::new(false, &mut out, &mut stderr);
            sink.finish(Err(err)).unwrap_or(ExitCode::UsageOrHost)
        }
    }
}
fn start(args: &[String], headless: bool) -> Result<(), Failure> {
    use crate::config::Source;
    use laylark_serve::{Config, EvaluationFailure, Server};
    let (actions, doc) = crate::config::read("view", args)?;
    let mut options = doc.viewer;
    options.checker = Some(laylark_serve::offline_checker!(laylark_check));
    let launch = laylark_serve::secret()?;
    // Never look in the process working directory for executable content.
    let candidate = match &actions.ui_dir {
        Some(dir) => Some(laylark_serve::ui_root(dir)?),
        None => std::env::current_exe()
            .ok()
            .and_then(|exe| laylark_serve::ui_root(&exe.parent()?.join("viewer/ui")).ok()),
    };
    let start_server = |assets: Option<std::path::PathBuf>| {
        // Include config fragments consumed by the CLI before constructing
        // an in-memory E.5 document. The service checks every actual grant.
        if let Some(dir) = &assets {
            for file in &actions.input_files {
                if std::fs::canonicalize(file)?.starts_with(dir) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
            }
        }
        let mut config = Config { assets, ..Default::default() };
        config.bind.set_port(actions.port.unwrap_or(0));
        match &doc.source {
            Source::Envelope(file) => Server::design_envelope_bytes(
                config,
                file.clone(),
                doc.bytes.clone(),
                options.clone(),
                actions.envelope.clone(),
                launch,
            ),
            Source::Gds(file) => Server::gds_with_options(
                config,
                file.clone(),
                launch,
                laylark_serve::GdsOptions {
                    workers: actions.workers,
                    cache: actions.viewer_cache.as_ref().map(|dir| laylark_serve::GdsCacheConfig {
                        dir: dir.clone(),
                        max_bytes: actions.cache_max_bytes.unwrap_or(1 << 30),
                    }),
                    ..Default::default()
                },
            ),
            Source::Watched(file) => {
                Server::design_config(config, file.clone(), options.clone(), launch)
            }
            Source::File(entry) => {
                Server::design_with(config, entry.clone(), options.clone(), launch)
            }
            Source::Document => Server::design_document(
                config,
                doc.base.clone(),
                doc.bytes.clone(),
                options.clone(),
                launch,
            ),
        }
    };
    let optional = actions.ui_dir.is_none() && candidate.is_some();
    let mut notice = candidate.is_none();
    let server = start_server(candidate)
        .or_else(|e| {
            if optional && e.kind() == io::ErrorKind::InvalidInput {
                notice = true;
                start_server(None)
            } else {
                Err(e)
            }
        })
        .map_err(|e| match e.downcast::<EvaluationFailure>() {
            Ok(failure) => crate::delivery::failure(failure.0),
            Err(e) => Failure::from(e),
        })?;
    if notice {
        let _ = writeln!(
            io::stderr().lock(),
            "note: no usable viewer/ui beside executable. Pass --ui-dir <dir> to serve the graphical UI."
        );
    }
    let url = format!("http://{}/#{}", server.addr(), launch.map(|b| format!("{b:02x}")).concat());
    {
        let mut out = io::stdout().lock();
        writeln!(out, "{url}")?;
        out.flush()?;
    }
    if !headless && !actions.no_open {
        let opener = if cfg!(windows) {
            "explorer.exe"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut child = Command::new(opener)
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()?;
        std::thread::Builder::new().spawn(move || {
            let _ = child.wait();
        })?;
    }
    server.wait()?;
    Ok(())
}
