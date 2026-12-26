//! Measure encoded record bytes from the prototype ER0 event stream.

use std::{collections::BTreeMap, fmt::Write as _};

use laylark_record::{
    Bounds, Hash, Segment, SegmentBuilder, Transform,
    graph::{
        ArrayReference, CellIdentity, Dependency, DependencyKind, ENTRY, Extent, GraphBuilder,
        NodeDraft, Placement, PlacementElements, PlacementOrigin, PlacementTransform,
    },
    prov::{
        DefaultBuilder, Origin, OriginKind, PlaceEvent, ResidentProvenance, SourcePosition,
        SourceTables,
    },
};
use laylark_testkit::{read_text, record_equal};

const DIR: &str = "impl/target/record/er0";

#[test]
#[ignore = "capture prototype events with tools/difftest/drivers/record/er0.py"]
fn er0_sizes() -> std::io::Result<()> {
    let manifest = read_text(&format!("{DIR}/manifest.txt"));
    assert!(!manifest.trim().is_empty());
    let mut out = String::from(
        "case\tsegment_er0\tsegment_rust\tskeleton_er0_scoped\tskeleton_rust\tdefault_er0\tdefault_rust\tresident_er0\tresident_rust\tskeleton_er0_original\tlogical_generations\n",
    );
    for case in manifest.lines() {
        assert!(case.bytes().all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b)));
        let stream = read_text(&format!("{DIR}/{case}.tsv"));
        let measured = measure(&stream);
        writeln!(out, "{case}\t{}", measured.join("\t")).unwrap();
    }
    record_equal!("er0/sizes.tsv", out.as_bytes())
}

fn measure(stream: &str) -> Vec<String> {
    let mut locations: Vec<SourcePosition> = Vec::new();
    let mut stacks = Vec::new();
    let mut dependencies = Vec::new();
    let mut statements = BTreeMap::<_, Vec<_>>::new();
    let mut element_records = BTreeMap::<_, Vec<_>>::new();
    let mut rows = Vec::new();
    let mut defaults = BTreeMap::<_, Vec<_>>::new();
    let mut baseline = Vec::new();
    for line in stream.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        match fields[0] {
            "B" => baseline.extend_from_slice(&fields[1..]),
            "L" => locations.push(SourcePosition {
                file: number(fields[1]),
                line: number(fields[2]),
                column: number(fields[3]),
                byte: None,
            }),
            "K" => stacks.push(
                numbers::<usize>(fields[1]).into_iter().map(|i| locations[i]).collect::<Vec<_>>(),
            ),
            "D" => dependencies.push(Dependency {
                logical_path: string(fields[1]),
                md5: hex(fields[2]).try_into().unwrap(),
                kind: DependencyKind::Source,
            }),
            "Q" => statements
                .entry(number::<u32>(fields[1]))
                .or_default()
                .push((number(fields[2]), number(fields[3]))),
            "G" => {
                element_records.entry(number::<u32>(fields[1])).or_default().push(hex(fields[2]))
            }
            "O" => defaults.entry(number::<u32>(fields[1])).or_default().push(fields),
            "N" | "C" | "R" | "T" => rows.push(fields),
            _ => panic!("unrecognized ER0 event"),
        }
    }
    assert_eq!(baseline.len(), 5);
    let sources = SourceTables::new(locations.iter().copied(), stacks.iter().cloned()).unwrap();
    let positions: Vec<_> =
        locations.into_iter().map(|loc| sources.position_id(loc).unwrap()).collect();
    let stack_ids: Vec<_> = stacks
        .into_iter()
        .map(|stack| {
            let ids: Vec<_> =
                stack.into_iter().map(|loc| sources.position_id(loc).unwrap()).collect();
            sources.stack_id(&ids).unwrap()
        })
        .collect();
    let mut resident = ResidentProvenance::default();
    let mut graph = GraphBuilder::default();
    let dependencies = graph.intern_dependencies(dependencies).unwrap();
    let mut blobs = BTreeMap::new();
    let mut headers = BTreeMap::new();
    let mut segments = BTreeMap::new();
    let mut default_bytes = 0;
    graph.set_entry_statements(
        resident.intern(statements.remove(&ENTRY).unwrap_or_default()).unwrap(),
    );
    for row in rows.iter().filter(|row| row[0] == "N") {
        let node: u32 = number(row[1]);
        let records = element_records.remove(&node).unwrap_or_default();
        let (segment, counts) = segment(&records, &mut blobs);
        headers.entry(segment.hash()).or_insert_with(|| segment.encode_header().unwrap().len());
        let mut local_extent = Extent::Empty;
        for page in segment.directory() {
            if page.uncullable {
                local_extent = Extent::Unknown;
                break;
            }
            for layer in &page.layer_bounds {
                local_extent = merge(local_extent, layer.bounds);
            }
        }
        let cell = graph
            .intern_cell(CellIdentity {
                scope: string(row[4]),
                module: string(row[5]),
                name: string(row[6]),
                definition: None,
                cell_lines: 0,
            })
            .unwrap();
        let stmt = resident.intern(statements.remove(&node).unwrap_or_default()).unwrap();
        let id = graph
            .add_node(NodeDraft {
                cache_key: Some(Hash::of(&hex(row[2]))),
                cell: Some(cell),
                name: hex(row[3]),
                arguments: hex(row[7]),
                segment: Some(segment.hash()),
                local_layers: segment.layers().to_vec(),
                local_extent,
                counts,
                statements: Some(stmt),
                ..NodeDraft::default()
            })
            .unwrap();
        assert_eq!(node, id);
        graph.set_dependencies(id, dependencies).unwrap();
        let mut default = DefaultBuilder::default();
        let mut supplied = 0;
        for fields in defaults.remove(&node).unwrap_or_default() {
            let origin = Origin {
                position: remap(fields[3], &positions),
                stack: remap(fields[4], &stack_ids).unwrap_or_default(),
                place_seq: fields[5].parse().ok(),
            };
            let kind = match fields[2] {
                "place" => OriginKind::Place,
                "pin" => OriginKind::RenderPin { placement: remap(fields[7], &positions) },
                "flatten" => fields[7].parse().ok().map_or(OriginKind::Unknown, |child| {
                    OriginKind::Flatten { child, first: number(fields[8]) }
                }),
                _ => OriginKind::Unknown,
            };
            let elements = number(fields[6]);
            supplied += elements;
            default.push(PlaceEvent { origin, kind, elements }).unwrap();
        }
        assert_eq!(
            supplied,
            segment.element_count(),
            "ER0 GDS elements without matching events for node {node}"
        );
        default_bytes += default.finish(Vec::new()).unwrap().encode().unwrap().len();
        segments.insert(node, segment);
    }
    for row in &rows {
        match row[0] {
            "C" => graph
                .call(number(row[1]), number(row[2]), remap(row[3], &positions), row[4] == "1", 1)
                .unwrap(),
            "R" => add_reference(&mut graph, row, &segments, &positions),
            "T" if row.len() == 3 => graph.commit_root_call(number(row[2])).unwrap(),
            "T" => graph.commit_root(number(row[1])).unwrap(),
            _ => {}
        }
    }
    let (graph, _) = graph.finish().unwrap();
    let roots: Vec<u32> =
        rows.iter().filter(|row| row[0] == "T").map(|row| number(row[1])).collect();
    assert_eq!(graph.roots(), roots, "root node and entry call must agree");
    let resident_bytes = resident.encode().unwrap().len();
    let skeleton_bytes =
        graph.encode_skeleton().unwrap().len() + sources.encode().unwrap().len() + resident_bytes;
    let segment_bytes = headers.values().sum::<usize>() + blobs.values().sum::<usize>();
    let logical = graph.node(ENTRY).unwrap().logical_generations - 1;
    [
        baseline[0].to_owned(),
        segment_bytes.to_string(),
        baseline[1].to_owned(),
        skeleton_bytes.to_string(),
        baseline[2].to_owned(),
        default_bytes.to_string(),
        baseline[3].to_owned(),
        resident_bytes.to_string(),
        baseline[4].to_owned(),
        logical.to_string(),
    ]
    .to_vec()
}

fn segment(records: &[Vec<u8>], blobs: &mut BTreeMap<Hash, usize>) -> (Segment, [u64; 7]) {
    let mut counts = [0; 7];
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        blobs.entry(hash).or_insert(bytes.len());
        Ok(())
    });
    for element in records {
        let kind = match element[2] {
            0x08 => 0,
            0x09 => 1,
            0x0c => 2,
            0x2d => 3,
            0x15 => 4,
            0x0a => 5,
            0x0b => 6,
            _ => panic!("unexpected GDS element in ER0 fixture"),
        };
        counts[kind] += 1;
        builder.push_gds_element(element).unwrap();
    }
    (builder.finish().unwrap(), counts)
}

fn add_reference(
    graph: &mut GraphBuilder,
    row: &[&str],
    segments: &BTreeMap<u32, Segment>,
    positions: &[u32],
) {
    let parent = number(row[1]);
    let element = number(row[3]);
    let page = u32::try_from(segments[&parent].page_for_element(element).unwrap()).unwrap();
    let points = numbers::<i32>(row[12]);
    let array = (row[10] != "0").then(|| ArrayReference {
        points: [[points[0], points[1]], [points[2], points[3]], [points[4], points[5]]],
        columns: number(row[10]),
        rows: number(row[11]),
    });
    let bounds = numbers::<i64>(row[13]);
    let extent = match bounds.as_slice() {
        &[x, y, u, v] => Extent::Known(Bounds { min: [x, y], max: [u, v] }),
        _ => Extent::Unknown,
    };
    graph
        .place(
            parent,
            Placement {
                child: number(row[2]),
                elements: PlacementElements::Reference { element, page },
                transform: PlacementTransform::Gds {
                    origin: [points[0], points[1]],
                    transform: Transform {
                        flags: number(row[7]),
                        mag: hex(row[8]).try_into().ok(),
                        angle: hex(row[9]).try_into().ok(),
                    },
                    array,
                },
                origin: row[4].parse().map_or(PlacementOrigin::Argument, PlacementOrigin::Call),
                position: remap(row[5], positions),
                place_seq: row[6].parse().ok(),
                extent,
            },
        )
        .unwrap();
}

fn merge(extent: Extent, b: Bounds) -> Extent {
    match extent {
        Extent::Unknown => Extent::Unknown,
        Extent::Empty => Extent::Known(b),
        Extent::Known(a) => Extent::Known(Bounds {
            min: [a.min[0].min(b.min[0]), a.min[1].min(b.min[1])],
            max: [a.max[0].max(b.max[0]), a.max[1].max(b.max[1])],
        }),
    }
}

fn remap(id: &str, map: &[u32]) -> Option<u32> {
    id.parse::<usize>().ok().map(|i| map[i])
}

fn number<T: std::str::FromStr>(value: &str) -> T {
    value.parse().unwrap_or_else(|_| panic!("invalid ER0 number {value:?}"))
}

fn numbers<T: std::str::FromStr>(list: &str) -> Vec<T> {
    if list.is_empty() { Vec::new() } else { list.split(',').map(number).collect() }
}

fn string(hex_string: &str) -> String {
    String::from_utf8(hex(hex_string)).unwrap()
}

fn hex(value: &str) -> Vec<u8> {
    let (pairs, tail) = value.as_bytes().as_chunks::<2>();
    assert!(tail.is_empty());
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
