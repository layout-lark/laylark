use laylark_diag::{Diagnostic, LineIndex, OtherCode, Span, TextLoc, codes};

use super::names;
use crate::Cst;

#[derive(Clone, Copy)]
pub(super) enum Failure<'a> {
    System { span: Span, name: &'a str },
    Duplicate { span: Span, name: &'a str, previous: Span },
    Unknown { span: Span, name: &'a str, template: bool },
    Abstract(Span),
    Limit { span: Span, message: &'static str },
}

impl Failure<'_> {
    pub(super) fn span(self) -> Span {
        match self {
            Self::System { span, .. }
            | Self::Duplicate { span, .. }
            | Self::Unknown { span, .. }
            | Self::Limit { span, .. }
            | Self::Abstract(span) => span,
        }
    }

    pub(super) fn render(self, cst: &Cst) -> Box<Diagnostic> {
        let raw = std::str::from_utf8(cst.source().bytes()).expect("checked module text");
        let index = LineIndex::new(raw);
        let loc = |span| TextLoc::of(cst.source().path().clone(), raw, &index, span);
        let diagnostic = match self {
            Self::System { name, .. } => Diagnostic::error(
                codes::E3_12,
                format!("{name} is a system constant and cannot be rebound"),
            )
            .with_suggestion("choose another name (3.1.9)"),
            Self::Duplicate { name, previous, .. } => Diagnostic::error(
                codes::E3_3,
                format!("{name:?} is already bound at module top level"),
            )
            .with_related(loc(previous), "first module binding"),
            Self::Unknown { name, template, .. } => {
                if let Some(hint) = names::removed(name) {
                    Diagnostic::error(codes::E2_8, format!("{name} is a removed builtin"))
                        .with_suggestion(hint)
                } else if template {
                    Diagnostic::error(
                        codes::E5_3,
                        format!("undefined name {name:?} in the @cell name template"),
                    )
                } else {
                    let d = Diagnostic::error(codes::E3_1, format!("undefined name {name:?}"));
                    match name {
                        "gds" => d.with_suggestion("use layer(L, D)"),
                        "REQUIRED" => d.with_suggestion("use ABSTRACT in an @abstract class"),
                        "BOUNDARY" => {
                            d.with_suggestion("declare the structure bounds with set_bbox(box)")
                        }
                        _ => d,
                    }
                }
            }
            Self::Abstract(_) => Diagnostic::error(
                codes::E2_12,
                "ABSTRACT requires an @abstract class and must be the whole attribute value or non-initializer method body",
            ),
            Self::Limit { message, .. } => {
                let limit =
                    OtherCode::from_parts("limit", "syntax-resolution").expect("static code");
                Diagnostic::resource_abort(limit, message)
            }
        };
        Box::new(diagnostic.at(loc(self.span())))
    }
}
