use super::*;
use crate::planner::Layout;
impl Data<'_> {
    pub(super) fn layout(&self) -> Layout<'_> {
        Layout {
            graph: &self.graph,
            store: self,
            index: &self.index,
            cells: &self.cells,
            stats: &self.stats,
            disk: Some(self),
            sidecar: None,
        }
    }
}
impl crate::QueryFeed for Data<'_> {
    fn prepare_pick(&mut self, pick: query::Pick<'_>) -> Result<()> {
        use laylark_record::graph::{GraphBuilder, NodeDraft};

        self.selected = None;
        let Some(root_cell) = self.cells.get(pick.root as usize) else {
            return Ok(());
        };
        if !pick.layers.iter().any(|l| root_cell.disk_layers.contains(l)) {
            return Ok(());
        }
        // W16 expects a resident graph. Collect only intersecting references
        // from disk for this window, keeping original IDs and ordinals.
        let Some(selected) = self.layout().select(pick, self.budget)? else { return Ok(()) };
        let mut builder = GraphBuilder::new(usize::MAX);
        for (&node, structure) in &self.index.structures {
            let n = self.graph.node(node).ok_or(Error::Stale)?;
            builder.add_node(NodeDraft {
                name: n.name.to_vec(),
                local_extent: n.extent,
                counts: *n.counts,
                local_layers: self.cells[node as usize].layers.iter().copied().collect(),
                segment: Some(structure.segment),
                ..Default::default()
            })?;
        }
        for ((node, _), edge) in selected {
            builder.place(node, edge)?;
        }
        builder.commit_root(pick.root)?;
        self.selected = Some(builder.finish()?.0);
        Ok(())
    }
    fn snapshot(&self, revision: u64) -> query::Snapshot<'_> {
        query::Snapshot {
            revision,
            graph: self.selected.as_ref().unwrap_or(&self.graph),
            skeleton: self.skeleton,
            store: self,
        }
    }
    fn supply_query(&mut self, need: Need) -> Result<()> {
        self.supply_inner(need, false)
    }
}
