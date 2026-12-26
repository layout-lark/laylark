//! The lossless front end: a lexer that keeps decimal spellings, a lossless concrete syntax tree,
//! an abstract syntax tree with ranges, the chapter 1 whitelist, static name resolution
//! (toolchain.md 2.2; spec chapters 1 and 3). Interface I-09.
//!
//! `parse_cst` groups logical statements, indentation suites, delimiters and f-string fields
//! into a concrete tree. Its leaves preserve the input even when the lexer or tree reports errors.

#![forbid(unsafe_code)]

mod ast;
mod builder;
mod check;
mod cst;
mod grammar;
mod lex;
mod literals;
mod load_path;
mod operator;
mod resolve;
mod source;
mod token;

pub use ast::*;
pub use builder::*;
pub use check::Rule;
pub use cst::{Boundary, Cst, CstStorage, ElementId, Node, NodeId, NodeKind, TokenId, parse_cst};
pub use grammar::{ParseOptions, ParsedFile, parse, parse_v2};
pub use load_path::LoadPath;
pub use operator::{BinaryOp, UnaryOp};
pub use resolve::*;
pub use source::{Abort, Limits, Source};
pub use token::{Token, TokenKind};
