//! Sweep status ordered by vertical position. An implicit AVL sequence permits replacing a
//! whole group at a known rank without changing an Ord key stored in a standard container.

use super::Atom;
use crate::{GeomContext, GeomResult, Point, exact::cross_wide as cross};

type Link = Option<Box<Node>>;
#[derive(Default)]
pub(super) struct Active(Link);

struct Node {
    id: usize,
    height: u32,
    size: usize,
    left: Link,
    right: Link,
}
fn size(l: &Link) -> usize {
    l.as_ref().map_or(0, |n| n.size)
}
fn height(l: &Link) -> u32 {
    l.as_ref().map_or(0, |n| n.height)
}

impl Node {
    fn refresh(&mut self) {
        self.height = 1 + height(&self.left).max(height(&self.right));
        self.size = 1 + size(&self.left) + size(&self.right);
    }
    fn rotate_left(mut self: Box<Self>) -> Box<Self> {
        let mut root = self.right.take().expect("right child");
        self.right = root.left.take();
        self.refresh();
        root.left = Some(self);
        root.refresh();
        root
    }
    fn rotate_right(mut self: Box<Self>) -> Box<Self> {
        let mut root = self.left.take().expect("left child");
        self.left = root.right.take();
        self.refresh();
        root.right = Some(self);
        root.refresh();
        root
    }
    fn balance(mut self: Box<Self>) -> Box<Self> {
        self.refresh();
        if height(&self.left) > height(&self.right) + 1 {
            let child = self.left.take().expect("tall left subtree");
            self.left = Some(if height(&child.right) > height(&child.left) {
                child.rotate_left()
            } else {
                child
            });
            return self.rotate_right();
        }
        if height(&self.right) > height(&self.left) + 1 {
            let child = self.right.take().expect("tall right subtree");
            self.right = Some(if height(&child.left) > height(&child.right) {
                child.rotate_right()
            } else {
                child
            });
            return self.rotate_left();
        }
        self
    }
    fn insert(root: Link, rank: usize, id: usize) -> Box<Self> {
        let Some(mut n) = root else {
            return Box::new(Self { id, height: 1, size: 1, left: None, right: None });
        };
        let left = size(&n.left);
        if rank <= left {
            n.left = Some(Self::insert(n.left.take(), rank, id));
        } else {
            n.right = Some(Self::insert(n.right.take(), rank - left - 1, id));
        }
        n.balance()
    }
    fn pop_first(mut n: Box<Self>) -> (usize, Link) {
        let Some(left) = n.left.take() else {
            return (n.id, n.right.take());
        };
        let (id, rest) = Self::pop_first(left);
        n.left = rest;
        (id, Some(n.balance()))
    }
    fn remove(mut n: Box<Self>, rank: usize) -> Link {
        let left = size(&n.left);
        match rank.cmp(&left) {
            std::cmp::Ordering::Less => {
                n.left = Self::remove(n.left.take().expect("left rank"), rank)
            }
            std::cmp::Ordering::Greater => {
                n.right = Self::remove(n.right.take().expect("right rank"), rank - left - 1)
            }
            std::cmp::Ordering::Equal => {
                let Some(right) = n.right.take() else {
                    return n.left.take();
                };
                let (id, rest) = Self::pop_first(right);
                n.id = id;
                n.right = rest;
            }
        }
        Some(n.balance())
    }
}

impl Active {
    pub(super) fn insert(&mut self, rank: usize, id: usize) {
        self.0 = Some(Node::insert(self.0.take(), rank, id));
    }
    pub(super) fn remove(&mut self, rank: usize) {
        self.0 = Node::remove(self.0.take().expect("ending atom is active"), rank);
    }
    pub(super) fn at(&self, mut rank: usize) -> Option<usize> {
        let mut node = self.0.as_ref();
        while let Some(n) = node {
            let left = size(&n.left);
            match rank.cmp(&left) {
                std::cmp::Ordering::Less => node = n.left.as_ref(),
                std::cmp::Ordering::Equal => return Some(n.id),
                std::cmp::Ordering::Greater => {
                    rank -= left + 1;
                    node = n.right.as_ref();
                }
            }
        }
        None
    }
    /// Rank of the first atom through or above p, in the status just before its event.
    pub(super) fn locate(
        &self,
        ctx: &mut GeomContext,
        p: &Point,
        atoms: &[Atom],
    ) -> GeomResult<usize> {
        let mut node = self.0.as_ref();
        let mut rank = 0;
        while let Some(n) = node {
            let atom = &atoms[n.id];
            if cross(ctx, &atom.a, &atom.b, p)?.is_positive() {
                rank += 1 + size(&n.left);
                node = n.right.as_ref();
            } else {
                node = n.left.as_ref();
            }
        }
        Ok(rank)
    }
}
