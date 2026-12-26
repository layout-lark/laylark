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
