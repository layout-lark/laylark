//! Plan spacing and bracket breaks without reference to input columns.

use laylark_syntax::{Ast, Expr, Import, Stmt, Token, TokenKind as K};

use crate::{FormatError as Error, Result, spelling};

#[derive(Clone, Copy, Default)]
pub(super) struct Style {
    pub space: bool,
    pub blank: u8,
    pub split: bool,
    pub opaque: bool,
    prefix: bool,
}

struct Group {
    open: usize,
    start: u64,
    subscript: bool,
}

pub(super) fn opens(k: K) -> bool {
    matches!(k, K::LParen | K::LBracket | K::LBrace)
}

pub(super) fn closes(k: K) -> bool {
    matches!(k, K::RParen | K::RBracket | K::RBrace)
}

// Move a section boundary ahead of its contiguous standalone comments.
fn section(tokens: &[Token], mut at: usize) -> usize {
    let mut newline = false;
    for (i, token) in tokens[..at].iter().enumerate().rev() {
        match token.kind {
            K::Dedent | K::Space => {}
            K::SoftLineBreak if !newline => newline = true,
            K::Comment if newline => {
                at = i;
                newline = false;
            }
            _ => break,
        }
    }
    at
}

fn annotate(ast: &Ast, tokens: &[Token], styles: &mut [Style]) -> Result<()> {
    for (_, node) in ast.expressions() {
        if matches!(node.kind, Expr::Unary("+" | "-" | "~", _) | Expr::Star(_)) {
            styles.get_mut(node.head.first_token as usize).ok_or(Error::InvalidTree)?.prefix = true;
        }
    }
    let mut imports = ast.info().imports.iter().peekable();
    let mut previous_def = false;
    let mut previous_import = false;
    for &id in ast.body() {
        let node = ast.statement(id);
        let definition = matches!(node.kind, Stmt::Def(_) | Stmt::Class { .. });
        let import = imports
            .next_if(|item| match item {
                Import::Load { statement, .. } => *statement == id,
            })
            .is_some();
        let blank = if definition || previous_def || (previous_import && !import) { 2 } else { 0 };
        if blank != 0 {
            let at = section(tokens, node.head.first_token as usize);
            styles.get_mut(at).ok_or(Error::InvalidTree)?.blank = blank;
        }
        previous_def = definition;
        previous_import = import;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Previous {
    kind: K,
    tight: bool,
    value: bool,
}

fn space(prev: Previous, kind: K, compact_equals: bool) -> bool {
    if closes(kind) || matches!(kind, K::Comma | K::Colon | K::Semicolon) {
        return false;
    }
    // Joining an integer and a dot would turn an attribute into a decimal.
    if kind == K::Dot {
        return prev.kind == K::Number;
    }
    if matches!(kind, K::LParen | K::LBracket) && prev.value {
        return false;
    }
    !compact_equals && !prev.tight
}

pub(super) fn plan(
    ast: &Ast,
    tokens: &[Token],
    text: &str,
    width: Option<u32>,
) -> Result<Vec<Style>> {
    let mut styles = Vec::new();
    styles.try_reserve_exact(tokens.len()).map_err(|_| Error::Allocation)?;
    styles.resize(tokens.len(), Style::default());
    annotate(ast, tokens, &mut styles)?;
    let mut stack: Vec<Group> = Vec::new();
    let mut previous: Option<Previous> = None;
    let mut column = 0_u64;
    let mut indent = 0_u64;
    let mut in_string = false;
    for (i, token) in tokens.iter().enumerate() {
        let k = token.kind;
        let raw = spelling(text, token.span)?;
        if in_string {
            styles[i].opaque = true;
            in_string = k != K::FStringEnd;
        } else {
            match k {
                K::Indent => indent = indent.checked_add(4).ok_or(Error::Overflow)?,
                K::Dedent => indent = indent.checked_sub(4).ok_or(Error::InvalidTree)?,
                K::LineBreak => previous = None,
                _ if k.is_trivia() || k == K::Eof => continue,
                _ => {}
            }
            if matches!(k, K::Indent | K::Dedent | K::LineBreak) {
                column = indent;
                continue;
            }
            in_string = k == K::FStringStart;
            let follows_value = previous.is_some_and(|p| p.value);
            let compact = raw == "=" && !stack.is_empty();
            let slice = k == K::Colon && stack.last().is_some_and(|g| g.subscript);
            let prefix =
                styles[i].prefix || raw == "@" || (matches!(raw, "*" | "**") && !follows_value);
            styles[i].space = previous.is_some_and(|p| space(p, k, compact));
            previous = Some(Previous {
                kind: k,
                tight: opens(k) || k == K::Dot || compact || slice || prefix,
                value: closes(k)
                    || matches!(k, K::Name | K::Number | K::Bytes | K::String | K::FStringStart)
                    || raw == "load",
            });
            if opens(k) {
                stack.try_reserve(1).map_err(|_| Error::Allocation)?;
                stack.push(Group {
                    open: i,
                    start: column,
                    subscript: k == K::LBracket && follows_value,
                });
            }
        }
        if let Some(width) = width {
            let chars = raw.chars().filter(|c| !matches!(c, '\r' | '\n')).count();
            column = column
                .checked_add(chars as u64)
                .and_then(|n| n.checked_add(u64::from(styles[i].space)))
                .ok_or(Error::Overflow)?;
            if !styles[i].opaque && closes(k) {
                let g = stack.pop().ok_or(Error::InvalidTree)?;
                let occupied = if stack.is_empty() {
                    column
                } else {
                    let left = (stack.len() as u64)
                        .checked_mul(4)
                        .and_then(|n| n.checked_add(indent))
                        .ok_or(Error::Overflow)?;
                    column
                        .checked_sub(g.start)
                        .and_then(|n| n.checked_add(left))
                        .ok_or(Error::Overflow)?
                };
                styles[g.open].split =
                    occupied > u64::from(width) && column.saturating_sub(g.start) > 2;
            }
        } else if !styles[i].opaque && closes(k) {
            stack.pop().ok_or(Error::InvalidTree)?;
        }
    }
    Ok(styles)
}
