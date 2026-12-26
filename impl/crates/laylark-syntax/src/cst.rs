mod build;
mod edit;

use std::sync::OnceLock;

use laylark_diag::{Diagnostic, Span};

use crate::source::{Abort, Issues, Limit, Limits, Phase, Source, offset};
use crate::{Token, lex};

pub use edit::{Boundary, CstStorage};

/// A node index scoped to one concrete tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId(u32);

/// A token index scoped to one concrete tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenId(u32);

/// A direct child of a concrete node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementId {
    Node(NodeId),
    Token(TokenId),
}

const TOKEN_BIT: u32 = 1 << 31;

impl ElementId {
    fn encode(self) -> u32 {
        match self {
            Self::Node(NodeId(id)) => id,
            Self::Token(TokenId(id)) => id | TOKEN_BIT,
        }
    }

    fn decode(id: u32) -> Self {
        if id & TOKEN_BIT == 0 {
            Self::Node(NodeId(id))
        } else {
            Self::Token(TokenId(id ^ TOKEN_BIT))
        }
    }
}

/// The constructs recognized by the structural parser. A statement is one logical line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u16)]
pub enum NodeKind {
    File,
    Statement,
    Suite,
    Parentheses,
    Brackets,
    Braces,
    FString,
    Replacement,
    Error,
    MissingRParen,
    MissingRBracket,
    MissingRBrace,
    MissingFStringEnd,
    MissingFieldEnd,
}

/// A concrete node and the range of bytes spanned by its children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub span: Span,
    pub kind: NodeKind,
    first_child: u32,
    child_count: u32,
}

/// Immutable source with its ordered tokens, arena-backed concrete tree and diagnostics.
#[derive(Debug)]
pub struct Cst {
    source: Source,
    tokens: Vec<Token>,
    nodes: Vec<Node>,
    children: Vec<u32>,
    diagnostics: Vec<Diagnostic>,
    edits: OnceLock<Box<edit::EditIndex>>,
    pub(crate) primary_phase: Option<Phase>,
}

/// Lex and group one file. On a syntax limit, return the original source and a resource diagnostic.
pub fn parse_cst(source: Source, limits: Limits) -> Result<Cst, Abort> {
    let limits = limits.capped();
    if source.bytes().len() > limits.source_bytes as usize {
        return Err(Limit::new("syntax-source-bytes", 0).abort(source));
    }
    let mut issues = Issues::new(limits);
    let tokens = match lex::run(source.bytes(), limits, &mut issues) {
        Ok(tokens) => tokens,
        Err(limit) => return Err(limit.abort(source)),
    };
    let (nodes, children) = match build::run(&tokens, limits, &mut issues) {
        Ok(tree) => tree,
        Err(limit) => return Err(limit.abort(source)),
    };
    let primary_phase = issues.first_phase();
    let diagnostics = issues.finish(&source);
    Ok(Cst { source, tokens, nodes, children, diagnostics, primary_phase, edits: OnceLock::new() })
}

impl Cst {
    pub fn source(&self) -> &Source {
        &self.source
    }

    pub fn root(&self) -> NodeId {
        NodeId(offset(self.nodes.len() - 1))
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0 as usize)
    }

    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn token(&self, id: TokenId) -> Option<&Token> {
        self.tokens.get(id.0 as usize)
    }

    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn children(&self, id: NodeId) -> Option<impl ExactSizeIterator<Item = ElementId> + '_> {
        Some(self.child_slice(self.node(id)?).iter().copied().map(ElementId::decode))
    }

    fn child_slice(&self, node: &Node) -> &[u32] {
        let start = node.first_child as usize;
        &self.children[start..start + node.child_count as usize]
    }

    /// Visit the real leaves of the tree in order, sending their original bytes to `sink`.
    pub fn write_original<E>(&self, mut sink: impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
        let mut stack = vec![self.child_slice(&self.nodes[self.root().0 as usize]).iter()];
        while let Some(frame) = stack.last_mut() {
            match frame.next().copied().map(ElementId::decode) {
                Some(ElementId::Node(id)) => {
                    stack.push(self.child_slice(&self.nodes[id.0 as usize]).iter())
                }
                Some(ElementId::Token(id)) => {
                    let span = self.tokens[id.0 as usize].span;
                    if span.start < span.end {
                        sink(self.source.slice(span).expect("token span within source"))?;
                    }
                }
                None => {
                    stack.pop();
                }
            }
        }
        Ok(())
    }
}

const _: () = {
    assert!(std::mem::size_of::<Token>() == 12);
    assert!(std::mem::size_of::<Node>() == 20);
};
