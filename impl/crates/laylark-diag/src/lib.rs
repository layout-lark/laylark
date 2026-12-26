//! Diagnostics of the Laylark toolchain: one data model, a registry of every error code, and
//! two renderings (toolchain.md 4; spec chapter 20). This is interface I-00
//! (`impl/interfaces/I-00-diagnostics.md`), the bottom of the workspace: it depends on nothing.
//!
//! - [`VPath`] and [`RootId`]: logical paths, the only paths the core sees.
//! - [`Loc`], [`TextLoc`], [`LineIndex`]: where a diagnostic points; columns in Unicode scalar
//!   values.
//! - [`ErrorCode`] and [`codes`]: the registry `codes.tsv` (spec 20.3.2), one constant per
//!   active code; [`OtherCode`] for adapter, limit, warning and hint identifiers.
//! - [`Diagnostic`] with its [`Kind`], [`Context`] (the five of spec 3.6.3) and extra
//!   [`Value`]s.
//! - [`render::to_text`] and [`render::to_json`].
//!
//! Memory and parallelism: a diagnostic is a few small owned values; codes are two-byte
//! handles into a table built at compile time; paths share their text. Every type is `Send`
//! and `Sync` and there is no global state, so parallel generations build their diagnostics
//! independently. Use [`sort`] for location order only, never for runtime event streams.

#![forbid(unsafe_code)]

mod code;
mod diagnostic;
mod loc;
mod path;
pub mod render;

pub use code::{BadCode, Code, ErrorCode, OtherCode, codes};
pub use diagnostic::{
    Context, Diagnostic, Exact, Frame, Kind, PlacementStep, PreflightStage, Related, Value, sort,
};
pub use loc::{LineCol, LineIndex, Loc, Span, TextLoc};
pub use path::{PathError, PathErrorKind, RootId, VPath};
