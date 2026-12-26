use laylark_gds::{ByteRange, record::RecordKind as Kind};

#[derive(Clone)]
pub(super) struct Wire(pub Kind, pub Vec<u8>);

pub(super) fn bytes(kind: Kind, value: &[u8]) -> Wire {
    Wire(kind, value.to_vec())
}

pub(super) fn short(kind: Kind, value: u16) -> Wire {
    bytes(kind, &value.to_be_bytes())
}

pub(super) fn long(kind: Kind, value: i32) -> Wire {
    bytes(kind, &value.to_be_bytes())
}

pub(super) fn ascii(kind: Kind, value: &[u8]) -> Wire {
    let mut value = value.to_vec();
    if !value.len().is_multiple_of(2) {
        value.push(0);
    }
    Wire(kind, value)
}

pub(super) fn bare(kind: Kind) -> Wire {
    Wire(kind, Vec::new())
}

pub(super) fn xy(points: &[[i32; 2]]) -> Wire {
    Wire(Kind::Xy, points.iter().flatten().flat_map(|n| n.to_be_bytes()).collect())
}

pub(super) fn small_real(kind: Kind, n: u8) -> Wire {
    let mut data = [0; 8];
    if n != 0 {
        data[0] = 0x41;
        data[1] = n << 4;
    }
    bytes(kind, &data)
}

pub(super) const UNITS: [u8; 16] = [
    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x53,
];

pub(super) const RECT: &[[i32; 2]] = &[[0, 0], [5, 0], [5, 7], [0, 7], [0, 0]];

pub(super) fn timestamp(kind: Kind, year: u16) -> Wire {
    Wire(kind, [year, 1, 2, 3, 4, 5].repeat(2).into_iter().flat_map(u16::to_be_bytes).collect())
}

pub(super) fn header() -> Vec<Wire> {
    vec![
        short(Kind::Header, 600),
        timestamp(Kind::BeginLibrary, 2026),
        ascii(Kind::LibraryName, b"TEST"),
        bytes(Kind::Units, &UNITS),
    ]
}

pub(super) fn cell(name: &[u8], class: Option<u16>, elements: &[Vec<Wire>]) -> Vec<Wire> {
    let mut records = vec![timestamp(Kind::BeginStructure, 2026), ascii(Kind::StructureName, name)];
    if let Some(class) = class {
        records.push(short(Kind::StructureClass, class));
    }
    records.extend(elements.iter().flatten().cloned());
    records.push(bare(Kind::EndStructure));
    records
}

pub(super) fn library(header: &[Wire], structures: &[Vec<Wire>]) -> (Vec<u8>, Vec<ByteRange>) {
    let mut wire = encode(header);
    let mut ranges = Vec::new();
    for structure in structures {
        let start = wire.len() as u64;
        wire.extend(encode(structure));
        ranges.push(ByteRange { start, end: wire.len() as u64 });
    }
    wire.extend(encode(&[bare(Kind::EndLibrary)]));
    (wire, ranges)
}

pub(super) fn encode(records: &[Wire]) -> Vec<u8> {
    let mut output = Vec::new();
    for Wire(kind, payload) in records {
        output.extend(u16::try_from(4 + payload.len()).unwrap().to_be_bytes());
        output.extend([*kind as u8, kind.data_type() as u8]);
        output.extend(payload);
    }
    output
}

pub(super) fn changed(records: &[Wire], replacement: Wire) -> Vec<Wire> {
    let mut out = records.to_vec();
    let kind = replacement.0;
    *out.iter_mut().find(|record| record.0 == kind).expect("field exists") = replacement;
    out
}

pub(super) fn without(records: &[Wire], kind: Kind) -> Vec<Wire> {
    records.iter().filter(|record| record.0 != kind).cloned().collect()
}

pub(super) fn element(kind: Kind, fields: &[Wire]) -> Vec<Wire> {
    std::iter::once(bare(kind))
        .chain(fields.iter().cloned())
        .chain([bare(Kind::EndElement)])
        .collect()
}

pub(super) fn single(records: &[Wire]) -> Vec<u8> {
    let mut structures = vec![cell(b"TOP", None, &[records.to_vec()])];
    if matches!(records.first().map(|record| record.0), Some(Kind::SRef | Kind::ARef)) {
        structures.extend([cell(b"LEAF", None, &[]), cell(b"OTHER", None, &[])]);
    }
    library(&header(), &structures).0
}
