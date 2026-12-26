//! Certify physical subtrees without expanding array members or using the
//! caller's Rust stack. Each cursor visits resident and companion edges.
use super::*;
use crate::traverse::{Cursor, Visit};

#[derive(Clone, Copy)]
enum State {
    Fresh,
    Active,
    Done(Extent),
    Missing(Need),
}

struct Check<'a> {
    node: NodeId,
    cursor: Cursor,
    edge: Option<&'a Placement>,
    extent: Extent,
    rebuild: bool,
    omitted: bool,
}

fn include(extent: &mut Extent, b: Bounds) {
    *extent = Extent::Known(match *extent {
        Extent::Known(a) => Bounds {
            min: std::array::from_fn(|i| a.min[i].min(b.min[i])),
            max: std::array::from_fn(|i| a.max[i].max(b.max[i])),
        },
        _ => b,
    });
}

// Directory metadata suffices. Opening a geometry page would do work below
// the display boundary and could spuriously request an evicted page.
pub(super) fn directory(q: &Query<'_>, node: NodeId, work: &mut u64) -> Result<Extent> {
    let info = q.node(node)?;
    if info.segment.is_none() && info.counts[..5].iter().all(|&count| count == 0) {
        return Ok(info.extent);
    }
    let mut local = Extent::Empty;
    for page in q.segment(node)?.directory() {
        consume(work, 1)?;
        if page.uncullable {
            return Ok(Extent::Unknown);
        }
        for row in &page.layer_bounds {
            consume(work, 1)?;
            if row.has_absolute_width {
                return Ok(Extent::Unknown);
            }
            include(&mut local, row.bounds);
        }
    }
    for span in q.record.graph.virtual_flattens(node) {
        consume(work, 1)?;
        match directory(q, span.donor, work)? {
            Extent::Unknown => return Ok(Extent::Unknown),
            Extent::Empty => {}
            Extent::Known(b) => {
                let Some(mapped) =
                    laylark_record::graph::d4_transform_bounds(span.orient, span.offset_dbu, b)
                else {
                    return Ok(Extent::Unknown);
                };
                include(&mut local, mapped);
            }
        }
    }
    Ok(local)
}

#[derive(Default)]
pub(super) struct Proofs<'a> {
    nodes: Vec<State>,
    stack: Vec<Check<'a>>,
    lease: Option<Lease<'a>>,
}

impl<'a> Proofs<'a> {
    pub(super) fn extent(&mut self, q: &Query<'a>, node: NodeId, work: &mut u64) -> Result<Extent> {
        if self.nodes.is_empty() {
            let n = q.record.graph.node_count();
            consume(work, size(n)?)?;
            // One state and at most one active cursor per node on both targets.
            self.lease = Some(
                q.budget
                    .reserve(Class::Scratch, size(n)?.checked_mul(256).ok_or(Error::Reduce)?)?,
            );
            self.nodes = crate::buffer(n)?;
            self.nodes.resize(n, State::Fresh);
            self.stack = crate::buffer(n)?;
        }
        let result = self.visit(q, node, work);
        // Propagate a miss or an uncertified extent only along the active path.
        let state = match result {
            Ok(extent) => State::Done(extent),
            Err(Error::Need(n)) => State::Missing(n),
            Err(e) => return Err(e),
        };
        for frame in self.stack.drain(..) {
            self.nodes[index(frame.node)?] = state;
        }
        result
    }

    fn enter(&mut self, q: &Query<'a>, node: NodeId, work: &mut u64) -> Result<()> {
        consume(work, 1)?;
        let slot = self.nodes.get_mut(index(node)?).ok_or(Error::Protocol("unknown node"))?;
        match *slot {
            State::Active => return Err(Error::Protocol("placement cycle")),
            State::Missing(n) => return Err(Error::Need(n)),
            State::Done(_) => return Ok(()),
            State::Fresh => {}
        }
        let info = q.node(node)?;
        let rebuild = info.extent == Extent::Unknown;
        let local = match directory(q, node, work) {
            Err(Error::Need(n)) => {
                *slot = State::Missing(n);
                return Err(Error::Need(n));
            }
            result => result?,
        };
        if local == Extent::Unknown {
            *slot = State::Done(Extent::Unknown);
            return Ok(());
        }
        *slot = State::Active;
        self.stack.push(Check {
            node,
            cursor: Cursor::new(node, None),
            edge: None,
            extent: if rebuild { local } else { info.extent },
            rebuild,
            omitted: false,
        });
        Ok(())
    }

    fn visit(&mut self, q: &Query<'a>, root: NodeId, work: &mut u64) -> Result<Extent> {
        self.enter(q, root, work)?;
        while let Some(frame) = self.stack.last_mut() {
            if let Some(edge) = frame.edge.take() {
                let State::Done(child) = self.nodes[index(edge.child)?] else {
                    return Err(Error::Stale);
                };
                if child == Extent::Unknown {
                    return Ok(Extent::Unknown);
                }
                // Stored bounds do not establish that the reference transform
                // is supported. Validate it even when no rebuild is needed.
                let placement = array::Instances::placement(edge, child)?;
                // W15 leaves reference bounds unknown. Recover only these
                // omissions, from complete directories and certified children.
                if frame.rebuild {
                    frame.omitted |= edge.extent == Extent::Unknown;
                    if let Extent::Known(b) = child {
                        include(&mut frame.extent, placement.envelope(b)?);
                    }
                }
            }
            frame.edge = frame.cursor.next(
                q.record.graph,
                q.record.store,
                || consume(work, 1),
                &mut |event| {
                    if let Visit::MissingCompanion { node, page } = event {
                        return Err(Error::Need(Need::Companion(node, page)));
                    }
                    Ok(())
                },
            )?;
            if let Some(edge) = frame.edge {
                self.enter(q, edge.child, work)?;
            } else {
                if frame.rebuild && !frame.omitted {
                    return Ok(Extent::Unknown);
                }
                self.nodes[index(frame.node)?] = State::Done(frame.extent);
                self.stack.pop();
            }
        }
        let State::Done(extent) = self.nodes[index(root)?] else { return Err(Error::Stale) };
        Ok(extent)
    }
}
