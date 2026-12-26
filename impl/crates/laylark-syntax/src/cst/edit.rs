use laylark_diag::Span;

use super::{Cst, ElementId, NodeId, NodeKind, TokenId};
use crate::TokenKind;
use crate::source::offset;

/// At a token boundary, choose the byte immediately before or after the position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CstStorage {
    pub tokens: usize,
    pub nodes: usize,
    pub child_entries: usize,
    /// Used bytes in the three core arrays. Excludes capacity, source, diagnostics and edit index.
    pub arena_bytes: usize,
}

const NO_PARENT: u32 = u32::MAX;

#[derive(Debug)]
pub(super) struct EditIndex {
    nodes: Vec<u32>,
    tokens: Vec<u32>,
    owners: Vec<u32>,
}

impl Cst {
    pub fn storage(&self) -> CstStorage {
        let tokens = self.tokens.len();
        let nodes = self.nodes.len();
        let child_entries = self.children.len();
        let arena_bytes = 12 * tokens + 20 * nodes + 4 * child_entries;
        CstStorage { tokens, nodes, child_entries, arena_bytes }
    }

    /// Original byte range for either kind of child.
    pub fn element_span(&self, id: ElementId) -> Option<Span> {
        match id {
            ElementId::Node(id) => self.node(id).map(|n| n.span),
            ElementId::Token(id) => self.token(id).map(|t| t.span),
        }
    }

    /// Find a real token (including trivia and recovery tokens) in logarithmic time.
    pub fn token_at(&self, at: u32, boundary: Boundary) -> Option<TokenId> {
        if at as usize > self.source.bytes().len() {
            return None;
        }
        let byte = match boundary {
            Boundary::Left => at.checked_sub(1)?,
            Boundary::Right => at,
        };
        let index = self.tokens.partition_point(|token| token.span.end <= byte);
        self.tokens.get(index).map(|_| TokenId(offset(index)))
    }

    /// Find the smallest structural node containing the selected token.
    pub fn node_at(&self, at: u32, boundary: Boundary) -> Option<NodeId> {
        self.parent(ElementId::Token(self.token_at(at, boundary)?))
    }

    /// Structural parent, independent of the display owner of trivia.
    pub fn parent(&self, element: ElementId) -> Option<NodeId> {
        let index = self.edit_index();
        let &parent = match element {
            ElementId::Node(id) => index.nodes.get(id.0 as usize)?,
            ElementId::Token(id) => index.tokens.get(id.0 as usize)?,
        };
        (parent != NO_PARENT).then_some(NodeId(parent))
    }

    /// Unique owner for one trivia token, whose original range remains available through `token`.
    pub fn trivia_owner(&self, id: TokenId) -> Option<ElementId> {
        self.token(id)?
            .kind
            .is_trivia()
            .then(|| ElementId::decode(self.edit_index().owners[id.0 as usize]))
    }

    fn edit_index(&self) -> &EditIndex {
        self.edits.get_or_init(|| Box::new(EditIndex::new(self)))
    }
}

impl EditIndex {
    fn new(cst: &Cst) -> Self {
        let mut nodes = vec![NO_PARENT; cst.nodes.len()];
        let mut tokens = vec![NO_PARENT; cst.tokens.len()];
        let mut statements = Vec::new();
        for (id, node) in cst.nodes.iter().enumerate() {
            let id = offset(id);
            if node.kind == NodeKind::Statement {
                statements.push((
                    node.span.start,
                    indentation(cst.source.bytes(), node.span.start),
                    id,
                ));
            }
            for &child in cst.child_slice(node) {
                match ElementId::decode(child) {
                    ElementId::Node(child) => nodes[child.0 as usize] = id,
                    ElementId::Token(child) => tokens[child.0 as usize] = id,
                }
            }
        }
        debug_assert!(statements.is_sorted_by_key(|stmt| stmt.0));
        let mut owners = tokens.clone();
        assign_comments(cst, &tokens, &statements, &mut owners);
        Self { nodes, tokens, owners }
    }
}

fn assign_comments(cst: &Cst, parents: &[u32], statements: &[(u32, u32, u32)], owners: &mut [u32]) {
    let mut line_code = None;
    let mut next_statement = 0;
    for (i, token) in cst.tokens.iter().enumerate() {
        let span = token.span;
        match token.kind {
            TokenKind::LineBreak | TokenKind::SoftLineBreak | TokenKind::Continuation => {
                line_code = None
            }
            TokenKind::Comment => {
                let parent = &cst.nodes[parents[i] as usize];
                let owner = if let Some(previous) = line_code {
                    ElementId::Token(previous)
                } else if matches!(parent.kind, NodeKind::File | NodeKind::Suite) {
                    while statements.get(next_statement).is_some_and(|stmt| stmt.0 < span.end) {
                        next_statement += 1;
                    }
                    let Some(&(_, indent, statement)) = statements.get(next_statement) else {
                        continue;
                    };
                    if indent != indentation(cst.source.bytes(), span.start) {
                        continue;
                    }
                    ElementId::Node(NodeId(statement))
                } else {
                    continue;
                };
                let mut first = i;
                while first > 0 && cst.tokens[first - 1].kind == TokenKind::Space {
                    first -= 1;
                }
                owners[first..=i].fill(owner.encode());
            }
            kind if !kind.is_trivia() && span.end > span.start => {
                line_code = Some(TokenId(offset(i)));
            }
            _ => {}
        }
    }
}

fn indentation(raw: &[u8], at: u32) -> u32 {
    let before = &raw[..at as usize];
    let start = before.iter().rposition(|b| !matches!(b, b' ' | b'\t' | 0x0c)).map_or(0, |i| i + 1);
    before[start..].iter().fold(0, |col, &b| match b {
        b'\t' => (col / 8 + 1) * 8,
        0x0c => 0,
        _ => col + 1,
    })
}
