use super::Line;
use crate::{GeomContext, GeomResult};

#[derive(Clone, Copy, Default)]
struct Node {
    min: i64,
    max: i64,
    lazy: i64,
}

impl Node {
    fn shift(&mut self, delta: i64) {
        self.min += delta;
        self.max += delta;
        self.lazy += delta;
    }
}

pub(super) struct CoverTree {
    span: usize,
    nodes: Vec<Node>,
}

impl CoverTree {
    pub(super) fn new(span: usize) -> GeomResult<Self> {
        let len = span.checked_mul(4).ok_or_else(GeomContext::capacity_error)?;
        let mut nodes = Vec::new();
        nodes.try_reserve_exact(len).map_err(|_| GeomContext::capacity_error())?;
        nodes.resize(len, Node::default());
        Ok(Self { span, nodes })
    }

    pub(super) fn update(
        &mut self,
        ctx: &mut GeomContext,
        lo: usize,
        hi: usize,
        delta: i64,
        line: &mut Line<'_>,
    ) -> GeomResult<()> {
        self.visit(ctx, 1, 0..self.span, lo..hi, delta, line)
    }

    fn visit(
        &mut self,
        ctx: &mut GeomContext,
        id: usize,
        span: std::ops::Range<usize>,
        edit: std::ops::Range<usize>,
        delta: i64,
        line: &mut Line<'_>,
    ) -> GeomResult<()> {
        ctx.tree_visit()?;
        let n = self.nodes[id];
        if edit.start <= span.start && span.end <= edit.end {
            let disappears = n.max + delta == 0;
            let appears = n.max == 0;
            if disappears || appears {
                line.emit(ctx, span.start, span.end, appears)?;
            }
            if disappears || appears || (n.min > 0 && n.min + delta > 0) {
                self.nodes[id].shift(delta);
                return Ok(());
            }
        }
        let mid = span.start + (span.end - span.start) / 2;
        let left = 2 * id;
        let right = left + 1;
        if n.lazy != 0 {
            self.nodes[left].shift(n.lazy);
            self.nodes[right].shift(n.lazy);
        }
        if edit.start < mid {
            self.visit(ctx, left, span.start..mid, edit.clone(), delta, line)?;
        }
        if edit.end > mid {
            self.visit(ctx, right, mid..span.end, edit, delta, line)?;
        }
        self.nodes[id] = Node {
            min: self.nodes[left].min.min(self.nodes[right].min),
            max: self.nodes[left].max.max(self.nodes[right].max),
            lazy: 0,
        };
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BinaryOp {
    Union,
    Intersection,
    Difference,
    Xor,
}

#[inline]
fn eval_uniform(op: BinaryOp, a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match op {
        BinaryOp::Union => match (a, b) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        },
        BinaryOp::Intersection => match (a, b) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        },
        BinaryOp::Difference => match (a, b) {
            (Some(false), _) | (_, Some(true)) => Some(false),
            (Some(true), Some(false)) => Some(true),
            _ => None,
        },
        BinaryOp::Xor => match (a, b) {
            (Some(a), Some(b)) => Some(a ^ b),
            _ => None,
        },
    }
}

#[derive(Clone, Copy, Default)]
struct BiNode {
    min_a: i64,
    max_a: i64,
    lazy_a: i64,
    min_b: i64,
    max_b: i64,
    lazy_b: i64,
}

impl BiNode {
    fn shift(&mut self, da: i64, db: i64) {
        self.min_a += da;
        self.max_a += da;
        self.lazy_a += da;
        self.min_b += db;
        self.max_b += db;
        self.lazy_b += db;
    }
}

pub(super) struct BiCoverTree {
    span: usize,
    op: BinaryOp,
    nodes: Vec<BiNode>,
}

impl BiCoverTree {
    pub(super) fn new(span: usize, op: BinaryOp) -> GeomResult<Self> {
        let len = span.checked_mul(4).ok_or_else(GeomContext::capacity_error)?;
        let mut nodes = Vec::new();
        nodes.try_reserve_exact(len).map_err(|_| GeomContext::capacity_error())?;
        nodes.resize(len, BiNode::default());
        Ok(Self { span, op, nodes })
    }

    pub(super) fn update(
        &mut self,
        ctx: &mut GeomContext,
        lo: usize,
        hi: usize,
        da: i64,
        db: i64,
        line: &mut Line<'_>,
    ) -> GeomResult<()> {
        self.visit(ctx, 1, 0..self.span, lo..hi, da, db, line)
    }

    #[expect(clippy::too_many_arguments, reason = "segment-tree recursive state")]
    fn visit(
        &mut self,
        ctx: &mut GeomContext,
        id: usize,
        span: std::ops::Range<usize>,
        edit: std::ops::Range<usize>,
        da: i64,
        db: i64,
        line: &mut Line<'_>,
    ) -> GeomResult<()> {
        ctx.tree_visit()?;
        let n = self.nodes[id];
        if edit.start <= span.start && span.end <= edit.end {
            let a_before = if n.max_a == 0 {
                Some(false)
            } else if n.min_a > 0 {
                Some(true)
            } else {
                None
            };
            let a_after = if n.max_a + da == 0 {
                Some(false)
            } else if n.min_a + da > 0 {
                Some(true)
            } else {
                None
            };
            let b_before = if n.max_b == 0 {
                Some(false)
            } else if n.min_b > 0 {
                Some(true)
            } else {
                None
            };
            let b_after = if n.max_b + db == 0 {
                Some(false)
            } else if n.min_b + db > 0 {
                Some(true)
            } else {
                None
            };
            if let (Some(was), Some(now)) = (
                eval_uniform(self.op, a_before, b_before),
                eval_uniform(self.op, a_after, b_after),
            ) {
                if was != now {
                    line.emit(ctx, span.start, span.end, now)?;
                }
                self.nodes[id].shift(da, db);
                return Ok(());
            }
        }
        let mid = span.start + (span.end - span.start) / 2;
        let left = 2 * id;
        let right = left + 1;
        if n.lazy_a != 0 || n.lazy_b != 0 {
            self.nodes[left].shift(n.lazy_a, n.lazy_b);
            self.nodes[right].shift(n.lazy_a, n.lazy_b);
        }
        if edit.start < mid {
            self.visit(ctx, left, span.start..mid, edit.clone(), da, db, line)?;
        }
        if edit.end > mid {
            self.visit(ctx, right, mid..span.end, edit, da, db, line)?;
        }
        let l = self.nodes[left];
        let r = self.nodes[right];
        self.nodes[id] = BiNode {
            min_a: l.min_a.min(r.min_a),
            max_a: l.max_a.max(r.max_a),
            lazy_a: 0,
            min_b: l.min_b.min(r.min_b),
            max_b: l.max_b.max(r.max_b),
            lazy_b: 0,
        };
        Ok(())
    }
}
