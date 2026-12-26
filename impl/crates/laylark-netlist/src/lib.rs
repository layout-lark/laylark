//! I-11. Structural netlists from host snapshots (spec 14).
#![forbid(unsafe_code)]
mod bind;
mod cache;
pub use cache::{CacheKey, Collection, Controlled, Unresolved};
mod expr;
mod lex;
mod math;
mod open;
mod parse;
mod source;
use laylark_diag::{Diagnostic, OtherCode, TextLoc, codes};
pub use laylark_evidence::{FileId, IncludeMap, NetlistSnapshot};
use laylark_num::Num;
pub use open::{Expansion, Input, Limits, OpenError, Opened, Snapshots};
pub use parse::parse;
use std::collections::{BTreeMap, BTreeSet};

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dialect {
    Spice,
    Cdl,
    Spectre,
}
impl Dialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spice => "spice",
            Self::Cdl => "cdl",
            Self::Spectre => "spectre",
        }
    }
    fn name(self, s: &str) -> String {
        if self == Self::Spice { s.to_lowercase() } else { s.to_owned() }
    }
    fn key(self, s: &str) -> String {
        if self == Self::Spectre { s.to_owned() } else { s.to_lowercase() }
    }
    fn error(self, loc: &TextLoc, id: &str, msg: impl Into<String>) -> Box<Diagnostic> {
        let prefix = self.as_str();
        Box::new(
            Diagnostic::adapter(
                OtherCode::new(format!("{prefix}:{id}")).expect("adapter identifier"),
                msg,
            )
            .at(loc.clone()),
        )
    }
}
fn reserve<T>(v: &mut Vec<T>, additional: usize, loc: &TextLoc) -> Result<()> {
    v.try_reserve(additional).map_err(|_| limit(loc, "limit:netlist-memory"))
}

fn limit(loc: &TextLoc, kind: &'static str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::resource_abort(
            OtherCode::new(kind).expect("limit identifier"),
            "netlist resource limit exceeded",
        )
        .at(loc.clone()),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceKind {
    Mos,
    Res,
    Cap,
    Ind,
    Diode,
    Bjt,
    Other,
}

#[derive(Debug)]
pub struct Parameter {
    pub dialect: Dialect,
    pub name: String,
    pub loc: TextLoc,
    value: Option<Program>,
}
type Program = std::sync::Arc<Vec<expr::Token>>;
type Params = Vec<Parameter>;
fn put(params: &mut Params, p: Parameter) -> Result<()> {
    if let Some(old) = params.iter_mut().find(|x| x.name == p.name) {
        *old = p;
    } else {
        reserve(params, 1, &p.loc)?;
        params.push(p);
    }
    Ok(())
}
#[derive(Debug)]
pub struct Netlist {
    h_nl: laylark_evidence::Md5Digest,
    pub dialect: Dialect,
    pub globals: BTreeSet<String>,
    pub subckts: Vec<Subckt>,
    params: Params,
    scale: Num,
    rounding: Option<Num>,
    loc: TextLoc,
}
#[derive(Debug)]
pub struct Subckt {
    pub dialect: Dialect,
    pub name: String,
    pub ports: Vec<String>,
    pub loc: TextLoc,
    pub members: Vec<Member>,
    widths: Vec<usize>,
    params: Params,
}
#[derive(Debug)]
pub struct Member {
    pub dialect: Dialect,
    pub name: String,
    pub loc: TextLoc,
    pub target: Target,
    pub elements: Vec<Element>,
    params: Params,
}
#[derive(Debug)]
pub enum Target {
    Subckt(String),
    Device { kind: DeviceKind, model: Option<String> },
}
#[derive(Debug)]
pub struct Element {
    pub index: Option<Num>,
    pub port_nets: Vec<String>,
}
impl Subckt {
    pub fn is_global(&self, nl: &Netlist, net: &str) -> bool {
        let name = self.dialect.name(net);
        nl.globals.contains(&name) && !self.ports.contains(&name)
    }
}
/// A single inexact operation before any device unit conversion (§14.4.2).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct RoundingEvent {
    pub file: laylark_diag::VPath,
    pub line: u32,
    pub instance_path: String,
    pub param: String,
    pub rounded: Num,
}

// A cache probe can collect dependencies but cannot publish rounding events.
enum ReadMode<'a, 'b> {
    Plain,
    Record(&'b mut Vec<RoundingEvent>),
    Probe(&'b mut Vec<&'a Parameter>),
}

/// One path through the definition graph. Parent bindings are separate from relative data.
#[derive(Clone, Debug)]
pub struct View<'a> {
    nl: &'a Netlist,
    frames: Vec<Frame<'a>>,
}
#[derive(Clone, Debug)]
struct Frame<'a> {
    sub: Option<&'a Subckt>,
    binding: Option<(&'a Member, &'a Element)>,
}
impl Netlist {
    pub fn root(&self) -> View<'_> {
        View { nl: self, frames: Vec::new() }
    }
    pub fn subckt(&self, name: &str) -> Result<View<'_>> {
        let sub = self
            .subckts
            .iter()
            .find(|s| s.name == name)
            .or_else(|| {
                let key = name.to_lowercase();
                self.subckts.iter().find(|s| s.dialect == Dialect::Spice && s.name == key)
            })
            .ok_or_else(|| missing(&self.loc, name))?;
        Ok(View { nl: self, frames: vec![Frame { sub: Some(sub), binding: None }] })
    }
}
fn missing(loc: &TextLoc, key: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(codes::E14_5, format!("no such netlist member: {key}")).at(loc.clone()),
    )
}
impl<'a> View<'a> {
    pub fn definition(&self) -> Option<&'a Subckt> {
        self.frames.last()?.sub
    }
    pub fn binding(&self) -> Option<(&'a Member, &'a Element)> {
        self.frames.last()?.binding
    }
    pub fn terminals(&self) -> Option<&'a [String; 4]> {
        let (m, e) = self.binding()?;
        if matches!(m.target, Target::Device { kind: DeviceKind::Mos, .. }) {
            e.port_nets.as_slice().try_into().ok()
        } else {
            None
        }
    }
    pub fn loc(&self) -> &TextLoc {
        self.binding()
            .map(|(m, _)| &m.loc)
            .or_else(|| self.definition().map(|s| &s.loc))
            .unwrap_or(&self.nl.loc)
    }
    fn lookup(&self, name: &str) -> Result<&'a Member> {
        self.definition()
            .and_then(|s| {
                s.members.iter().find(|m| m.name == name).or_else(|| {
                    let key = name.to_lowercase();
                    s.members.iter().find(|m| m.dialect == Dialect::Spice && m.name == key)
                })
            })
            .ok_or_else(|| missing(self.loc(), name))
    }
    pub fn member(&self, name: &str, index: Option<&Num>) -> Result<Self> {
        let m = self.lookup(name)?;
        let e = m
            .elements
            .iter()
            .find(|e| e.index.as_ref() == index)
            .ok_or_else(|| missing(&m.loc, &format!("{name}[{index:?}]")))?;
        Ok(self.child(m, e))
    }
    fn child(&self, m: &'a Member, e: &'a Element) -> Self {
        let sub = match &m.target {
            Target::Subckt(n) => self.nl.subckts.iter().find(|s| s.name == *n),
            _ => None,
        };
        let mut child = self.clone();
        child.frames.push(Frame { sub, binding: Some((m, e)) });
        child
    }
    fn tables(&self, depth: usize) -> (&'a [Parameter], &'a [Parameter]) {
        if depth == 0 {
            return (&self.nl.params, &[]);
        }
        let f = &self.frames[depth - 1];
        (
            f.sub.map_or(&[], |s| s.params.as_slice()),
            f.binding.map_or(&[], |(m, _)| m.params.as_slice()),
        )
    }
    /// Effective declarations in 14.2.1 order. No expression is evaluated.
    pub fn parameters(&self) -> Vec<&'a Parameter> {
        let (base, args) = self.tables(self.frames.len());
        let mut extra: BTreeMap<_, _> = args.iter().map(|p| (&p.name, p)).collect();
        let mut result: Vec<_> = base.iter().map(|p| extra.remove(&p.name).unwrap_or(p)).collect();
        result.extend(extra.into_values());
        result
    }
    pub fn parameter(&self, name: &str) -> Result<&'a Parameter> {
        let (base, args) = self.tables(self.frames.len());
        let find = |key: &str| args.iter().chain(base).find(|p| p.name == key);
        find(name)
            .or_else(|| find(&name.to_lowercase()).filter(|p| p.dialect != Dialect::Spectre))
            .ok_or_else(|| missing(self.loc(), name))
    }
    pub fn param(&self, name: &str) -> Result<Num> {
        self.eval_param(name, &mut ReadMode::Plain)
    }
    /// As in [Self::param], appending actual rounding operations in execution order.
    pub fn param_with_events(&self, name: &str, events: &mut Vec<RoundingEvent>) -> Result<Num> {
        self.eval_param(name, &mut ReadMode::Record(events))
    }
    fn eval_param(&self, name: &str, mode: &mut ReadMode<'a, '_>) -> Result<Num> {
        let key = &self.parameter(name)?.name;
        let mut v = expr::read(self, key, mode)?;
        if let Some((Member { target: Target::Device { kind, .. }, dialect, .. }, _)) =
            self.binding()
        {
            use DeviceKind::*;
            let scale = if *dialect == Dialect::Spectre {
                Num::from(1_000_000)
            } else {
                &self.nl.scale * &Num::from(1_000_000)
            };
            v = match (kind, key.as_str()) {
                (Mos | Res | Cap, "w" | "l") | (Mos, "ps" | "pd") => &v * &scale,
                (Mos, "as" | "ad") => &v * &(&scale * &scale),
                _ => v,
            };
        }
        if v.bit_size() > expr::BITS {
            return Err(limit(self.loc(), "limit:number-size"));
        }
        Ok(v)
    }
    pub fn count(&self) -> Result<Num> {
        self.eval_count(&mut ReadMode::Plain)
    }
    /// As in [Self::count], recording rounding in the multiplier dependencies.
    pub fn count_with_events(&self, events: &mut Vec<RoundingEvent>) -> Result<Num> {
        self.eval_count(&mut ReadMode::Record(events))
    }
    fn eval_count(&self, mode: &mut ReadMode<'a, '_>) -> Result<Num> {
        let Some((member, _)) = self.binding() else { return Ok(1.into()) };
        let keys: &[&str] = match member.dialect {
            Dialect::Spice => &["m", "mult", "multi"],
            Dialect::Cdl => &["m", "mult", "multi", "par"],
            Dialect::Spectre => &["m"],
        };
        let mut n = Num::from(1);
        let params = self.parameters();
        for &key in keys {
            if let Some(p) = params.iter().find(|p| p.name == key) {
                let v = self.eval_param(key, mode)?;
                if !v.is_integer() || !v.is_positive() {
                    return Err(self.annotate(
                        member.dialect.error(
                            &p.loc,
                            "bad-multiplier",
                            format!("{key} must be a positive integer"),
                        ),
                        self.frames.len(),
                        key,
                    ));
                }
                n = &n * &v;
                if n.bit_size() > expr::BITS {
                    return Err(limit(&p.loc, "limit:number-size"));
                }
            }
        }
        Ok(n)
    }
    fn instance_path(&self, depth: usize) -> String {
        let mut path = Vec::new();
        for f in &self.frames[..depth] {
            if let Some((m, e)) = f.binding {
                path.push(match &e.index {
                    Some(i) => format!("{}<{i}>", m.name),
                    None => m.name.clone(),
                });
            } else if let Some(s) = f.sub {
                path.push(s.name.clone());
            }
        }
        if path.is_empty() {
            path.push("<top>".into());
        }
        path.join("/")
    }
    fn annotate(&self, mut err: Box<Diagnostic>, depth: usize, key: &str) -> Box<Diagnostic> {
        *err = err
            .with_extra("instance", self.instance_path(depth))
            .with_extra("parameter", key.to_owned());
        err
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_diag::{Kind, RootId, VPath};

    #[test] // 3.6.2, F.1.3. Capacity overflow is testable without exhausting memory.
    fn failed_reservation_is_a_resource_abort() {
        let nl = parse(VPath::root_dir(RootId(0)), b"", Dialect::Spice).unwrap();
        let err = reserve(&mut Vec::<u64>::new(), usize::MAX, &nl.loc).unwrap_err();
        assert_eq!(err.kind, Kind::ResourceAbort);
        assert_eq!(err.code.as_str(), "limit:netlist-memory");
    }
}
