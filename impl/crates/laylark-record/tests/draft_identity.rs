//! Recover evidence order from actual companion rows and sparse routes, with no donor segment.
use laylark_record::sidecar::{EventKey, EventRoute, RouteTable};
use std::collections::BTreeMap;

use laylark_record::{
    CompactElement, Hash, Result, SegmentBuilder, Transform,
    graph::{
        ENTRY, Extent, Graph, GraphBuilder, NodeDraft, NodeId, NodeSemantics, Placement,
        PlacementElements, PlacementOrigin, PlacementTransform,
    },
    sidecar::{
        self, Block, BlockKind, CompanionIndex, CompanionLocation, ExportId, Header, IdentityMap,
        LogicalValue, PackedBlob, Sidecar,
    },
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Occurrence(NodeId, u64);

fn call(graph: &Graph, parent: Occurrence, ordinal: u64) -> Occurrence {
    let (node, cold) = graph.child_generation(parent.0, parent.1, ordinal).unwrap();
    Occurrence(node, cold)
}

fn reference(child: NodeId, element: u64, origin: PlacementOrigin) -> Placement {
    Placement {
        child,
        elements: PlacementElements::Reference { element, page: 0 },
        transform: PlacementTransform::Gds {
            origin: [0, 0],
            transform: Transform::default(),
            array: None,
        },
        origin,
        position: None,
        place_seq: Some(element),
        extent: Extent::Empty,
    }
}

fn resolve(
    graph: &Graph,
    routes: &RouteTable,
    parent: Occurrence,
    row: &Placement,
) -> Option<Occurrence> {
    let mut key = EventKey { owner_cold: parent.1, place_seq: row.place_seq?, flatten_copy: None };
    let cold = match row.origin {
        PlacementOrigin::Call(_) => graph.placement_generation(parent.0, parent.1, row)?,
        PlacementOrigin::Argument => routes.argument(graph, (parent.0, parent.1), key, row)?.2?,
        PlacementOrigin::FlattenCopy(copy) => {
            key.flatten_copy = Some(copy);
            let route = routes.events.get(&key)?;
            let PlacementElements::Reference { element, .. } = row.elements else { return None };
            if !route.ranges.iter().any(|range| range.contains(&element)) {
                return None;
            }
            let (donor, cold) = route.producer?;
            let source = route.donor_element?;
            let original = graph.placements(donor)?.iter().find(|p|
                matches!(p.elements, PlacementElements::Reference { element, .. } if element == source)
            )?;
            if original.child != row.child {
                return None;
            }
            graph.placement_generation(donor, cold?, original)?
        }
        PlacementOrigin::External => return None,
    };
    Some(Occurrence(row.child, cold))
}

#[test]
fn exported_ids_follow_references_and_slots_even_after_spill() -> Result<()> {
    let mut segment = SegmentBuilder::new(|_, _| Ok(()));
    for name in [b"leaf".as_slice(), b"inner"] {
        segment.push_compact(CompactElement::SRef {
            name,
            origin: [0, 0],
            transform: Transform::default(),
        })?;
    }
    let segment = segment.finish()?;
    let mut builder = GraphBuilder::new(1);
    let leaf = builder
        .add_node(NodeDraft { cache_key: Some(Hash::of(b"leaf")), ..NodeDraft::default() })?;
    let wrapper = builder.add_node(NodeDraft {
        segment: Some(segment.hash()),
        counts: [0, 0, 0, 0, 0, 2, 0],
        ..NodeDraft::default()
    })?;
    let donor = builder.add_node(NodeDraft {
        semantics: NodeSemantics { own_assertions: 9, ..NodeSemantics::default() },
        counts: [0, 0, 0, 0, 0, 1, 0],
        ..NodeDraft::default()
    })?;
    let inner = builder.add_node(NodeDraft {
        semantics: NodeSemantics { own_assertions: 3, ..NodeSemantics::default() },
        ..NodeDraft::default()
    })?;
    builder.call(ENTRY, leaf, None, false, 2)?;
    builder.call(ENTRY, wrapper, None, false, 1)?;
    builder.call(wrapper, donor, None, false, 1)?;
    builder.call(donor, inner, None, false, 1)?;
    builder.place(donor, reference(inner, 0, PlacementOrigin::Call(0)))?;
    builder.place(wrapper, reference(leaf, 0, PlacementOrigin::Argument))?;
    builder.place(
        wrapper,
        Placement {
            elements: PlacementElements::Flatten { first: 1, count: 1 },
            transform: PlacementTransform::Exact(vec![]),
            ..reference(donor, 1, PlacementOrigin::Call(0))
        },
    )?;
    builder.place(wrapper, reference(inner, 1, PlacementOrigin::FlattenCopy(0)))?;
    builder.commit_root_call(2)?;
    builder.commit_root_call(1)?;
    let (graph, payloads) = builder.finish()?;
    let entry = Occurrence(ENTRY, 0);
    let first = call(&graph, entry, 0);
    let second = call(&graph, entry, 1);
    let top = call(&graph, entry, 2);
    let flat = call(&graph, top, 0);
    let copied = call(&graph, flat, 0);
    assert_eq!([first, second, top, flat, copied].map(|v| v.1), [1, 2, 3, 4, 5]);
    assert_eq!(graph.root_generation(0), Some(top.1));
    assert_eq!(graph.root_generation(1), Some(second.1));

    let exported = BTreeMap::from([(top, 0), (second, 1), (copied, 2)]);
    let seals = [first, second, copied, flat, top];
    let trials: Vec<_> = seals
        .iter()
        .enumerate()
        .filter(|(_, value)| !exported.contains_key(*value))
        .map(|(index, value)| (index + 1, *value))
        .collect();
    assert_eq!(trials, [(1, first), (4, flat)]);
    // Legacy viewer gen:5 is evidence gen:0, viewer gen:2 is evidence gen:1.
    assert_eq!([exported[&seals[4]], exported[&seals[1]]], [0, 1]);
    let skeleton = graph.encode_skeleton()?;
    let mut map = IdentityMap { skeleton: Hash::of(&skeleton), rows: BTreeMap::new() };
    for (i, value) in seals.into_iter().enumerate() {
        let serial = u64::try_from(i + 1).unwrap();
        let id = match exported.get(&value) {
            Some(n) => ExportId::Generation(u64::try_from(*n).unwrap()),
            None => ExportId::Trial(serial),
        };
        assert_eq!(graph.cold_owner(value.1), Some(value.0));
        map.rows.insert(
            id,
            LogicalValue { node: value.0, cold: Some(value.1), legacy_seal: Some(serial) },
        );
    }
    let mut bytes = Vec::new();
    let encoded = map.encode()?;
    let key = EventKey { owner_cold: top.1, place_seq: 0, flatten_copy: None };
    let copy = EventKey { place_seq: 1, flatten_copy: Some(0), ..key };
    let empty = EventKey { place_seq: 2, ..key };
    let mut routes = RouteTable {
        skeleton: map.skeleton,
        virtual_flattens: Vec::new(),
        events: BTreeMap::from([
            (
                key,
                EventRoute {
                    slot: Some(1),
                    producer: Some((leaf, Some(second.1))),
                    donor_element: None,
                    ranges: std::iter::once(0..1).collect(),
                },
            ),
            (
                copy,
                EventRoute {
                    slot: None,
                    producer: Some((donor, Some(flat.1))),
                    donor_element: Some(0),
                    ranges: std::iter::once(1..2).collect(),
                },
            ),
            (
                empty,
                EventRoute {
                    slot: None,
                    producer: None,
                    donor_element: None,
                    ranges: std::iter::once(2..2).collect(),
                },
            ),
        ]),
    };
    let rows = payloads.encode_placement_page(wrapper, 0)?.unwrap();
    let directory = CompanionIndex {
        skeleton: map.skeleton,
        pages: BTreeMap::from([(
            (wrapper, 0),
            CompanionLocation {
                segment: segment.hash(),
                digest: Hash::of(&rows),
                range: PackedBlob {
                    block: 4,
                    offset: 0,
                    length: u64::try_from(rows.len()).unwrap(),
                },
            },
        )]),
    }
    .encode()?;
    let route_bytes = routes.encode()?;
    sidecar::write(
        &Header::default(),
        &[
            Block::new(BlockKind::Skeleton, false, &skeleton.as_slice()),
            Block::new(BlockKind::IdentityMap, true, &encoded.as_slice()),
            Block::new(BlockKind::EventRoutes, true, &route_bytes.as_slice()),
            Block::new(BlockKind::CompanionIndex, true, &directory.as_slice()),
            Block::new(BlockKind::PlacementCompanion, true, &rows.as_slice()),
        ],
        &mut bytes,
    )?;
    let source = bytes.as_slice();
    let reader = Sidecar::open(&source, 4096)?;
    let stored = reader.load_graph(4096)?;
    assert_eq!(stored.identities(4096)?.unwrap(), map);
    let recovered = stored.event_routes(4096)?.unwrap();
    assert_eq!(recovered, routes);
    let graph = stored.graph();
    assert_eq!(graph.node(donor).unwrap().segment, None);
    assert_eq!(graph.node(wrapper).unwrap().subtree_assertions, Some(3));
    assert_eq!(graph.node(donor).unwrap().subtree_assertions, Some(12));
    assert_eq!(graph.node(ENTRY).unwrap().subtree_assertions, Some(3));
    let mut seen = BTreeMap::new();
    for (i, &node) in graph.roots().iter().enumerate() {
        let mut pending = vec![Occurrence(node, graph.root_generation(i).unwrap())];
        while let Some(parent) = pending.pop() {
            if seen.contains_key(&parent) {
                continue;
            }
            seen.insert(parent, seen.len());
            for page in graph.reference_pages(parent.0).unwrap().iter().rev() {
                let rows = stored.placements(parent.0, page.page, &segment, 4096)?.unwrap();
                for row in rows.iter().rev() {
                    let child = resolve(graph, &recovered, parent, row).unwrap();
                    pending.push(child);
                }
            }
        }
    }
    assert_eq!(seen, exported);

    let rows = stored.placements(wrapper, 0, &segment, 4096)?.unwrap();
    let edge = &rows[0];
    let owner = (wrapper, top.1);
    assert_eq!(recovered.argument(graph, owner, key, edge), Some((1, leaf, Some(second.1))));
    assert_eq!(recovered.argument(graph, (wrapper, flat.1), key, edge), None);
    assert_eq!(recovered.argument(graph, (donor, top.1), key, edge), None);
    assert_eq!(recovered.argument(graph, owner, copy, edge), None);
    let mut invalid = recovered;
    invalid.events.get_mut(&key).unwrap().ranges[0] = 2..2;
    assert!(invalid.argument(graph, owner, key, edge).is_none());
    invalid.events.insert(EventKey { owner_cold: 0, ..empty }, routes.events[&empty].clone());
    invalid.events.get_mut(&EventKey { owner_cold: 0, ..empty }).unwrap().ranges[0] = 0..0;
    assert!(invalid.validate(graph).is_err());
    routes.events.get_mut(&copy).unwrap().donor_element = Some(1);
    assert!(routes.validate(graph).is_err());
    laylark_testkit::record_equal!("graph/event-routes", &route_bytes)?;
    map.rows.get_mut(&ExportId::Trial(1)).unwrap().legacy_seal = None;
    map.validate(graph)?;
    map.rows.get_mut(&ExportId::Generation(1)).unwrap().legacy_seal = Some(1);
    assert!(map.validate(graph).is_err());
    map.rows.get_mut(&ExportId::Generation(1)).unwrap().legacy_seal = Some(2);
    map.rows.get_mut(&ExportId::Generation(0)).unwrap().cold = Some(first.1);
    assert!(map.validate(graph).is_err());
    laylark_testkit::record_equal!("graph/identity-map", &encoded)?;
    Ok(())
}
