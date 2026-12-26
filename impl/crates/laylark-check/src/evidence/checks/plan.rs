//! The geometry walk may stop before the logical walk. Keep both counts.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Expanded,
    Forced,
    Hidden,
}
#[derive(Debug)]
pub struct Decision {
    pub parent: u64,
    pub(crate) ordinal: usize,
    pub placement: u64,
    pub copies: u64,
    pub complexity: u64,
    pub action: Action,
}

pub(super) struct Entry {
    pub cell: usize,
    pub ordinal: usize,
    pub effect: Effect,
    pub passthrough: bool,
    pub opaque: bool,
    pub start: usize,
    pub unknown: usize,
    pub decl: usize,
    pub end: usize,
    pub hidden: bool,
    pub boundary: bool,
    pub(super) depth: u64,
}
// A depth cut still needs a bounded logical walk for interfaces, envelopes
// and waiver matching. It does not expand the hidden geometry.
pub(super) fn interface_limit(level: CheckLevel, limit: u64) -> u64 {
    if level == CheckLevel::Full { limit } else { limit.max(100_000) }
}

pub(in crate::evidence) struct Trace {
    limit: u64,
    pub(super) remaining: u64,
    pub(in crate::evidence) current_cell: Option<usize>,
    pub(super) expected: u64,
    pub(super) skipped: u64,
    pub(super) entries: Vec<Entry>,
    pub decisions: Vec<Decision>,
    pub level: CheckLevel,
    costs: Vec<u64>,
}
impl Trace {
    pub(super) fn new(
        c: &mut GeomContext,
        cells: &[Cell<'_>],
        level: CheckLevel,
        limit: u64,
    ) -> Result<Self> {
        let remaining = limit
            .checked_sub(1)
            .ok_or_else(|| Error::limit_exceeded("limit:occurrences", 1, limit))?; // root
        // Kahn order over the validated generation DAG, then saturating
        // bottom-up weights. No recursive descent through shared generations.
        c.work(cells.len() as u64)?;
        let mut incoming = vec_for(cells.len())?;
        incoming.resize(cells.len(), 0u64);
        for cell in cells {
            for r in &cell.children {
                c.work(1)?;
                incoming[r.target] =
                    incoming[r.target].checked_add(1).ok_or(Error::limit("limit:references"))?;
            }
        }
        let mut queue = vec_for(cells.len())?;
        for (i, &n) in incoming.iter().enumerate() {
            if n == 0 {
                queue.push(i)
            }
        }
        let mut head = 0;
        while let Some(&i) = queue.get(head) {
            head += 1;
            for r in &cells[i].children {
                incoming[r.target] -= 1;
                if incoming[r.target] == 0 {
                    queue.push(r.target)
                }
            }
        }
        if queue.len() != cells.len() {
            return Err(Invalid("cyclic placement graph"));
        }
        let mut costs = vec_for(cells.len())?;
        costs.resize(cells.len(), 0u64);
        for &i in queue.iter().rev() {
            let cell = &cells[i];
            let g = cell.row;
            let shapes = g
                .get("source_shape_count")
                .and_then(Value::as_u64)
                .unwrap_or(cell.env.len() as u64);
            let mut cost = 1 + shapes.min(65);
            for key in ["pins", "devices"] {
                cost += (arr(field(g, key)?)?.len() as u64).min(65)
            }
            for r in &cell.children {
                let (w, h) = r.record.array.unwrap_or((1, 1));
                cost = (cost + w.min(65) * h.min(65) * (1 + costs[r.target])).min(65);
            }
            costs[i] = cost.min(65);
        }
        Ok(Self {
            limit,
            remaining,
            level,
            costs,
            current_cell: None,
            expected: 0,
            skipped: 0,
            entries: Vec::new(),
            decisions: Vec::new(),
        })
    }
    pub(in crate::evidence) fn enter(
        &mut self,
        c: &mut GeomContext,
        s: &mut Scene,
        cells: &[Cell<'_>],
        f: &walk::Frame<'_>,
        dbu: &Num,
        uncertain: &mut bool,
    ) -> Result<bool> {
        let cell = cells.get(f.cell).ok_or(Invalid("occurrence cell"))?;
        let n = arr(field(cell.row, "assertions")?)?.len() as u64;
        let count = if f.incoming.is_some() && self.level != CheckLevel::Full {
            &mut self.skipped
        } else {
            &mut self.expected
        };
        *count = count.checked_add(n).ok_or(Error::limit("limit:assertions"))?;
        let mut entry = Entry {
            cell: f.cell,
            ordinal: f.ordinal,
            effect: f.effect.clone(),
            passthrough: false,
            opaque: f.opaque.is_some(),
            start: s.areas.len(),
            unknown: s.unknown.len(),
            decl: s.declarations.len(),
            end: 0,
            hidden: false,
            boundary: false,
            depth: 0,
        };
        if let Some(edge) = f.incoming {
            let occ = &s.occurrences[index(f.id)?];
            let parent = occ.parent.ok_or(Invalid("placement parent"))?;
            let prev = &self.entries[index(parent)?];
            let r = edge.record;
            entry.passthrough = prev.passthrough
                || r.flags & 6 != 0
                || r.mag != 1.into()
                || !matches!(r.angle.to_i64(), Some(0 | 90 | 180 | 270));
            let forced = matches!(cells[f.cell].row.get("check_flatten"), Some(Value::Bool(true)));
            let (w, h) = r.array.unwrap_or((1, 1));
            let copies = w.checked_mul(h).ok_or(Error::limit("limit:occurrences"))?;
            let cost = (copies.min(65) * self.costs[f.cell]).min(65);
            let take = forced
                || match self.level {
                    CheckLevel::Full => true,
                    CheckLevel::Depth(k) => prev.depth < k,
                    CheckLevel::Auto => cost <= 64,
                };
            entry.hidden = prev.hidden || !take;
            entry.boundary = !prev.hidden && !take;
            // Auto reports physical path length, including forced edges.
            entry.depth = prev
                .depth
                .checked_add(u64::from(self.level == CheckLevel::Auto || !forced))
                .ok_or(Error::limit("limit:depth"))?;
            if !prev.hidden && f.element.is_none_or(|xy| xy == (0, 0)) {
                let action = if forced {
                    Action::Forced
                } else if take {
                    Action::Expanded
                } else {
                    Action::Hidden
                };
                push(
                    &mut self.decisions,
                    Decision {
                        parent,
                        ordinal: f.ordinal,
                        placement: occ.placement,
                        copies,
                        complexity: cost,
                        action,
                    },
                )?;
                if take {
                    // The decision is observable even if the copy budget denies entry.
                    let used = self.limit.saturating_sub(self.remaining);
                    self.remaining = self.remaining.checked_sub(copies).ok_or_else(|| {
                        Error::limit_exceeded(
                            "limit:occurrences",
                            u128::from(used) + u128::from(copies),
                            self.limit,
                        )
                    })?;
                }
            }
            if entry.boundary {
                for (l, b) in &cells[f.cell].env {
                    c.work(1)?;
                    let layer = l.clone();
                    match b {
                        Bounds::Empty => {}
                        Bounds::Unknown => push(&mut s.unknown, Unknown { layer, source: f.id })?,
                        Bounds::Known(b) => {
                            let raw = Region::from_box(c, b.clone())?;
                            let geometry = f.effect.region(c, &raw, dbu, uncertain)?;
                            walk::add_area(c, s, layer, geometry, f.opaque, true)?
                        }
                    }
                }
            }
        }
        let visible = !entry.hidden;
        push(&mut self.entries, entry)?;
        Ok(visible)
    }
    pub(super) fn close(&mut self, s: &Scene) -> Result<()> {
        for i in (0..self.entries.len()).rev() {
            self.entries[i].end = self.entries[i].end.max(i + 1);
            if let Some(p) = s.occurrences[i].parent {
                let end = self.entries[i].end;
                let parent = &mut self.entries[index(p)?];
                parent.end = parent.end.max(end)
            }
        }
        Ok(())
    }
}
