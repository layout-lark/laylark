//! Route 1 selects a cell and an implementation directly in E.5.
use crate::{config, output::Failure};
use laylark_evidence::{Object, Value};
use laylark_num::{DEFAULT_NUMBER_BITS, Num};
use laylark_serve::ArgumentJson as Json;
use std::{collections::BTreeMap, path::Path};

pub(crate) const FLAGS: &[&str] =
    &["--cell", "--tech", "--args", "--kwargs", "--dbu", "--grid", "--libname"];
pub(crate) const HELP: &str = "\nAlternatively: --cell [ROOT:]FILE:CELL --tech [ROOT:]FILE:CLASS --dbu VALUE --grid VALUE [--args ARRAY] [--kwargs OBJECT] [--libname NAME]\nDistances are in um unless suffixed with nm. Mounted files also accept @SLOT/FILE.";

pub(crate) fn ident(s: &str) -> Result<&str, Failure> {
    if s == "load" || laylark_syntax::FragmentBuilder::default().name(s).is_err() {
        return Err(Failure::usage("expected a non-keyword Laylark identifier"));
    }
    Ok(s)
}

fn number(raw: &str) -> Result<Num, Failure> {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    if digits.contains(['x', 'X', 'o', 'O']) {
        return Err(Failure::usage("expected a decimal"));
    }
    let n = Num::from_literal(digits, DEFAULT_NUMBER_BITS)
        .map_err(|_| Failure::usage("invalid decimal"))?;
    Ok(if raw.starts_with('-') { n.neg() } else { n })
}

fn distance(raw: &str) -> Result<Value, Failure> {
    let raw = raw.trim();
    let n = if let Some(n) = raw.strip_suffix("nm") {
        number(n.trim_end())?
            .div(&Num::from(1000))
            .map_err(|_| Failure::usage("invalid nm distance"))?
    } else {
        number(raw.strip_suffix("um").unwrap_or(raw).trim_end())?
    };
    if !n.is_positive() {
        return Err(Failure::usage("expected a positive distance"));
    }
    Ok(Value::from(&n))
}

// E.1 admits integer tokens only. Never round a JSON decimal through a float.
fn value(v: Json) -> Result<Value, Failure> {
    Ok(match v {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(b),
        Json::String(s) => Value::String(s),
        Json::Number(s) if s.contains(['.', 'e', 'E']) => Value::from(&number(&s)?),
        Json::Number(s) => Value::Integer(if s == "-0" { "0".into() } else { s }),
        Json::Array(items) => Value::Array(items.into_iter().map(value).collect::<Result<_, _>>()?),
        Json::Object(m) => Value::Object(
            m.into_iter().map(|(k, v)| Ok((k, value(v)?))).collect::<Result<_, Failure>>()?,
        ),
    })
}

struct Selector {
    root: Option<String>,
    file: String,
    symbol: String,
}

impl Selector {
    fn parse(s: &str) -> Result<Self, Failure> {
        let invalid = || Failure::usage("expected [ROOT:]FILE.lyk:SYMBOL");
        let (file, symbol) = s.rsplit_once(':').ok_or_else(invalid)?;
        let (root, file) = if let Some(path) = file.strip_prefix('@') {
            let (slot, rel) = path.split_once('/').ok_or_else(invalid)?;
            (Some(slot), rel)
        } else if let Some((root, rel)) = file.split_once(':')
            && !Path::new(file).is_absolute()
        {
            (Some(root), rel)
        } else {
            (None, file)
        };
        if !file.ends_with(".lyk") || root.is_some_and(|r| !config::id(r)) {
            return Err(invalid());
        }
        config::validate_path(file)?;
        Ok(Self { root: root.map(Into::into), file: file.into(), symbol: ident(symbol)?.into() })
    }

    fn locator(self, key: &str, workspace: Option<&Path>) -> Result<Object, Failure> {
        let file = match (workspace, &self.root) {
            (Some(dir), None) => config::relative_file(&self.file, dir)?,
            _ => self
                .file
                .strip_prefix("./")
                .unwrap_or(&self.file)
                .replace(std::path::MAIN_SEPARATOR, "/"),
        };
        Ok(Object::from([
            ("root".into(), Value::String(self.root.unwrap_or_else(|| "workspace".into()))),
            ("file".into(), Value::String(file)),
            (key.into(), Value::String(self.symbol)),
        ]))
    }
}

pub(crate) struct Cell {
    target: Selector,
    tech: Selector,
    fields: Object,
}

impl Cell {
    pub(crate) fn parse(flags: BTreeMap<&str, &str>) -> Result<Option<Self>, Failure> {
        if flags.is_empty() {
            return Ok(None);
        }
        let required = |k| {
            flags
                .get(k)
                .copied()
                .ok_or_else(|| Failure::usage(format!("cell selection requires {k}")))
        };
        let target = Selector::parse(required("--cell")?)?;
        let tech = Selector::parse(required("--tech")?)?;
        let mut fields = Object::from([
            ("dbu".into(), distance(required("--dbu")?)?),
            ("grid".into(), distance(required("--grid")?)?),
        ]);
        if let Some(s) = flags.get("--libname") {
            fields.insert("libname".into(), Value::from(*s));
        }
        if let Some(s) = flags.get("--args") {
            let Ok(Json::Array(a)) = Json::parse(s) else {
                return Err(Failure::usage("expected --args ARRAY"));
            };
            fields.insert("pos_args".into(), value(Json::Array(a))?);
        }
        if let Some(s) = flags.get("--kwargs") {
            let Ok(Json::Object(mut m)) = Json::parse(s) else {
                return Err(Failure::usage("expected --kwargs OBJECT"));
            };
            if let Some(name) = m.remove("name") {
                fields.insert("name".into(), value(name)?);
            }
            for key in m.keys() {
                ident(key)?;
            }
            fields.insert("args".into(), value(Json::Object(m))?);
        }
        Ok(Some(Self { target, tech, fields }))
    }
    pub(crate) fn uses_workspace(&self) -> bool {
        [&self.target, &self.tech]
            .iter()
            .any(|s| matches!(s.root.as_deref(), None | Some("workspace")))
    }

    pub(crate) fn parent(&self) -> Result<&Path, Failure> {
        if self.target.root.is_some() {
            Ok(Path::new("."))
        } else {
            Ok(crate::input::split_path(&self.target.file)?.0)
        }
    }
    pub(crate) fn selection(mut self, workspace: Option<&Path>) -> Result<Value, Failure> {
        self.fields.extend(self.target.locator("cell", workspace)?);
        self.fields.insert("tech".into(), Value::Object(self.tech.locator("class", workspace)?));
        Ok(Value::Object(self.fields))
    }
}
