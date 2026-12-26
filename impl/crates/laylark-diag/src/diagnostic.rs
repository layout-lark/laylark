//! The diagnostic: one data model for every kind (toolchain.md 4; spec 3.6.3, 20.2.2).

use std::cmp::Ordering;

use crate::code::{Code, ErrorCode, OtherCode};
use crate::loc::Loc;
use crate::path::VPath;

/// What kind of diagnostic it is (toolchain.md 4).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[non_exhaustive]
pub enum Kind {
    /// A basic error (spec 0.2.5, 20.1.1): the run fails and gives no valid GDS.
    Error,
    /// A resource abort (spec 3.6.2, 20.1.2 item 1): not a basic error.
    ResourceAbort,
    /// A warning that does not stop the run (spec 17.2.7).
    Warning,
    /// A quiet hint (spec F.4.2).
    Hint,
    /// A diagnostic of a format adapter, e.g. a netlist reader (spec 20.2.1 item 4).
    Adapter,
    /// An interactive run was cancelled; never written to a report (toolchain.md 4).
    Cancelled,
}

impl Kind {
    /// The name used in JSON: `error`, `resource_abort`, `warning`, `hint`, `adapter`,
    /// `cancelled`.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Error => "error",
            Kind::ResourceAbort => "resource_abort",
            Kind::Warning => "warning",
            Kind::Hint => "hint",
            Kind::Adapter => "adapter",
            Kind::Cancelled => "cancelled",
        }
    }
}

/// A frame of a stack: a module, function, cell or entry, and where it was entered.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Frame {
    /// The module path or the name of the function, cell or entry.
    pub name: String,
    /// Where it was loaded or called from, when known.
    pub loc: Option<Loc>,
}

impl Frame {
    pub fn new(name: impl Into<String>, loc: Option<Loc>) -> Frame {
        Frame { name: name.into(), loc }
    }
}

/// One step of a placement path: a placement inside the structure the path has reached.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct PlacementStep {
    /// The `place(...)` call that made the placement.
    pub loc: Loc,
    /// The dynamic placement number within its generation (spec 16.6.3, gap ruling G14).
    pub seq: u64,
    /// For an element of an array placement, its `(col, row)`.
    pub element: Option<(u32, u32)>,
    /// The name of the structure placed.
    pub structure: String,
}

impl PlacementStep {
    pub fn new(
        loc: Loc,
        seq: u64,
        element: Option<(u32, u32)>,
        structure: impl Into<String>,
    ) -> Self {
        PlacementStep { loc, seq, element, structure: structure.into() }
    }
}

/// Steps in the pre-entry pipeline (20.2.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PreflightStage {
    Assembly = 1,
    NetlistMap = 6,
}

impl PreflightStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Assembly => "assembly",
            Self::NetlistMap => "netlist_map",
        }
    }
}

/// The execution context of a diagnostic: one of the five of spec 3.6.3.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Context {
    /// RFC 6901 pointer into configuration, never the value at that pointer.
    ConfigPreflight { stage: PreflightStage, json_pointer: String },
    /// Module loading: the load stack from the entry module (or the start of the import chain)
    /// to the current module. The placement path does not apply.
    ModuleLoad(Vec<Frame>),
    /// The entry, with no `@cell` call active: the call stack from the selected `@entry`. The
    /// placement path does not apply.
    EntryCall(Vec<Frame>),
    /// A `@cell` generation or trial generation before its placement exists: the generation
    /// call stack from the selected `@entry`. The placement path does not apply.
    Generation(Vec<Frame>),
    /// A known placement (after placement, during merging and output, in the checker): the
    /// output root (the check top for the checker) and the placement path from it.
    #[non_exhaustive]
    Placement { root: String, path: Vec<PlacementStep> },
}

impl Context {
    pub fn placement(root: impl Into<String>, path: Vec<PlacementStep>) -> Context {
        Context::Placement { root: root.into(), path }
    }

    /// The name used in JSON: `config_precheck`, `module_load`, `entry_call`, `generation`, `placement`.
    pub fn kind_str(&self) -> &'static str {
        match self {
            Context::ConfigPreflight { .. } => "config_precheck",
            Context::ModuleLoad(_) => "module_load",
            Context::EntryCall(_) => "entry_call",
            Context::Generation(_) => "generation",
            Context::Placement { .. } => "placement",
        }
    }
}

/// An exact rational as appendix E.1 writes it: decimal numerator and positive denominator as
/// strings, plus the canonical text of spec 2.3.2. Built by `laylark-num`, which sits above
/// this crate.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Exact {
    pub num: String,
    pub den: String,
    pub text: String,
}

impl Exact {
    /// Checks the form only: `num` is `-?[0-9]+`, `den` is `[0-9]+` and not zero.
    pub fn new(
        num: impl Into<String>,
        den: impl Into<String>,
        text: impl Into<String>,
    ) -> Option<Exact> {
        let (num, den) = (num.into(), den.into());
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let ok = digits(num.strip_prefix('-').unwrap_or(&num))
            && digits(&den)
            && den.bytes().any(|b| b != b'0');
        ok.then(|| Exact { num, den, text: text.into() })
    }
}

/// A value of the extra fields of a diagnostic (spec 20.2.2 item 4).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Value {
    Null,
    Bool(bool),
    /// A signed integer for counts or indexes. Use [`Value::Exact`] for language numbers,
    /// counts above `i64::MAX`, or extras that must round-trip through a binary64 JSON reader.
    Int(i64),
    Str(String),
    Exact(Exact),
    /// A logical path.
    Path(VPath),
    List(Vec<Value>),
    /// Keys in the order given.
    Map(Vec<(String, Value)>),
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Str(s.to_string())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::Str(s)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<Exact> for Value {
    fn from(e: Exact) -> Value {
        Value::Exact(e)
    }
}

impl From<VPath> for Value {
    fn from(p: VPath) -> Value {
        Value::Path(p)
    }
}

/// Another place that matters to a diagnostic, e.g. the two origins of an `E11-1` conflict.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Related {
    pub loc: Loc,
    pub note: String,
}

/// One diagnostic. Built with the constructors and the `with_*` methods; the fields are public
/// for reading.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Diagnostic {
    pub kind: Kind,
    pub code: Code,
    /// One line of English for people. Tools compare kind, code, location and context, never
    /// the message.
    pub message: String,
    pub loc: Option<Loc>,
    pub context: Option<Context>,
    /// The extra fields a code requires (spec 20.2.2 item 4), in the order given.
    pub extra: Vec<(String, Value)>,
    /// The Laylark way to write it (required for `E1-5`, `E2-8`).
    pub suggestion: Option<String>,
    pub related: Vec<Related>,
}

impl Diagnostic {
    fn new(kind: Kind, code: Code, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            kind,
            code,
            message: message.into(),
            loc: None,
            context: None,
            extra: Vec::new(),
            suggestion: None,
            related: Vec::new(),
        }
    }

    /// A basic error. Retired codes have no constant in [`codes`](crate::codes) and must not
    /// be raised (spec 20.2.1); the registry test checks the sources for them.
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Diagnostic {
        debug_assert!(!code.is_retired(), "{code} is retired");
        Diagnostic::new(Kind::Error, Code::Error(code), message)
    }

    /// A resource abort on the limit `limit` (code `limit:<limit>`, e.g. `limit:steps`).
    pub fn resource_abort(limit: OtherCode, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Kind::ResourceAbort, Code::Other(limit), message)
    }

    /// A warning, e.g. `warning:pin-render-cut`.
    pub fn warning(code: OtherCode, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Kind::Warning, Code::Other(code), message)
    }

    /// A hint.
    pub fn hint(code: OtherCode, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Kind::Hint, Code::Other(code), message)
    }

    /// An adapter diagnostic, e.g. `spice:unclosed-subckt`.
    pub fn adapter(code: OtherCode, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Kind::Adapter, Code::Other(code), message)
    }

    /// A cancelled interactive run (code `run:cancelled`).
    pub fn cancelled() -> Diagnostic {
        let code = OtherCode(std::borrow::Cow::Borrowed("run:cancelled"));
        Diagnostic::new(Kind::Cancelled, Code::Other(code), "cancelled")
    }

    #[must_use]
    pub fn at(mut self, loc: impl Into<Loc>) -> Diagnostic {
        self.loc = Some(loc.into());
        self
    }

    #[must_use]
    pub fn with_context(mut self, context: Context) -> Diagnostic {
        self.context = Some(context);
        self
    }

    #[must_use]
    pub fn with_extra(mut self, key: impl Into<String>, value: impl Into<Value>) -> Diagnostic {
        self.extra.push((key.into(), value.into()));
        self
    }

    #[must_use]
    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Diagnostic {
        self.suggestion = Some(suggestion.into());
        self
    }

    #[must_use]
    pub fn with_related(mut self, loc: impl Into<Loc>, note: impl Into<String>) -> Diagnostic {
        self.related.push(Related { loc: loc.into(), note: note.into() });
        self
    }

    /// The order of several diagnostics (toolchain.md 4): by file, line, column, then code.
    /// Diagnostics without a file come first; a binary location sorts by its offset as column.
    pub fn order(&self, other: &Diagnostic) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }

    fn sort_key(&self) -> (Option<&VPath>, u64, u64, &Code) {
        let (line, col) = match &self.loc {
            Some(Loc::Text(t)) => (u64::from(t.start.line), u64::from(t.start.col)),
            Some(Loc::Binary { offset, .. }) => (0, *offset),
            _ => (0, 0),
        };
        (self.loc.as_ref().and_then(Loc::path), line, col, &self.code)
    }
}

/// Sorts diagnostics in the order of [`Diagnostic::order`]; stable, so equal keys keep their
/// order. Use for location-based presentation only. Keep runtime warnings in execution
/// order, including repeated events at the same source location.
pub fn sort(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(Diagnostic::order);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes;
    use crate::loc::{LineCol, Span, TextLoc};
    use crate::path::RootId;

    fn at(file: &str, line: u32, col: u32) -> Loc {
        let p = VPath::new(RootId(0), file).unwrap();
        let lc = LineCol { line, col };
        Loc::Text(TextLoc::new(p, Span { start: 0, end: 0 }, lc, lc))
    }

    #[test]
    fn diagnostics_sort_by_file_line_column_code() {
        let mut v = vec![
            Diagnostic::error(codes::E3_1, "b").at(at("b.lyk", 1, 1)),
            Diagnostic::error(codes::E3_1, "a2").at(at("a.lyk", 2, 1)),
            Diagnostic::error(codes::E2_2, "a1").at(at("a.lyk", 1, 5)),
            Diagnostic::error(codes::E1_3, "a1").at(at("a.lyk", 1, 5)),
            Diagnostic::error(codes::E4_10, "config").at(Loc::config("/roots")),
        ];
        sort(&mut v);
        let got: Vec<_> = v.iter().map(|d| (d.message.as_str(), d.code.as_str())).collect();
        assert_eq!(
            got,
            [("config", "E4-10"), ("a1", "E1-3"), ("a1", "E2-2"), ("a2", "E3-1"), ("b", "E3-1")]
        );
    }

    #[test]
    fn exact_values_are_checked_for_form() {
        assert!(Exact::new("-1", "3", "-1/3").is_some());
        assert!(Exact::new("12345678901234567890", "1", "12345678901234567890").is_some());
        assert!(Exact::new("1", "0", "?").is_none());
        assert!(Exact::new("1", "-3", "?").is_none());
        assert!(Exact::new("1.5", "1", "?").is_none());
        assert!(Exact::new("", "1", "?").is_none());
    }
}
