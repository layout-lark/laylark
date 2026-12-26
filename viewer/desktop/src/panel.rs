//! One invocation owns a listener only for the lifetime of one browser job.
pub(crate) mod crypto;
pub(crate) mod files;
pub(crate) mod server;

use serde_json::{Value, json};
use std::{
    env,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Options {
    port: u16,
    key: String,
    timeout: Duration,
    out: Option<PathBuf>,
    force: bool,
    keep: bool,
    no_browser: bool,
    allow: Vec<PathBuf>,
    entry: Option<String>,
    cell: Option<String>,
    lang: Option<String>,
    wasm: Option<PathBuf>,
    site: Option<PathBuf>,
}

fn random() -> Result<String> {
    Ok(laylark_serve::secret()?[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn console_locale() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
        fn GetUserDefaultLocaleName(buf: *mut u16, len: i32) -> i32;
    }
    let mut buf = [0; 85];
    // SAFETY: query the process handle without taking ownership. The locale
    // buffer has LOCALE_NAME_MAX_LENGTH writable UTF-16 units.
    let n = unsafe {
        if matches!(GetStdHandle(-11i32 as u32), 0 | -1) {
            AttachConsole(u32::MAX);
        }
        GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32)
    };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}
#[cfg(not(windows))]
pub(crate) fn console_locale() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|k| env::var(k).ok())
        .find(|s| !s.is_empty())
        .map(|s| s.split(['.', '@']).next().unwrap().replace('_', "-"))
        .filter(|s| s != "C" && s != "POSIX")
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn browse(url: &str) -> io::Result<()> {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            verb: *const u16,
            file: *const u16,
            args: *const u16,
            cwd: *const u16,
            show: i32,
        ) -> isize;
    }
    let file: Vec<_> = url.encode_utf16().chain([0]).collect();
    let null = std::ptr::null();
    // SAFETY: null optional arguments and a live nul-terminated URL.
    if unsafe { ShellExecuteW(0, null, file.as_ptr(), null, null, 1) } <= 32 {
        return Err(io::Error::other("Cannot open browser"));
    }
    Ok(())
}
#[cfg(not(windows))]
fn browse(url: &str) -> io::Result<()> {
    std::process::Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    })
    .arg(url)
    .stdout(std::process::Stdio::null())
    .spawn()
    .map(|_| ())
}

pub(super) fn dispatch() -> Option<i32> {
    let mode = env::args_os().nth(1)?.into_string().ok()?;
    let op = mode.strip_prefix("--panel-")?;
    if !matches!(op, "push" | "pull" | "exec") {
        return None;
    }
    let lang = console_locale();
    let result = run(op, lang).unwrap_or_else(|e| {
        let message = e.to_string();
        let code = if message.starts_with("Standalone GDS") {
            "unsupported"
        } else {
            "panel"
        };
        json!({"ok":false,"code":code,"error":message})
    });
    println!("{result}");
    let _ = io::stdout().flush();
    Some(i32::from(result["ok"] != true))
}

fn run(op: &str, lang: Option<String>) -> Result<Value> {
    let push = op == "push";
    let mut o = Options {
        key: if push {
            random()?
        } else {
            env::var("LAYLARK_PANEL_KEY").unwrap_or_default()
        },
        lang,
        timeout: Duration::from_secs(if push { 60 } else { 15 }),
        ..Default::default()
    };
    let mut positional = None;
    let mut args = env::args().skip(2);
    let mut fields = json!({});
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or("missing flag value");
        match flag.as_str() {
            "--port" => o.port = value()?.parse()?,
            "--key" => o.key = value()?,
            "--timeout" => o.timeout = Duration::from_secs(value()?.parse::<u32>()?.into()),
            "--out" if !push => o.out = Some(value()?.into()),
            "--keep" if op == "pull" => o.keep = true,
            "--force" if op == "pull" => o.force = true,
            "--no-browser" if push => o.no_browser = true,
            "--allow" if push => o
                .allow
                .push(laylark_serve::resolve_grant(Path::new(&value()?))?),
            "--entry" if push => o.entry = Some(value()?),
            "--cell" if push => o.cell = Some(value()?),
            "--lang" if push => o.lang = Some(value()?),
            "--wasm" if push => o.wasm = Some(value()?.into()),
            "--ui-dir" if push => o.site = Some(PathBuf::from(value()?).canonicalize()?),
            "--arg" | "--json" if op == "exec" => {
                let pair = value()?;
                let (k, v) = pair.split_once('=').ok_or("expected KEY=VALUE")?;
                fields[k] = if flag == "--arg" {
                    json!(v)
                } else {
                    serde_json::from_str(v)?
                };
            }
            s if !s.starts_with('-') && positional.is_none() && op != "pull" => {
                positional = Some(flag)
            }
            _ => return Err(format!("unexpected argument {flag}").into()),
        }
    }
    if !crypto::token(&o.key) {
        return Err(
            "expected --key or LAYLARK_PANEL_KEY (8..128 ASCII letters, digits, _ or -)".into(),
        );
    }
    if !push && o.port == 0 {
        return Err("--port required".into());
    }
    let mut job = json!({"op":op,"id":random()?});
    match op {
        "push" => {
            let input = positional.ok_or("missing workspace")?;
            job["workspace"] = files::collect(Path::new(&input), &o)?;
            job["cell"] = json!(o.cell);
            o.lang = o.lang.filter(|s| {
                !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            });
            job["lang"] = json!(o.lang);
        }
        "pull" => job["keep"] = json!(o.keep),
        _ => {
            let command = positional.ok_or("missing command")?;
            if o.out.is_some() && command != "export-png" {
                return Err("--out requires export-png".into());
            }
            job["command"] = json!(command);
            job["args"] = fields;
        }
    }
    let site = if push {
        Some(server::PanelAssets::load(&o)?)
    } else {
        None
    };
    let listener = server::bind(o.port)?;
    o.port = listener.local_addr()?.port();
    if push {
        let lang = o
            .lang
            .as_ref()
            .map(|s| format!("&lang={s}"))
            .unwrap_or_default();
        let url = format!("http://127.0.0.1:{}/?shell=panel{lang}#k={}", o.port, o.key);
        println!("{url}\npanel: port={} key={}", o.port, o.key);
        io::stdout().flush()?;
        if !o.no_browser
            && let Err(e) = browse(&url)
        {
            eprintln!("{e}");
        }
    }
    server::serve(listener, o, site, job)
}
