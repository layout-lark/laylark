use super::*;

use std::collections::VecDeque;

use crate::{RecordError, Result};

pub(super) fn summarize(
    nodes: &Nodes,
    calls: &mut [Vec<CallRun>],
    placements: &[Vec<Placement>],
    layers: &[Layer],
    own_layers: &[Vec<Layer>],
    own_extents: &[Extent],
    roots: impl Iterator<Item = (NodeId, Option<u64>)>,
) -> Result<Vec<Summary>> {
    let mut summaries: Vec<_> = own_extents
        .iter()
        .map(|&extent| Summary {
            extent,
            layers: Vec::new(),
            flattened: 0,
            generations: 1,
            work: 0,
            assertions: 0,
        })
        .collect();
    let call_children: Vec<_> =
        calls.iter().map(|runs| runs.iter().map(|run| run.child).collect()).collect();
    for i in children_first(&call_children)? {
        let mut generations = 0;
        let mut work = nodes.work[i];
        for run in &mut calls[i] {
            let child = &summaries[node_index(run.child)?];
            run.prefix_generations = generations;
            generations = add_product(generations, run.count, child.generations)?;
            work = add_product(work, run.count, child.work)?;
        }
        summaries[i].generations = generations.checked_add(1).ok_or(RecordError::Limit)?;
        summaries[i].work = work;
    }

    let mut references: Vec<Vec<_>> = placements
        .iter()
        .map(|edges| {
            edges
                .iter()
                .filter_map(|edge| match edge.elements {
                    PlacementElements::Reference { .. } => Some(edge.child),
                    PlacementElements::Flatten { .. } => None,
                })
                .collect()
        })
        .collect();
    // A reference already accounts for its occurrence, not every root sharing its node.
    let placed_roots: std::collections::BTreeSet<_> = placements[0]
        .iter()
        .filter(|p| matches!(p.elements, PlacementElements::Reference { .. }))
        .map(|p| {
            (
                p.child,
                match p.origin {
                    PlacementOrigin::Call(ordinal) => Some(ordinal),
                    PlacementOrigin::Argument
                    | PlacementOrigin::External
                    | PlacementOrigin::FlattenCopy(_) => None,
                },
            )
        })
        .collect();
    let mut output_roots = Vec::new();
    let mut other_roots = Vec::new();
    for root in roots {
        output_roots.push(root.0);
        if !placed_roots.contains(&root) {
            other_roots.push(root.0);
        }
    }
    references[0].extend(&other_roots);
    for i in children_first(&references)? {
        let mut extent = summaries[i].extent;
        let mut mask = Vec::new();
        for &layer in &own_layers[i] {
            if let Ok(index) = layers.binary_search(&layer) {
                let word = index / 64;
                if mask.len() <= word {
                    mask.resize(word + 1, 0);
                }
                mask[word] |= 1 << (index % 64);
            }
        }
        let mut flattened = nodes.counts[i][..5]
            .iter()
            .try_fold(0u64, |sum, &count| sum.checked_add(count).ok_or(RecordError::Limit))?;
        let mut assertions = nodes.semantics[i].own_assertions;
        for edge in &placements[i] {
            if matches!(edge.elements, PlacementElements::Reference { .. }) {
                let child = &summaries[node_index(edge.child)?];
                let count = edge.multiplicity();
                extent = extent.union(edge.extent);
                union_layers(&mut mask, &child.layers);
                flattened = add_product(flattened, count, child.flattened)?;
                if i != 0 {
                    assertions = add_product(assertions, count, child.assertions)?;
                }
            }
        }
        if i == 0 {
            for &root in &output_roots {
                assertions = add_product(assertions, 1, summaries[node_index(root)?].assertions)?;
            }
            for &root in &other_roots {
                let child = &summaries[node_index(root)?];
                extent = extent.union(child.extent);
                union_layers(&mut mask, &child.layers);
                flattened = add_product(flattened, 1, child.flattened)?;
            }
        }
        summaries[i].extent = extent;
        summaries[i].layers = mask;
        summaries[i].flattened = flattened;
        summaries[i].assertions = assertions;
    }
    Ok(summaries)
}

fn union_layers(mask: &mut Vec<u64>, child: &[u64]) {
    if mask.len() < child.len() {
        mask.resize(child.len(), 0);
    }
    for (word, &other) in mask.iter_mut().zip(child) {
        *word |= other;
    }
}

fn node_index(node: NodeId) -> Result<usize> {
    slot(node).ok_or(RecordError::Limit)
}

fn add_product(value: u64, count: u64, quantity: u64) -> Result<u64> {
    count.checked_mul(quantity).and_then(|total| value.checked_add(total)).ok_or(RecordError::Limit)
}

pub(super) fn reference_assertions(rows: &[Placement], summaries: &[Summary]) -> Result<u64> {
    let mut total = 0;
    for edge in rows {
        if matches!(edge.elements, PlacementElements::Reference { .. }) {
            let child = &summaries[node_index(edge.child)?];
            total = add_product(total, edge.multiplicity(), child.assertions)?;
        }
    }
    Ok(total)
}

pub(super) fn children_first(edges: &[Vec<NodeId>]) -> Result<Vec<usize>> {
    let mut pending = crate::wire::vector(edges.len())?;
    pending.extend(edges.iter().map(Vec::len));
    let mut parents = crate::wire::vector::<Vec<usize>>(edges.len())?;
    parents.resize_with(edges.len(), Vec::new);
    for (parent, children) in edges.iter().enumerate() {
        for &child in children {
            let list = &mut parents[node_index(child)?];
            list.try_reserve(1).map_err(|_| RecordError::Capacity)?;
            list.push(parent);
        }
    }
    let mut ready = VecDeque::new();
    ready.try_reserve_exact(edges.len()).map_err(|_| RecordError::Capacity)?;
    ready.extend(pending.iter().enumerate().filter_map(|(i, &n)| (n == 0).then_some(i)));
    let mut order = crate::wire::vector(edges.len())?;
    while let Some(child) = ready.pop_front() {
        order.push(child);
        for &parent in &parents[child] {
            pending[parent] -= 1;
            if pending[parent] == 0 {
                ready.push_back(parent);
            }
        }
    }
    if order.len() == edges.len() {
        Ok(order)
    } else {
        Err(RecordError::Format("cycle in generation calls or GDS references"))
    }
}
