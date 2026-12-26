use crate::{NodeKind as N, TokenKind as K};

pub(super) fn group(kind: K) -> Option<N> {
    Some(match kind {
        K::LParen => N::Parentheses,
        K::LBracket => N::Brackets,
        K::LBrace => N::Braces,
        K::FStringStart => N::FString,
        K::FieldStart => N::Replacement,
        _ => return None,
    })
}

pub(super) fn closer(kind: N) -> Option<(K, N)> {
    Some(match kind {
        N::Parentheses => (K::RParen, N::MissingRParen),
        N::Brackets => (K::RBracket, N::MissingRBracket),
        N::Braces => (K::RBrace, N::MissingRBrace),
        N::FString => (K::FStringEnd, N::MissingFStringEnd),
        N::Replacement => (K::FieldEnd, N::MissingFieldEnd),
        _ => return None,
    })
}

pub(super) fn is_ordinary(kind: K) -> bool {
    matches!(kind, K::RParen | K::RBracket | K::RBrace)
}

pub(super) fn is_closer(kind: K) -> bool {
    is_ordinary(kind) || matches!(kind, K::FStringEnd | K::FieldEnd)
}
