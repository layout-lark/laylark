//! I-10 carries distinct root IDs from LoadHost. I-10a encodes root/file in the path.
//! Rebase only module locations and leave binary and netlist addresses alone.
use super::*;
use laylark_diag::{Context, Kind, Loc, RootId, render::Sources};
use laylark_view::session::SourceFile;

const MEMORY_HINT_EN: &str = "This design exceeded the browser WebAssembly memory budget. Open it in Laylark Desktop for disk-backed streaming support.";
const MEMORY_HINT_ZH: &str = "\u{5f53}\u{524d}\u{8bbe}\u{8ba1}\u{8d85}\u{51fa}\u{6d4f}\u{89c8}\u{5668} WebAssembly \u{5185}\u{5b58}\u{9884}\u{7b97}\u{ff0c}\u{5efa}\u{8bae}\u{4f7f}\u{7528}\u{684c}\u{9762}\u{7248} Laylark Desktop \u{6253}\u{5f00}\u{ff08}\u{652f}\u{6301}\u{6d41}\u{5f0f}\u{5206}\u{9875}\u{843d}\u{76d8}\u{ff09}\u{3002}";

struct Roots<'a>(&'a Config);
impl Sources for Roots<'_> {
    fn root_id(&self, root: RootId) -> Option<&str> {
        self.0.roots.keys().nth(usize::try_from(root.0.checked_sub(1)?).ok()?).map(String::as_str)
    }
    fn display(&self, path: &VPath) -> String {
        path.rel().into()
    }
}

fn memory_limit_fields(limit_bytes: u64, session_limit_bytes: u64) -> String {
    format!(
        r#""error_code":"memory_limit","memory_limit":true,"suggest_desktop":true,"limit_bytes":{limit_bytes},"session_limit_bytes":{session_limit_bytes},"hint_en":"{MEMORY_HINT_EN}","hint_zh":"{MEMORY_HINT_ZH}""#
    )
}

fn attach_memory_limit_fields(
    mut rendered: String,
    limit_bytes: u64,
    session_limit_bytes: u64,
) -> String {
    if rendered.ends_with('}') {
        rendered.pop();
        rendered.push(',');
        rendered.push_str(&memory_limit_fields(limit_bytes, session_limit_bytes));
        rendered.push('}');
    }
    rendered
}

pub(super) fn memory_limit_json(limit_bytes: u64, session_limit_bytes: u64) -> String {
    format!(
        r#"{{"kind":"resource_abort","code":"limit:memory","message":"evaluation exceeded memory","loc":null,"context":null,"extra":{{}},"suggestion":null,"related":[],{}}}"#,
        memory_limit_fields(limit_bytes, session_limit_bytes)
    )
}

pub(super) fn error(
    e: eval::EvalError,
    config: &Config,
    logical: bool,
    session_limit_bytes: u64,
) -> Problem {
    match e {
        eval::EvalError::Diagnostic(d) => {
            let rendered = render(&d, config, logical);
            if d.kind == Kind::ResourceAbort
                && matches!(
                    d.code.as_str(),
                    "limit:memory"
                        | "limit:layout-budget"
                        | "limit:layout-capacity"
                        | "limit:geometry-budget"
                        | "limit:geometry-scratch"
                        | "limit:geometry-capacity"
                )
            {
                Problem::Rendered(attach_memory_limit_fields(
                    rendered,
                    config.limits.memory_bytes,
                    session_limit_bytes,
                ))
            } else {
                Problem::Rendered(rendered)
            }
        }
        other => other.into(),
    }
}

pub(super) fn render(d: &Diagnostic, config: &Config, logical: bool) -> String {
    if !logical {
        return laylark_diag::render::to_json(d, &Roots(config));
    }
    let mut diag = d.clone();
    let rebase = |loc: &mut Loc| {
        let path = match loc {
            Loc::Text(t) => &mut t.path,
            Loc::File(p) => p,
            _ => return,
        };
        if !path.rel().ends_with(".lyk") {
            return;
        }
        if let Some(s) = SourceFile::from_record_path(path.rel())
            && let Some(i) = config.roots.keys().position(|k| k == s.root)
            && let Ok(index) = u32::try_from(i + 1)
            && let Ok(p) = VPath::new(RootId(index), s.file)
        {
            *path = p;
        }
    };
    if let Some(loc) = &mut diag.loc {
        rebase(loc);
    }
    for item in &mut diag.related {
        rebase(&mut item.loc);
    }
    match &mut diag.context {
        Some(Context::ModuleLoad(f) | Context::EntryCall(f) | Context::Generation(f)) => {
            for loc in f.iter_mut().filter_map(|frame| frame.loc.as_mut()) {
                rebase(loc);
            }
        }
        Some(Context::Placement { path, .. }) => {
            for step in path {
                rebase(&mut step.loc);
            }
        }
        _ => {}
    }
    laylark_diag::render::to_json(&diag, &Roots(config))
}
