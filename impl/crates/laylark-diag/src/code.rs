//! Error codes (spec 20.2.1, 20.3) and the other identifiers a diagnostic can carry.

use std::borrow::Cow;
use std::fmt;

/// One code of the registry `codes.tsv`: a language error code `E<chapter>-<seq>` of spec 20.3.2.
///
/// A two-byte handle into a table built at compile time, so it is `Copy` and costs nothing to
/// store or compare. The order is the registry's: by chapter, then by sequence number. Active
/// codes are the constants of [`codes`](crate::codes); retired codes (spec 20.2.1 item 2) have
/// no constant and are reachable only through [`ErrorCode::lookup`] and [`ErrorCode::all`], for
/// `laylark diag explain` and `diag list`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ErrorCode(u16);

struct Entry {
    id: &'static str,
    chapter: u8,
    seq: u16,
    retired: bool,
    sections: &'static str,
    title: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/codes_table.rs"));

impl ErrorCode {
    fn entry(self) -> &'static Entry {
        &TABLE[usize::from(self.0)]
    }

    /// The code as the spec writes it, e.g. `"E8-1"`.
    pub fn id(self) -> &'static str {
        self.entry().id
    }

    /// The chapter number, e.g. 8 for `E8-1`.
    pub fn chapter(self) -> u8 {
        self.entry().chapter
    }

    /// The sequence number within the chapter, e.g. 1 for `E8-1`.
    pub fn seq(self) -> u16 {
        self.entry().seq
    }

    /// Whether the code is retired: it keeps its number but must never be raised (20.2.1).
    pub fn is_retired(self) -> bool {
        self.entry().retired
    }

    /// The defining sections of the spec, as listed in 20.3.2, e.g. `"8.2.2, 8.2.5"`.
    pub fn sections(self) -> &'static str {
        self.entry().sections
    }

    /// A short English title.
    pub fn title(self) -> &'static str {
        self.entry().title
    }

    /// The code spelled `id`, active or retired.
    pub fn lookup(id: &str) -> Option<ErrorCode> {
        TABLE.iter().position(|e| e.id == id).and_then(|i| u16::try_from(i).ok()).map(ErrorCode)
    }

    /// Every code of the registry, retired ones included, in registry order.
    pub fn all() -> impl Iterator<Item = ErrorCode> {
        (0..TABLE.len()).filter_map(|i| u16::try_from(i).ok()).map(ErrorCode)
    }
}

impl fmt::Debug for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// The active error codes of spec 20.3.2, one constant per code: `codes::E8_1` is `E8-1`.
pub mod codes {
    use super::ErrorCode;

    include!(concat!(env!("OUT_DIR"), "/codes_consts.rs"));
}

/// An identifier that is not a language error code: `<namespace>:<name>`.
///
/// Used for adapter diagnostics (`spice:unclosed-subckt`, spec 20.2.1 item 4), resource limits
/// (`limit:steps`), and the warnings and hints of the tools. Both parts are non-empty and made
/// of `a-z 0-9 _ - .`, so an identifier can never look like a language code `E<n>-<n>`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct OtherCode(pub(crate) Cow<'static, str>);

/// The reason an identifier was refused as an [`OtherCode`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BadCode(pub String);

impl fmt::Display for BadCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not <namespace>:<name> of a-z 0-9 _ - .", self.0)
    }
}

impl std::error::Error for BadCode {}

impl OtherCode {
    /// An explicit conversion of an integer-valued num to int.
    pub const INT_FROM_NUM: Self = Self(Cow::Borrowed("warning:int-from-num"));

    /// A subsequent valid set_bbox declaration in the same active cell.
    pub const BBOX_REDEFINED: Self = Self(Cow::Borrowed("warning:bbox-redefined"));

    /// A net= shape or placed pin uses a layer missing from the configured connectivity table.
    pub const UNMODELED_CONNECTIVITY_LAYER: Self =
        Self(Cow::Borrowed("warning:unmodeled-connectivity-layer"));

    /// `<namespace>:<name>`, checked.
    pub fn new(id: impl Into<Cow<'static, str>>) -> Result<OtherCode, BadCode> {
        let id = id.into();
        let part = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.".contains(&b))
        };
        match id.split_once(':') {
            Some((ns, name)) if part(ns) && part(name) => Ok(OtherCode(id)),
            _ => Err(BadCode(id.into_owned())),
        }
    }

    /// `<namespace>:<name>` from two parts, checked.
    pub fn from_parts(namespace: &str, name: &str) -> Result<OtherCode, BadCode> {
        OtherCode::new(format!("{namespace}:{name}"))
    }

    /// The identifier, e.g. `"spice:unclosed-subckt"`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The part before the colon, e.g. `"spice"`.
    pub fn namespace(&self) -> &str {
        self.0.split_once(':').map_or("", |(ns, _)| ns)
    }
}

/// The code of a diagnostic.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[non_exhaustive]
pub enum Code {
    /// A language error code (spec 20.3).
    Error(ErrorCode),
    /// Any other identifier, `<namespace>:<name>`.
    Other(OtherCode),
}

impl Code {
    /// The code as written in reports: `"E8-1"` or `"spice:unclosed-subckt"`.
    pub fn as_str(&self) -> &str {
        match self {
            Code::Error(c) => c.id(),
            Code::Other(o) => o.as_str(),
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<ErrorCode> for Code {
    fn from(c: ErrorCode) -> Code {
        Code::Error(c)
    }
}

impl From<OtherCode> for Code {
    fn from(c: OtherCode) -> Code {
        Code::Other(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_handles_into_the_registry() {
        assert_eq!(codes::E8_1.id(), "E8-1");
        assert_eq!((codes::E8_1.chapter(), codes::E8_1.seq()), (8, 1));
        assert!(!codes::E8_1.is_retired());
        assert_eq!(ErrorCode::lookup("E8-1"), Some(codes::E8_1));
        assert!(ErrorCode::lookup("E2-4").is_some_and(ErrorCode::is_retired));
        assert_eq!(ErrorCode::lookup("E8-01"), None);
        assert!(codes::E2_9 < codes::E2_10 && codes::E2_10 < codes::E3_1);
        assert_eq!(format!("{:?} {}", codes::E10_7, codes::E10_7), "E10-7 E10-7");
    }

    #[test]
    fn other_codes_are_checked() {
        assert_eq!(OtherCode::new("spice:unclosed-subckt").map(|c| c.namespace().len()), Ok(5));
        assert!(OtherCode::from_parts("limit", "steps").is_ok());
        for bad in ["E8-1", "spice", ":x", "x:", "Spice:x", "a:b c", "a:b:c"] {
            assert!(OtherCode::new(bad).is_err(), "{bad}");
        }
    }
}
