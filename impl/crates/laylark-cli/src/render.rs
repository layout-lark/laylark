//! Render-only switches are removed before passing the input to I-14's E.5 reader.
use crate::{
    config::{self, Source},
    output::{ExitCode, Failure, Reply, Sink},
    publish,
};
use laylark_render::{
    Precision, Preset, RenderFormat, RenderInput, RenderOptions, RenderRequest, Theme,
};

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
pub(crate) const HELP: &str = "render MAIN.lyk|eval-config.json|WORKSPACE.json|FILE.gds -o FILE
Write a PNG or SVG, replacing FILE atomically. --json prints one metadata result.
  -o, --out FILE [--format png|svg] [--compression none|fast|default|best|0..9]
  --width PX --height PX (default width 1600) --scale PX_PER_UM --dpr 1..4
  --bbox X0,Y0,X1,Y1 (um) | --bbox-dbu X0,Y0,X1,Y1  --pad 5%|0.05|2um
  --styles FILE --preset stipple|translucent --theme dark|light|print --bg #RRGGBB|transparent
  --precision exact|fine|hd|light|minimal (default exact, PNG without --depth)
  --layers NAME,L/D,L/*,L --hide-layers SPEC --depth N|all (0 shows child frames)
  --legend --labels --scale-bar --grid --axes --annotate (all except grid)
  --workers N --max-pixels N (67108864) --max-shapes N (250000 for SVG)
  --allow-remote --allow-origin ORIGIN (workspace envelopes)
GDS, GDSII and GDS2 take --cell NAME. Multiple roots require a selection.
A bare --grid draws a grid. Route 1 takes --grid VALUE and may also use --grid.";

fn number<T: std::str::FromStr>(key: &str, s: &str) -> Result<T, Failure> {
    s.parse().map_err(|_| Failure::usage(format!("invalid {key} value {s}")))
}
fn parse(args: &[String]) -> Result<(RenderOptions, PathBuf, Vec<String>), Failure> {
    let mut o = RenderOptions::default();
    let mut out: Option<PathBuf> = None;
    let mut fmt = None;
    let mut eval = vec![];
    let mut cell = None;
    let mut positional = None;
    let mut args = args.iter().peekable();
    let mut seen = BTreeSet::new();
    while let Some(a) = args.next() {
        if a == "--" {
            if let Some(path) = args.next()
                && positional.replace(path.as_str()).is_some()
            {
                return Err(Failure::usage("expected one input"));
            }
            if args.next().is_some() {
                return Err(Failure::usage("expected one input"));
            }
            break;
        }
        if !a.starts_with('-') {
            if positional.replace(a.as_str()).is_some() {
                return Err(Failure::usage("expected one input"));
            }
            continue;
        }
        let (key, val) = a.split_once('=').map_or((a.as_str(), None), |(k, v)| (k, Some(v)));
        let key = if key == "-o" { "--out" } else { key };
        let grid_value = key == "--grid"
            && (val.is_some()
                || args.peek().is_some_and(|s| {
                    s.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                        && !s.ends_with(".lyk")
                        && !config::is_gds(s)
                        && !s.ends_with(".json")
                }));
        if !grid_value
            && matches!(
                key,
                "--allow-remote"
                    | "--grid"
                    | "--legend"
                    | "--labels"
                    | "--scale-bar"
                    | "--axes"
                    | "--annotate"
            )
        {
            if val.is_some() {
                return Err(Failure::usage(format!("{key} takes no value")));
            }
            let x = &mut o.overlays;
            match key {
                "--allow-remote" => eval.push(a.clone()),
                "--grid" => x.grid = true,
                "--legend" => x.legend = true,
                "--labels" => x.labels = true,
                "--scale-bar" => x.scale_bar = true,
                "--axes" => x.axes = true,
                _ => {
                    x.legend = true;
                    x.labels = true;
                    x.scale_bar = true;
                    x.axes = true
                }
            }
            continue;
        }
        let v = val
            .or_else(|| args.next().map(String::as_str))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Failure::usage(format!("missing {key} value")))?;
        if !matches!(key, "--mount" | "--allow-origin" | "--gds-path" | "--map-netlist")
            && !seen.insert(key)
        {
            return Err(Failure::usage(format!("duplicate {key}")));
        }
        let invalid = || Failure::usage(format!("invalid {key} value {v}"));
        match key {
            "--cell" => cell = Some(v),
            "--out" => out = Some(v.into()),
            "--format" => fmt = Some(v.to_owned()),
            "--width" => o.width = Some(number(key, v)?),
            "--height" => o.height = Some(number(key, v)?),
            "--scale" => o.set_scale(v)?,
            "--dpr" => o.dpr = number(key, v)?,
            "--pad" => o.set_pad(v)?,
            "--bbox" | "--bbox-dbu" => o.set_bbox(v, key == "--bbox-dbu")?,
            "--workers" => o.workers = number(key, v)?,
            "--max-shapes" => o.max_shapes = number(key, v)?,
            "--max-pixels" => o.max_pixels = number(key, v)?,
            "--compression" => {
                o.compression = match v {
                    "none" => 0,
                    "fast" => 1,
                    "default" => 6,
                    "best" => 9,
                    _ => number(key, v)?,
                }
            }
            "--depth" => {
                if v != "all" {
                    o.depth = Some(number(key, v)?)
                }
            }
            "--layers" => o.layers = Some(v.into()),
            "--hide-layers" => o.hide_layers = Some(v.into()),
            "--styles" => o.style.file = Some(v.into()),
            "--bg" => o.style.background = Some(v.into()),
            "--theme" => {
                o.style.theme = match v {
                    "dark" => Theme::Dark,
                    "light" => Theme::Light,
                    "print" => Theme::Print,
                    _ => return Err(invalid()),
                }
            }
            "--preset" => {
                o.style.preset = match v {
                    "stipple" => Preset::Stipple,
                    "translucent" => Preset::Translucent,
                    _ => return Err(invalid()),
                }
            }
            "--precision" => {
                o.precision = match v {
                    "exact" => Precision::Exact,
                    "fine" => Precision::Fine,
                    "hd" => Precision::Hd,
                    "light" => Precision::Light,
                    "minimal" => Precision::Minimal,
                    _ => return Err(invalid()),
                }
            }
            "--config" | "--workspace-root" | "--allow-origin" | "--mount" | "--entry"
            | "--gds-path" | "--map-netlist" | "--mode" | "--lenient-config" | "--tech"
            | "--args" | "--kwargs" | "--dbu" | "--grid" | "--libname" => {
                eval.push(format!("{key}={v}"))
            }
            _ if key.starts_with("--max-") => eval.push(format!("{key}={v}")),
            _ => return Err(Failure::usage(format!("unknown render option {key}"))),
        }
    }
    if let Some(input) = positional {
        if config::is_gds(input) {
            o.cell = cell.take().map(String::from);
        }
        if Path::new(input).extension().is_some_and(|s| s.eq_ignore_ascii_case("json")) {
            eval.push(format!("--config={input}"))
        } else if let Some(name) = cell.filter(|n| !n.contains(':')) {
            cell = None;
            eval.push(format!("--cell={input}:{name}"))
        } else {
            eval.extend(["--".into(), input.into()])
        }
    }
    if let Some(c) = cell {
        eval.insert(0, format!("--cell={c}"))
    }
    let out = out.ok_or_else(|| Failure::usage("render requires -o FILE"))?;
    let f = fmt.or_else(|| out.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase));
    o.format = match f.as_deref() {
        Some("png") => RenderFormat::Png,
        Some("svg") => RenderFormat::Svg,
        _ => return Err(Failure::usage("expected .png or .svg output, or --format png|svg")),
    };
    o.validate()?;
    Ok((o, out, eval))
}
pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let start = std::time::Instant::now();
    let (o, out, eval) = parse(args)?;
    if out.is_dir() {
        return Err(Failure::usage("render output is a directory"));
    }
    if out.parent().is_some_and(|p| !p.as_os_str().is_empty() && !p.is_dir()) {
        return Err(Failure::usage("render output parent directory does not exist"));
    }
    publish::check(&out, true, None)?;
    let (actions, doc) = config::read("view", &eval)?;
    if out.exists() {
        let target = std::fs::canonicalize(&out)?;
        for input in actions.input_files.iter().map(Path::new).chain(o.style.file.as_deref()) {
            if publish::declared_input(input)? == target {
                return Err(Failure::usage("render output would replace an input"));
            }
        }
    }

    let open = |e: std::io::Error| match e.downcast::<laylark_serve::EvaluationFailure>() {
        Ok(f) => crate::delivery::failure(f.0),
        Err(e) => Failure::from(e),
    };
    let input = match doc.source {
        Source::Gds(path) => RenderInput::Gds(path),
        Source::Envelope(_) => {
            RenderInput::Envelope { bytes: doc.bytes, permissions: actions.envelope }
        }
        Source::Watched(path) => RenderInput::Config(path),
        Source::File(path) => RenderInput::Entry(path),
        Source::Document => RenderInput::Document { base: doc.base, bytes: doc.bytes },
    };
    let mut image =
        RenderRequest { input, design: doc.viewer, options: o }.render().map_err(open)?;
    publish::Staged::new(out.clone(), &image.data, true)?.install()?;
    let m = &mut image.metadata;
    m.elapsed_ms = start.elapsed().as_millis();
    Ok(Reply {
        code: ExitCode::Success,
        line: if sink.json {
            m.json(&out)
        } else {
            format!("{} ({} x {}, {} bytes)", out.display(), m.width, m.height, m.bytes)
        },
    })
}
