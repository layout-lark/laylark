//! The archived corpora predate 0.2. Adapt a copy for the v2 pass only.
use std::sync::Arc;

use laylark_syntax::{Limits, Source, TokenKind, parse_cst};

pub(super) fn for_v2(source: Source) -> Source {
    let cst = parse_cst(source.clone(), Limits::default()).expect("bounded fixture");
    let mut tokens = cst.tokens().iter().filter(|t| !t.kind.is_trivia()).peekable();
    if tokens.peek().is_some_and(|t| t.kind == TokenKind::String) {
        tokens.next();
        if tokens.next().is_none_or(|t| t.kind != TokenKind::LineBreak) {
            return source;
        }
    }
    for word in ["from", "__future__", "import"] {
        if tokens.next().and_then(|t| source.slice(t.span)) != Some(word.as_bytes()) {
            return source;
        }
    }
    let Some(version) = tokens.next() else { return source };
    if !matches!(source.slice(version.span), Some(b"laylark_1_0" | b"laylark_0_1"))
        || tokens.next().is_none_or(|t| t.kind != TokenKind::LineBreak)
    {
        return source;
    }
    let mut bytes = source.bytes().to_vec();
    bytes[version.span.start as usize..version.span.end as usize].copy_from_slice(b"laylark_0_2");
    Source::new(source.path().clone(), Arc::from(bytes))
}
