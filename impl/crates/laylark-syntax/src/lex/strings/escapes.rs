use super::newline;

pub(super) fn scan(
    b: &[u8],
    start: usize,
    bytes: bool,
    raw: bool,
) -> (usize, Option<&'static str>) {
    let next = start + 1;
    let Some(&c) = b.get(next) else { return (next, Some("dangling escape")) };
    let nl = newline(b, next);
    if nl != 0 {
        return (next + nl, None);
    }
    if raw || matches!(c, b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' | b'\\' | b'\'' | b'"') {
        return (next + 1, None);
    }
    if matches!(c, b'0'..=b'7') {
        let mut end = next;
        let mut value = 0;
        while end < next + 3 {
            let Some(digit @ b'0'..=b'7') = b.get(end).copied() else { break };
            value = value * 8 + u32::from(digit - b'0');
            end += 1;
        }
        return (end, (!bytes && value > 127).then_some("octal escape above 127 in a string"));
    }
    let digits = match c {
        b'x' => 2,
        b'u' => 4,
        b'U' => 8,
        _ => return (next + usize::from(c.is_ascii()), Some("invalid escape sequence")),
    };
    let mut value = 0;
    let mut end = next + 1;
    for _ in 0..digits {
        let Some(digit) = b.get(end).and_then(|&d| char::from(d).to_digit(16)) else {
            return (end, Some("malformed hexadecimal escape"));
        };
        value = value * 16 + digit;
        end += 1;
    }
    let message = if c == b'x' && !bytes && value > 127 {
        Some("hexadecimal escape above 127 in a string")
    } else if c != b'x' && char::from_u32(value).is_none() {
        Some("escape is not a Unicode scalar value")
    } else {
        None
    };
    (end, message)
}
