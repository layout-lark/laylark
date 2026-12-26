use std::sync::Arc;

use laylark_diag::{Span, codes};

use super::{K, Parser, Problem, R};
use crate::source::offset;
use crate::{Cst, Limits, Source, TemplateField, TemplatePart, check, parse_cst};

pub(crate) fn template(
    cst: &Cst,
    value: &str,
    anchor: Span,
    remaining: &mut Limits,
) -> R<Box<[TemplatePart]>> {
    let invalid = || Problem::new(codes::E5_3, anchor, "invalid cell name template");
    let budget = || Problem {
        resource: true,
        ..Problem::new(codes::E5_3, anchor, "cell name template exceeds syntax limits")
    };
    let bytes = value.as_bytes();
    let mut at = 0;
    let mut literal = Vec::new();
    let mut parts = Vec::new();
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'{' | b'}' if bytes.get(at + 1) == Some(&byte) => {
                literal.push(byte);
                at += 2;
            }
            b'}' => return Err(invalid()),
            b'{' => {
                let start = at + 1;
                let end = field_end(bytes, start).ok_or_else(invalid)?;
                let mut field = Vec::with_capacity(end - start + 2);
                field.push(b'(');
                field.extend_from_slice(&bytes[start..end]);
                field.push(b')');
                let source = Source::new(cst.source().path().clone(), Arc::from(field));
                // All decoded fields in a file share an arena budget. Each has a
                // synthetic source and CST, in addition to its AST payload.
                let field = parse_cst(source, *remaining).map_err(|_| budget())?;
                remaining.tokens -= offset(field.tokens().len());
                remaining.nodes -= offset(field.node_count());
                if !field.diagnostics().is_empty() {
                    return Err(invalid());
                }
                let mut parser = Parser::new(&field);
                let at_template = |e: Problem| if e.resource { budget() } else { invalid() };
                parser.need_kind(K::LParen).map_err(at_template)?;
                let id = parser.sequence().map_err(at_template)?;
                parser.need_kind(K::RParen).map_err(at_template)?;
                check::fragment(&field, &parser.ast, id).map_err(at_template)?;
                let ast = parser.ast;
                flush(&mut parts, &mut literal);
                parts.push(TemplatePart::Field(Box::new(TemplateField {
                    cst: field,
                    ast,
                    root: id,
                })));
                at = end + 1;
            }
            _ => {
                literal.push(byte);
                at += 1;
            }
        }
    }
    flush(&mut parts, &mut literal);
    Ok(parts.into_boxed_slice())
}

fn flush(parts: &mut Vec<TemplatePart>, literal: &mut Vec<u8>) {
    if !literal.is_empty() {
        let text = String::from_utf8(std::mem::take(literal)).expect("decoded template is UTF-8");
        parts.push(TemplatePart::Text(text.into_boxed_str()));
    }
}

fn field_end(bytes: &[u8], mut at: usize) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    while let Some(&b) = bytes.get(at) {
        if b == b'\\' {
            return None;
        }
        if let Some(mark) = quote {
            if mark == b {
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'(' | b'[' | b'{' => depth += 1,
                b'}' if depth == 0 => return Some(at),
                b')' | b']' | b'}' if depth > 0 => depth -= 1,
                b':' if depth == 0 => return None,
                b'!' if depth == 0 && bytes.get(at + 1) != Some(&b'=') => return None,
                _ => {}
            }
        }
        at += 1;
    }
    None
}
