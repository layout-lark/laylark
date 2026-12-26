//! Registry entries are application adapters, so the dependency graph points down.

use crate::output::{ExitCode, Failure, Reply, Sink};

type RawHandler = fn(&[String]) -> ExitCode;
enum Handler {
    Tool(fn(&[String], &mut Sink<'_>) -> Result<Reply, Failure>),
    Raw(Option<RawHandler>),
    Pending,
}
impl Handler {
    fn pending(&self) -> bool {
        matches!(self, Self::Pending | Self::Raw(None))
    }
}

// A service takes ownership of its own stdio before the application locks it.
pub(crate) fn raw(args: &[String]) -> Option<RawHandler> {
    raw_in(COMMANDS, args)
}

fn raw_in(commands: &[Command], args: &[String]) -> Option<RawHandler> {
    let (name, rest) = args.split_first()?;
    if rest.len() == 1 && matches!(rest[0].as_str(), "--help" | "-h") {
        return None;
    }
    match commands.iter().find(|cmd| cmd.name == name)?.handler {
        Handler::Raw(run) => run,
        _ => None,
    }
}

// Keep evaluation options scoped to their handlers. In particular compare has its own mode.
const EVALUATION_OPTIONS: &[&str] = &[
    "--config",
    "--mount",
    "--gds-path",
    "--map-netlist",
    "--workspace-root",
    "--entry",
    "--mode",
    "--lenient-config",
    "--max-steps",
    "--max-depth",
    "--max-vertices",
    "--max-number-bits",
    "--max-memory",
];

struct Command {
    name: &'static str,
    help: &'static str,
    handler: Handler,
}

const fn pending(name: &'static str, help: &'static str) -> Command {
    Command { name, help, handler: Handler::Pending }
}

fn lsp(args: &[String]) -> ExitCode {
    match laylark_lsp::run_stdio(args) {
        0 => ExitCode::Success,
        1 => ExitCode::Invalid,
        _ => ExitCode::UsageOrHost,
    }
}

const COMMANDS: &[Command] = &[
    Command {
        name: "compare",
        help: crate::compare::HELP,
        handler: Handler::Tool(crate::compare::run),
    },
    Command {
        name: "check",
        help: crate::delivery::CHECK,
        handler: Handler::Tool(crate::delivery::check),
    },
    Command {
        name: "build",
        help: crate::delivery::BUILD,
        handler: Handler::Tool(crate::delivery::build),
    },
    Command {
        name: "assert",
        help: crate::delivery::ASSERT,
        handler: Handler::Tool(crate::delivery::offline),
    },
    Command {
        name: "render",
        help: crate::render::HELP,
        handler: Handler::Tool(crate::render::run),
    },
    Command {
        name: "view",
        help: "view [MAIN.lyk] [--config FILE] [--no-open] [--port N] [--ui-dir DIR]\nLaunch a loopback viewer with offline /check.\nview FILE.{gds,gdsii,gds2} [--no-open] [--port N] [--ui-dir DIR] [--workers N] [--cache-dir DIR [--cache-max-mb N]] (read-only)\nWorkspace JSON accepts [--allow-remote] [--allow-origin https://HOST]...",
        handler: Handler::Raw(Some(crate::viewer::run)),
    },
    Command {
        name: "serve",
        help: "serve [MAIN.lyk] [--config FILE] [--port N] [--ui-dir DIR] (view without opening a browser)\nserve FILE.{gds,gdsii,gds2} [--port N] [--ui-dir DIR] [--workers N] [--cache-dir DIR [--cache-max-mb N]] (read-only)\nWorkspace JSON accepts [--allow-remote] [--allow-origin https://HOST]...",
        handler: Handler::Raw(Some(crate::viewer::serve)),
    },
    Command {
        name: "import",
        help: crate::import::HELP,
        handler: Handler::Tool(crate::import::run),
    },
    Command {
        name: "report",
        help: crate::delivery::REPORT,
        handler: Handler::Tool(crate::delivery::report),
    },
    pending("netlist", "Read or check a netlist"),
    Command {
        name: "deliver",
        help: crate::delivery::DELIVER,
        handler: Handler::Tool(crate::delivery::deliver),
    },
    Command { name: "fmt", help: crate::format::HELP, handler: Handler::Tool(crate::format::run) },
    Command { name: "diag", help: crate::diag::HELP, handler: Handler::Tool(crate::diag::run) },
    Command { name: "gds", help: crate::gds::HELP, handler: Handler::Tool(crate::gds::run) },
    Command {
        name: "conformance",
        help: crate::suite::HELP,
        handler: Handler::Tool(crate::suite::run),
    },
    Command {
        name: "lsp",
        help: "lsp [--workspace ABSOLUTE_DIR [--allow-root ABSOLUTE_DIR]...] (stdio JSON-RPC)",
        handler: Handler::Raw(Some(lsp)),
    },
];

fn help() -> String {
    let mut text = String::from(
        "Usage: laylark [--json] COMMAND [OPTIONS]\n       laylark --help | --version\n\nCommands:\n",
    );
    for command in COMMANDS {
        let state = if command.handler.pending() { " (not implemented)" } else { "" };
        text.push_str(&format!(
            "  {:12} {}{state}\n",
            command.name,
            command.help.lines().next().unwrap_or_default()
        ));
    }
    text.push_str("\nUse laylark COMMAND --help for command options.\n--json writes JSON Lines to stdout. Diagnostics go to stderr.");
    text
}

pub(crate) fn config_prefix(args: &[String]) -> usize {
    match args.first().map(String::as_str) {
        Some("--config") => 2,
        Some(s) if s.starts_with("--config=") => 1,
        _ => 0,
    }
}

pub(crate) fn dispatch(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let json = sink.json;
    // Accept the configuration switch before the evaluation command as well.
    let prefix = config_prefix(args);
    if prefix > 0 {
        let name = args.get(prefix).ok_or_else(|| {
            Failure::usage(
                "expected --config FILE and build, check, deliver, view, serve or render",
            )
        })?;
        if !matches!(name.as_str(), "build" | "check" | "deliver") {
            return Err(Failure::usage(
                "--config requires build, check, deliver, view, serve or render",
            ));
        }
        let mut options = args[..prefix].to_vec();
        options.extend_from_slice(&args[prefix + 1..]);
        return crate::delivery::evaluate(name, &options, sink);
    }
    let Some((name, rest)) = args.split_first() else {
        return Err(Failure::usage("expected a command; try laylark --help"));
    };
    if !matches!(name.as_str(), "build" | "deliver" | "view" | "serve" | "render")
        && rest.iter().take_while(|arg| *arg != "--").any(|s| {
            crate::cell::FLAGS.contains(&s.split_once('=').map_or(s.as_str(), |(key, _)| key))
        })
    {
        return Err(Failure::usage("cell options require build, deliver, view, serve or render"));
    }
    match name.as_str() {
        "--help" | "-h" if rest.is_empty() => return Ok(Reply::info("help", help(), json)),
        "--version" | "-V" if rest.is_empty() => {
            return Ok(Reply::info(
                "version",
                format!("laylark {} (language 0.2)", env!("CARGO_PKG_VERSION")),
                json,
            ));
        }
        "run" | "cell" => {
            let target = if name == "run" { "build" } else { "build --cell" };
            return Err(Failure::unsupported(format!("{name} is not implemented; use {target}")));
        }
        _ => {}
    }
    let command = COMMANDS
        .iter()
        .find(|c| c.name == name)
        .ok_or_else(|| Failure::usage("unknown command or option, try laylark --help"))?;
    let sub_help = matches!(rest,[op,flag] if matches!(flag.as_str(),"--help"|"-h") && matches!((name.as_str(),op.as_str()),("gds","dump")|("diag","list"|"explain")|("conformance","run")|("import","gds"|"layer-names")));
    if sub_help || (rest.len() == 1 && matches!(rest[0].as_str(), "--help" | "-h")) {
        let state = if command.handler.pending() { " (not implemented)" } else { "" };
        let mut text = format!("{}{state}", command.help);
        if matches!(name.as_str(), "build" | "check" | "deliver" | "view" | "serve" | "render") {
            text.push_str("\nEvaluation options:");
            for option in EVALUATION_OPTIONS {
                text.push(' ');
                text.push_str(option);
                match *option {
                    "--map-netlist" => text.push_str(" NAME=FILE (repeatable)"),
                    "--mount" => text.push_str(" SLOT=DIR (repeatable)"),
                    _ => {}
                }
            }
            text.push_str(
                "\nRelative CLI grants start at the current directory. E.5 grants start at the configuration directory.",
            );
        }
        if matches!(name.as_str(), "build" | "deliver" | "view" | "serve" | "render") {
            text.push_str(crate::cell::HELP);
        }
        if matches!(name.as_str(), "build" | "deliver" | "assert") {
            text.push_str(
                "\n--check-level 0|<k>|auto|full [--max-occurrences N] [--max-check-work N]",
            );
        }
        return Ok(Reply::info("help", text, json));
    }

    for arg in rest.iter().take_while(|s| s.as_str() != "--") {
        let key = arg.split_once('=').map_or(arg.as_str(), |(k, _)| k);
        if !matches!(name.as_str(), "build" | "check" | "deliver" | "render")
            && EVALUATION_OPTIONS.contains(&key)
            && !matches!(
                (name.as_str(), key),
                ("assert", "--max-memory" | "--max-vertices")
                    | ("compare", "--mode" | "--max-memory")
                    | ("gds" | "import", "--max-memory")
                    | ("import", "--mount" | "--workspace-root")
            )
        {
            return Err(Failure::usage(format!(
                "{key} requires build, check, view, serve or render"
            )));
        }
    }
    match command.handler {
        Handler::Tool(run) => run(rest, sink),
        _ => Err(Failure::unsupported(format!("{name} is not implemented yet"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluation_flags_match_the_interface_table() {
        let interface = include_str!("../../../interfaces/I-14-subcommands.md");
        let table = interface
            .split_once("| Scope | Options |")
            .unwrap()
            .1
            .split_once("| Checker policy |")
            .unwrap()
            .0;
        let documented: std::collections::BTreeSet<_> = table
            .split('`')
            .filter(|cell| cell.starts_with("--"))
            .map(|cell| cell.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(documented, EVALUATION_OPTIONS.iter().copied().collect());
    }

    #[test]
    fn names_are_unique_and_reservations_are_explicit() {
        for (i, cmd) in COMMANDS.iter().enumerate() {
            assert!(!COMMANDS[..i].iter().any(|c| c.name == cmd.name));
            assert!(!cmd.help.is_empty());
            assert_eq!(
                !cmd.handler.pending(),
                matches!(
                    cmd.name,
                    "compare"
                        | "diag"
                        | "gds"
                        | "conformance"
                        | "fmt"
                        | "import"
                        | "lsp"
                        | "build"
                        | "check"
                        | "deliver"
                        | "assert"
                        | "report"
                        | "render"
                        | "view"
                        | "serve"
                )
            );
        }
    }

    #[test]
    fn raw_registration_leaves_protocol_io_to_the_service() {
        let service = Command {
            name: "service",
            help: "Test service",
            handler: Handler::Raw(Some(|args| {
                assert_eq!(args, ["protocol"]);
                ExitCode::Interrupted
            })),
        };
        let commands = [service];
        let args = ["service".to_owned(), "protocol".to_owned()];
        let run = raw_in(&commands, &args).unwrap();
        assert_eq!(run(&args[1..]), ExitCode::Interrupted);
        assert!(raw_in(&commands, &["service".into(), "--help".into()]).is_none());
    }

    #[test]
    fn raw_handlers_own_their_stdio() {
        for name in ["lsp", "view", "serve"] {
            assert!(raw(&[name.into()]).is_some());
            assert!(raw(&[name.into(), "--help".into()]).is_none());
        }
    }
}
