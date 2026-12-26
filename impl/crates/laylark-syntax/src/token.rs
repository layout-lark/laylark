use laylark_diag::Span;

/// A lexical kind. Ordinary identifiers such as `package` and `use` are `Name` tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u16)]
pub enum TokenKind {
    Space,
    Comment,
    SoftLineBreak,
    Continuation,
    LineBreak,
    Indent,
    Dedent,
    Eof,
    Name,
    Keyword,
    Number,
    String,
    Bytes,
    FStringStart,
    FStringText,
    FStringEnd,
    FieldStart,
    FieldEnd,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Semicolon,
    Dot,
    Operator,
    Error,
}

impl TokenKind {
    pub fn is_trivia(self) -> bool {
        matches!(self, Self::Space | Self::Comment | Self::SoftLineBreak | Self::Continuation)
    }

    pub(crate) fn name(text: &[u8]) -> Self {
        match text {
            b"and" | b"as" | b"assert" | b"async" | b"await" | b"break" | b"class"
            | b"continue" | b"def" | b"del" | b"elif" | b"else" | b"except" | b"finally"
            | b"for" | b"from" | b"global" | b"if" | b"import" | b"in" | b"is" | b"lambda"
            | b"load" | b"nonlocal" | b"not" | b"or" | b"pass" | b"raise" | b"return" | b"try"
            | b"while" | b"with" | b"yield" => Self::Keyword,
            _ => Self::Name,
        }
    }
}

/// One token. Real tokens partition the input bytes. Virtual tokens have an empty span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub span: Span,
    pub kind: TokenKind,
}

pub(crate) fn punctuation(bytes: &[u8]) -> Option<(TokenKind, usize)> {
    use TokenKind as K;
    let kind = match *bytes.first()? {
        b'(' => K::LParen,
        b')' => K::RParen,
        b'[' => K::LBracket,
        b']' => K::RBracket,
        b'{' => K::LBrace,
        b'}' => K::RBrace,
        b',' => K::Comma,
        b':' if !bytes.starts_with(b":=") => K::Colon,
        b';' => K::Semicolon,
        b'.' if !bytes.starts_with(b"...") => K::Dot,
        b'+' | b'-' | b'*' | b'/' | b'%' | b'~' | b'&' | b'|' | b'^' | b'<' | b'>' | b'='
        | b'@' | b':' | b'.' => K::Operator,
        b'!' if bytes.starts_with(b"!=") => K::Operator,
        _ => return None,
    };
    let len = if kind != K::Operator {
        1
    } else {
        match bytes {
            [b'.', b'.', b'.', ..] => 3,
            [a, b, b'=', ..] if a == b && matches!(a, b'*' | b'/' | b'<' | b'>') => 3,
            [a, b, ..] if a == b && matches!(a, b'*' | b'/' | b'<' | b'>') => 2,
            [b'-', b'>', ..] => 2,
            [a, b'=', ..] if *a != b'~' => 2,
            _ => 1,
        }
    };
    Some((kind, len))
}
