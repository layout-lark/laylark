//! Structured resource-limit diagnostics across extraction, selection, and assertion checking.
use std::fmt;

use laylark_diag::{Diagnostic, Exact, OtherCode};
use laylark_evidence::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitError {
    resource: &'static str,
    details: Option<Box<LimitDetails>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LimitDetails {
    requested: Option<u128>,
    limit: Option<u64>,
    stage: Option<&'static str>,
    logical_root_id: Option<String>,
    assertion_class: Option<String>,
    assertion_name: Option<String>,
    instance_path: Option<String>,
    loc: Option<Value>,
    note: Option<String>,
}

fn fallible_str(s: &str) -> Option<String> {
    let mut out = String::new();
    out.try_reserve_exact(s.len()).ok()?;
    out.push_str(s);
    Some(out)
}

impl LimitError {
    pub const fn new(resource: &'static str) -> Self {
        Self { resource, details: None }
    }

    pub fn exceeded(resource: &'static str, requested: u128, limit: u64) -> Self {
        Self {
            resource,
            details: Some(Box::new(LimitDetails {
                requested: Some(requested),
                limit: Some(limit),
                ..LimitDetails::default()
            })),
        }
    }

    pub(crate) fn from_diagnostic(d: &Diagnostic, fallback: &'static str) -> Self {
        let resource = match d.code.as_str() {
            "limit:geometry-work" => "limit:geometry-work",
            "limit:geometry-vertices" => "limit:geometry-vertices",
            "limit:geometry-scratch" => "limit:geometry-scratch",
            "limit:geometry-capacity" => "limit:geometry-capacity",
            "limit:geometry-budget" => "limit:geometry-budget",
            "limit:number-size" => "limit:number-size",
            "limit:netlist" => "limit:netlist",
            "limit:netlist-depth" => "limit:netlist-depth",
            "limit:netlist-expression-depth" => "limit:netlist-expression-depth",
            "limit:netlist-memory" => "limit:netlist-memory",
            "limit:netlist-bytes" => "limit:netlist-bytes",
            "limit:netlist-files" => "limit:netlist-files",
            "limit:sequence-length" => "limit:sequence-length",
            "limit:source-size" => "limit:source-size",
            _ => fallback,
        };
        let find_u128 = |key: &str| {
            d.extra.iter().find_map(|(k, v)| {
                if k != key {
                    return None;
                }
                match v {
                    laylark_diag::Value::Exact(e) if e.den == "1" => e.num.parse::<u128>().ok(),
                    laylark_diag::Value::Int(n) => u128::try_from(*n).ok(),
                    _ => None,
                }
            })
        };
        let requested = find_u128("requested");
        let limit = find_u128("limit").and_then(|n| u64::try_from(n).ok());
        let note = if (requested.is_none() || limit.is_none()) && !d.message.is_empty() {
            fallible_str(&d.message)
        } else {
            None
        };
        Self {
            resource,
            details: Some(Box::new(LimitDetails {
                requested,
                limit,
                note,
                ..LimitDetails::default()
            })),
        }
    }

    pub fn resource(&self) -> &'static str {
        self.resource
    }

    pub fn requested(&self) -> Option<u128> {
        self.details.as_ref().and_then(|d| d.requested)
    }

    pub fn limit(&self) -> Option<u64> {
        self.details.as_ref().and_then(|d| d.limit)
    }

    pub fn stage(&self) -> Option<&'static str> {
        self.details.as_ref().and_then(|d| d.stage)
    }

    pub fn logical_root_id(&self) -> Option<&str> {
        self.details.as_ref().and_then(|d| d.logical_root_id.as_deref())
    }

    pub fn assertion_class(&self) -> Option<&str> {
        self.details.as_ref().and_then(|d| d.assertion_class.as_deref())
    }

    pub fn assertion_name(&self) -> Option<&str> {
        self.details.as_ref().and_then(|d| d.assertion_name.as_deref())
    }

    pub fn instance_path(&self) -> Option<&str> {
        self.details.as_ref().and_then(|d| d.instance_path.as_deref())
    }

    pub fn loc(&self) -> Option<&Value> {
        self.details.as_ref().and_then(|d| d.loc.as_ref())
    }

    pub(crate) fn is_bare_memory(&self) -> bool {
        self.resource == "limit:check-memory" && self.details.is_none()
    }

    pub(crate) fn effective_root<'a>(&'a self, fallback: &'a str) -> Option<&'a str> {
        self.logical_root_id()
            .filter(|s| !s.is_empty())
            .or_else(|| (!fallback.is_empty()).then_some(fallback))
    }

    fn details_mut(&mut self) -> &mut LimitDetails {
        self.details.get_or_insert_with(|| Box::new(LimitDetails::default()))
    }

    pub(crate) fn with_resource(mut self, resource: &'static str) -> Self {
        self.resource = resource;
        self
    }

    pub(crate) fn with_stage(mut self, stage: &'static str) -> Self {
        if self.is_bare_memory() {
            return self;
        }
        let d = self.details_mut();
        if d.stage.is_none() {
            d.stage = Some(stage);
        }
        self
    }

    pub(crate) fn with_root(mut self, root: &str) -> Self {
        if root.is_empty() || self.is_bare_memory() {
            return self;
        }
        let d = self.details_mut();
        if d.logical_root_id.is_none() {
            d.logical_root_id = fallible_str(root);
        }
        self
    }

    pub(crate) fn with_assertion(
        mut self,
        cls: &str,
        name: Option<&str>,
        loc: Option<&Value>,
        path: impl FnOnce() -> Option<String>,
    ) -> Self {
        if self.is_bare_memory() {
            return self;
        }
        let d = self.details_mut();
        if d.assertion_class.is_none() && !cls.is_empty() {
            d.assertion_class = fallible_str(cls);
        }
        if d.assertion_name.is_none()
            && let Some(n) = name.filter(|s| !s.is_empty())
        {
            d.assertion_name = fallible_str(n);
        }
        if d.loc.is_none()
            && let Some(v) = loc.filter(|v| !matches!(v, Value::Null))
        {
            d.loc = Some(v.clone());
        }
        if d.instance_path.is_none()
            && let Some(p) = path().filter(|s| !s.is_empty())
        {
            d.instance_path = Some(p);
        }
        self
    }

    pub(crate) fn with_loc(mut self, loc: Option<&Value>) -> Self {
        if self.is_bare_memory() {
            return self;
        }
        if let Some(v) = loc.filter(|v| !matches!(v, Value::Null)) {
            let d = self.details_mut();
            if d.loc.is_none() {
                d.loc = Some(v.clone());
            }
        }
        self
    }

    fn write_context_suffix<W: fmt::Write>(&self, default_root: &str, out: &mut W) -> fmt::Result {
        let stage = self.stage();
        let root = self.effective_root(default_root);
        let cls = self.assertion_class();
        let name = self.assertion_name();
        let path = self.instance_path();
        if stage.is_none() && root.is_none() && cls.is_none() && path.is_none() {
            return Ok(());
        }
        let mut first = true;
        let mut sep = |out: &mut W| -> fmt::Result {
            if first {
                out.write_str(" [")?;
                first = false;
            } else {
                out.write_str(", ")?;
            }
            Ok(())
        };
        if let Some(stage) = stage {
            sep(out)?;
            out.write_str("stage=")?;
            out.write_str(stage)?;
        }
        if let Some(root) = root {
            sep(out)?;
            out.write_str("root=")?;
            out.write_str(root)?;
        }
        if let Some(cls) = cls {
            sep(out)?;
            out.write_str("assertion=")?;
            out.write_str(cls)?;
            if let Some(name) = name {
                out.write_str(" '")?;
                out.write_str(name)?;
                out.write_char('\'')?;
            }
        }
        if let Some(path) = path {
            sep(out)?;
            out.write_str("path=")?;
            out.write_str(path)?;
        }
        if !first {
            out.write_char(']')?;
        }
        Ok(())
    }

    /// Message without repeating `resource` when `Diagnostic::code` already carries `limit:*`.
    pub fn detail_message(&self) -> String {
        let mut out = String::new();
        if self.resource == "limit:occurrences" {
            out.push_str("logical placement expansion limit reached");
            if let (Some(req), Some(lim)) = (self.requested(), self.limit()) {
                let _ = fmt::Write::write_fmt(
                    &mut out,
                    format_args!(" (requested {req}, limit {lim})"),
                );
            }
        } else if let (Some(req), Some(lim)) = (self.requested(), self.limit()) {
            let _ = fmt::Write::write_fmt(&mut out, format_args!("requested {req}, limit {lim}"));
        } else if let Some(note) = self.details.as_ref().and_then(|d| d.note.as_deref()) {
            out.push_str(note);
        } else {
            out.push_str("checker resource limit exceeded");
        }
        let _ = self.write_context_suffix("", &mut out);
        out
    }

    pub(crate) fn write_report_message(
        &self,
        default_root: &str,
        out: &mut impl fmt::Write,
    ) -> fmt::Result {
        if self.resource == "limit:occurrences" {
            out.write_str("logical placement expansion limit reached")?;
            if let (Some(req), Some(lim)) = (self.requested(), self.limit()) {
                out.write_fmt(format_args!(" ({}: requested {req}, limit {lim})", self.resource))?;
            }
            return self.write_context_suffix(default_root, out);
        }
        out.write_str(self.resource)?;
        if let (Some(req), Some(lim)) = (self.requested(), self.limit()) {
            out.write_fmt(format_args!(": requested {req}, limit {lim}"))?;
        } else if let Some(note) = self.details.as_ref().and_then(|d| d.note.as_deref()) {
            out.write_str(": ")?;
            out.write_str(note)?;
        }
        self.write_context_suffix(default_root, out)
    }

    /// Message for E.4 `CheckReport`, where `diagnostic.code` is `"resource_abort"`.
    pub fn report_message(&self) -> String {
        let mut out = String::new();
        let _ = self.write_report_message("", &mut out);
        out
    }

    /// Convert to an I-00 `Kind::ResourceAbort` diagnostic for CLI stderr and JSONL rendering.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let code = OtherCode::new(self.resource)
            .unwrap_or_else(|_| OtherCode::new("limit:geometry").expect("static resource id"));
        let exact = |n: u128| {
            let digits = n.to_string();
            Exact::new(digits.clone(), "1", digits).expect("unsigned decimal integer")
        };
        let mut d = Diagnostic::resource_abort(code, self.detail_message())
            .with_extra("resource", self.resource);
        if let Some(stage) = self.stage() {
            d = d.with_extra("stage", stage);
        }
        if let Some(req) = self.requested() {
            d = d.with_extra("requested", exact(req));
        }
        if let Some(lim) = self.limit() {
            d = d.with_extra("limit", exact(u128::from(lim)));
        }
        if let Some(root) = self.logical_root_id() {
            d = d.with_extra("logical_root_id", root);
        }
        if let Some(cls) = self.assertion_class() {
            d = d.with_extra("assertion_class", cls);
        }
        if let Some(name) = self.assertion_name() {
            d = d.with_extra("assertion_name", name);
        }
        if let Some(path) = self.instance_path() {
            d = d.with_extra("instance_path", path);
        }
        d
    }
}

impl From<&'static str> for LimitError {
    fn from(resource: &'static str) -> Self {
        Self::new(resource)
    }
}

impl PartialEq<str> for LimitError {
    fn eq(&self, other: &str) -> bool {
        self.resource == other
    }
}

impl PartialEq<&str> for LimitError {
    fn eq(&self, other: &&str) -> bool {
        self.resource == *other
    }
}

impl fmt::Display for LimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.report_message())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_memory_limit_skips_lazy_path_and_keeps_zero_details() {
        let mut invoked = false;
        let lim = LimitError::new("limit:check-memory")
            .with_stage("assertion")
            .with_root("root:0")
            .with_assertion("count", Some("a"), None, || {
                invoked = true;
                Some("leaf#0".into())
            });
        assert!(!invoked);
        assert!(lim.is_bare_memory());

        let mut calls = 0;
        let work = LimitError::exceeded("limit:geometry-work", 10, 5)
            .with_stage("assertion")
            .with_root("root:0")
            .with_assertion("count", Some("a"), None, || {
                calls += 1;
                Some("leaf#0".into())
            })
            .with_assertion("count", Some("a"), None, || {
                calls += 1;
                Some("other#0".into())
            });
        assert_eq!(calls, 1);
        assert_eq!(work.instance_path(), Some("leaf#0"));
    }
}
