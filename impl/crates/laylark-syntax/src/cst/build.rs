mod kinds;

use kinds::{closer, group, is_closer, is_ordinary};

use laylark_diag::{Span, codes};

use super::{ElementId, Node, NodeId, NodeKind as N, TokenId};
use crate::source::{Issue, Issues, Limit, Limits, Phase, offset};
use crate::{Token, TokenKind as K};

pub(super) fn run(
    tokens: &[Token],
    limits: Limits,
    issues: &mut Issues,
) -> Result<(Vec<Node>, Vec<u32>), Limit> {
    let mut b = Builder {
        tokens,
        limits,
        issues,
        nodes: Vec::new(),
        children: Vec::new(),
        pending: Vec::new(),
        frames: vec![Frame { kind: N::File, first: 0, at: 0 }],
    };
    for (index, token) in tokens.iter().copied().enumerate() {
        b.step(TokenId(offset(index)), token)?;
    }
    b.close()?;
    Ok((b.nodes, b.children))
}

struct Frame {
    kind: N,
    first: usize,
    at: u32,
}

struct Builder<'a> {
    tokens: &'a [Token],
    limits: Limits,
    issues: &'a mut Issues,
    nodes: Vec<Node>,
    children: Vec<u32>,
    pending: Vec<u32>,
    frames: Vec<Frame>,
}

impl Builder<'_> {
    fn step(&mut self, id: TokenId, token: Token) -> Result<(), Limit> {
        let at = token.span.start;
        match token.kind {
            K::Indent => {
                self.finish_statement(at)?;
                self.open(N::Suite, at)?;
                self.leaf(id);
            }
            K::Dedent | K::Eof => {
                self.finish_statement(at)?;
                if token.kind == K::Dedent && self.top() == N::Suite {
                    self.leaf(id);
                    self.close()?;
                } else if token.kind == K::Eof {
                    while self.top() == N::Suite {
                        self.close()?;
                    }
                    self.leaf(id);
                } else {
                    self.error_leaf(id, token.span, "unexpected dedent")?;
                }
            }
            K::LineBreak => {
                self.finish_groups(at)?;
                self.leaf(id);
                if self.top() == N::Statement {
                    self.close()?;
                }
            }
            kind if kind.is_trivia() => self.leaf(id),
            kind => {
                if matches!(self.top(), N::File | N::Suite) {
                    self.open(N::Statement, at)?;
                }
                if let Some(node) = group(kind) {
                    self.open(node, at)?;
                    self.leaf(id);
                } else if is_closer(kind) {
                    self.closing(id, token)?;
                } else if kind == K::Error {
                    self.open(N::Error, at)?;
                    self.leaf(id);
                    self.close()?;
                } else {
                    self.leaf(id);
                }
            }
        }
        Ok(())
    }

    fn closing(&mut self, id: TokenId, token: Token) -> Result<(), Limit> {
        let kind = token.kind;
        let at = token.span.start;
        let mut reported = false;
        while let Some((expected, missing)) = closer(self.top()) {
            if expected == kind {
                self.leaf(id);
                return self.close();
            }
            // An ordinary delimiter can recover other ordinary groups within this field.
            // A field end cannot close its containing string.
            if (is_ordinary(kind) && !is_ordinary(expected))
                || (kind == K::FieldEnd && expected == K::FStringEnd)
            {
                break;
            }
            if !reported {
                self.note(token.span, "mismatched closing delimiter");
                reported = true;
            }
            self.missing(missing, at)?;
        }
        if reported {
            self.wrap_error(id, at)
        } else {
            self.error_leaf(id, token.span, "unexpected closing delimiter")
        }
    }

    fn finish_statement(&mut self, at: u32) -> Result<(), Limit> {
        self.finish_groups(at)?;
        if self.top() == N::Statement {
            self.close()?;
        }
        Ok(())
    }

    fn finish_groups(&mut self, at: u32) -> Result<(), Limit> {
        while let Some((_, missing)) = closer(self.top()) {
            self.missing(missing, at)?;
        }
        Ok(())
    }

    fn missing(&mut self, kind: N, at: u32) -> Result<(), Limit> {
        self.complete(Frame { kind, at, first: self.pending.len() })?;
        self.close()
    }

    fn wrap_error(&mut self, id: TokenId, at: u32) -> Result<(), Limit> {
        self.open(N::Error, at)?;
        self.leaf(id);
        self.close()
    }

    fn error_leaf(&mut self, id: TokenId, span: Span, message: &'static str) -> Result<(), Limit> {
        self.note(span, message);
        self.wrap_error(id, span.start)
    }

    fn note(&mut self, span: Span, message: &'static str) {
        self.issues.push(Issue {
            phase: Phase::Tree,
            code: codes::E1_3,
            span,
            message,
            suggestion: None,
            next_line: false,
            first_column: false,
        });
    }

    fn top(&self) -> N {
        self.frames.last().expect("open root").kind
    }

    fn open(&mut self, kind: N, at: u32) -> Result<(), Limit> {
        if self.frames.len() > self.limits.nesting as usize {
            return Err(Limit::new("syntax-nesting", at as usize));
        }
        self.frames.push(Frame { kind, first: self.pending.len(), at });
        Ok(())
    }

    fn leaf(&mut self, id: TokenId) {
        self.pending.push(ElementId::Token(id).encode());
    }

    fn close(&mut self) -> Result<(), Limit> {
        let frame = self.frames.pop().expect("open node");
        self.complete(frame)
    }

    fn complete(&mut self, frame: Frame) -> Result<(), Limit> {
        if self.nodes.len() >= self.limits.nodes as usize {
            return Err(Limit::new("syntax-nodes", frame.at as usize));
        }
        let pending = &self.pending[frame.first..];
        let end = pending.last().map_or(frame.at, |&child| self.element_span(child).end);
        let node = Node {
            kind: frame.kind,
            span: Span { start: frame.at, end },
            first_child: offset(self.children.len()),
            child_count: offset(pending.len()),
        };
        self.children.extend_from_slice(pending);
        self.pending.truncate(frame.first);
        self.pending.push(ElementId::Node(NodeId(offset(self.nodes.len()))).encode());
        self.nodes.push(node);
        Ok(())
    }

    fn element_span(&self, encoded: u32) -> Span {
        match ElementId::decode(encoded) {
            ElementId::Node(id) => self.nodes[id.0 as usize].span,
            ElementId::Token(id) => self.tokens[id.0 as usize].span,
        }
    }
}
