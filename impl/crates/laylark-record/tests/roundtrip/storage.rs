use std::{
    cell::Cell,
    collections::BTreeMap,
    io::{self, Read, Write},
};

use laylark_evidence::ExactLimits;
use laylark_host::{MemHost, RootKind, VPath};
use laylark_num::Num;
use laylark_record::{
    ElementData, Hash, Layer, PAGE_SIZE, RecordError, Result, SegmentBuilder,
    blob::{BlobInfo, BlobStage, BlobStore, MemoryBlobStore, ReadAt},
    chunks::{ChunkedSource, DEFAULT_CHUNK_SIZE, chunk_name, write_chunks, write_static_chunks},
    graph::{GraphBuilder, NodeDraft},
    prov::DefaultBuilder,
    sidecar::{self, Block, BlockKind, ContentIndex, GdsStructure, Header, PackedBlob, Sidecar},
};
use laylark_testkit::record_equal;

use super::{fixture, import};

fn property_element(layer: Layer, properties: usize) -> Vec<u8> {
    let mut element = fixture::shape(0x08, layer, 0x0e, &[[0, 0], [3, 0], [3, 7], [0, 7], [0, 0]]);
    element.truncate(element.len() - 4);
    let value = vec![b'v'; 60_000];
    for _ in 0..properties {
        fixture::record(&mut element, 0x2b, 2, &[0, 1]);
        fixture::record(&mut element, 0x2c, 6, &value);
    }
    fixture::record(&mut element, 0x11, 0, &[]);
    element
}

#[test]
fn streamed_oversize_element_is_atomic_and_bounded() -> std::io::Result<()> {
    let raw = property_element(Layer(5, 1), 5);
    assert!(raw.len() > PAGE_SIZE);
    let hash = Hash::of(&raw);
    let store = MemoryBlobStore::default();
    let mut pages = BTreeMap::new();
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        pages.insert(hash, bytes.to_vec());
        Ok(())
    });
    let mut incomplete = builder.begin_gds_element(&store).unwrap();
    incomplete.push_chunk(&raw[..raw.len() - 1]).unwrap();
    assert!(incomplete.finish().is_err());
    assert!(store.list().unwrap().is_empty());
    let mut extra = builder.begin_gds_element(&store).unwrap();
    extra.push_chunk(&raw[..raw.len() - 4]).unwrap();
    assert!(extra.push_chunk(&[0, 4, 0x11, 0, 0]).is_err());
    assert!(extra.finish().is_err());
    let rejected = TestStore { bytes: &raw, length: 0, max: Cell::new(0) };
    let mut failed_commit = builder.begin_gds_element(&rejected).unwrap();
    failed_commit.push_chunk(&raw).unwrap();
    assert!(failed_commit.finish().is_err());
    let mut appender = builder.begin_gds_element(&store).unwrap();
    for chunk in raw.chunks(251) {
        appender.push_chunk(chunk).unwrap();
    }
    assert!(store.get(hash).unwrap().is_none());
    appender.finish().unwrap();
    let segment = builder.finish().unwrap();
    let (sliced, _) = import([raw.as_slice()]);
    assert_eq!(sliced.hash(), segment.hash());
    let length = u64::try_from(raw.len()).unwrap();
    assert_eq!(store.list().unwrap(), [BlobInfo { hash, length }]);
    let page = segment.open_page(0, &pages[&segment.directory()[0].hash]).unwrap();
    let element = page.elements().next().unwrap().unwrap();
    assert!(
        matches!(element.data, ElementData::External { hash: h, length: n } if h == hash && n == length)
    );
    let mut out = Vec::new();
    let reader = TestStore { bytes: &raw, length, max: Cell::new(0) };
    element.write_gds_stream(&mut out, &reader).unwrap();
    assert_eq!(out, raw);
    assert!(reader.max.get() <= 64 * 1024);
    out.clear();
    let mut corrupted = raw.clone();
    corrupted[100] ^= 1;
    let mut longer = raw.clone();
    longer.push(5);
    for (bytes, reported) in [
        (corrupted.as_slice(), length),
        (&raw[..raw.len() - 1], length),
        (longer.as_slice(), length),
        (raw.as_slice(), length + 1),
    ] {
        let store = TestStore { bytes, length: reported, max: Cell::new(0) };
        assert!(element.write_gds_stream(&mut out, &store).is_err());
        assert!(out.is_empty());
    }
    let snapshot = store.get(hash).unwrap().unwrap();
    store.delete(hash).unwrap();
    assert!(store.get(hash).unwrap().is_none());
    assert_eq!(snapshot.length(), length);
    assert_eq!(snapshot.read_at(length - 4, &mut [0; 4]).unwrap(), 4);
    let mut encoded = segment.encode_header().unwrap();
    encoded.extend(&pages[&segment.directory()[0].hash]);
    record_equal!("sidecar/streamed-element.bin", &encoded)
}

struct TestStore<'a> {
    bytes: &'a [u8],
    length: u64,
    max: Cell<usize>,
}

impl ReadAt for &TestStore<'_> {
    fn length(&self) -> u64 {
        self.length
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        self.max.set(self.max.get().max(buffer.len()));
        let limit = buffer.len().min(777);
        self.bytes.read_at(offset, &mut buffer[..limit])
    }
}

impl BlobStore for TestStore<'_> {
    fn get(&self, _: Hash) -> Result<Option<Box<dyn ReadAt + '_>>> {
        Ok(Some(Box::new(self)))
    }
    fn stage(&self) -> Result<Box<dyn BlobStage + '_>> {
        Ok(Box::new(RejectCommit))
    }
    fn delete(&self, _: Hash) -> Result<()> {
        Err(RecordError::Format("test store is read-only"))
    }
    fn list(&self) -> Result<Vec<BlobInfo>> {
        Ok(Vec::new())
    }
}

struct RejectCommit;

impl Write for RejectCommit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl BlobStage for RejectCommit {
    fn commit(self: Box<Self>, _: BlobInfo) -> Result<()> {
        Err(io::Error::other("test blob commit failed").into())
    }
}

#[test]
fn chunked_sidecar_rebuilds_pages_using_original_dictionaries() -> std::io::Result<()> {
    let mut elements = vec![fixture::text(Layer(1, 10), b"first table string")];
    for layer in 20..29 {
        elements.push(property_element(Layer(layer, 11), 2));
        elements.push(fixture::text(Layer(layer, 12), b"later table string"));
    }
    let external = property_element(Layer(29, 2), 5);
    let external_hash = Hash::of(&external);
    elements.push(external.clone());
    let (segment, pages) = import(elements.iter().map(Vec::as_slice));
    assert!(segment.directory().len() > 1);
    let mut gds = vec![0, 4, 0x05, 0, 0, 6, 0x06, 6, b'A', 0];
    let mut offsets = Vec::new();
    for element in elements {
        offsets.push(u64::try_from(gds.len()).unwrap());
        gds.extend(element);
    }
    offsets.push(u64::try_from(gds.len()).unwrap());
    gds.extend([0, 4, 0x07, 0]);
    let ranges = segment
        .directory()
        .iter()
        .map(|entry| {
            let start = usize::try_from(entry.first_element).unwrap();
            offsets[start]..offsets[start + usize::try_from(entry.element_count).unwrap()]
        })
        .collect::<Vec<_>>();
    let width = u64::from(DEFAULT_CHUNK_SIZE);
    assert!(ranges.iter().any(|range| range.start / width < (range.end - 1) / width));

    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let parts = VPath::new(root, "top.gds.parts").unwrap();
    let gds_manifest = write_static_chunks(&gds.as_slice(), |i, bytes| {
        host.insert_file(&parts.join(&chunk_name(i)).unwrap(), bytes).unwrap();
        Ok(())
    })
    .unwrap();
    let header = Header {
        gds_length: gds_manifest.length(),
        gds_md5: [0xab; 16],
        entry: Some("case\n鳳".into()),
        libname: Some(vec![b'A', 0, 0xff]),
        dbu: Some(Num::ratio(1, 3).unwrap()),
        gds_parts: Some(gds_manifest),
        ..Header::default()
    };
    let mut packed = segment.encode_header().unwrap();
    let segment_length = u64::try_from(packed.len()).unwrap();
    packed.extend(&external);
    let mut graph_builder = GraphBuilder::new(100);
    let node = graph_builder
        .add_node(NodeDraft { segment: Some(segment.hash()), ..NodeDraft::default() })
        .unwrap();
    graph_builder.commit_root(node).unwrap();
    let (graph, _) = graph_builder.finish().unwrap();
    let skeleton_bytes = graph.encode_skeleton().unwrap();
    let skeleton = skeleton_bytes.as_slice();
    let provenance_bytes = DefaultBuilder::default().finish(Vec::new()).unwrap().encode().unwrap();
    let provenance = provenance_bytes.as_slice();
    let source = b"// local source\n".as_slice();
    let index = ContentIndex {
        structures: BTreeMap::from([(
            node,
            GdsStructure { segment: segment.hash(), bgnstr: 0, pages: ranges },
        )]),
        provenance: BTreeMap::from([(node, 3)]),
        sources: BTreeMap::from([(0, 4)]),
        packed: BTreeMap::from([
            (segment.hash(), PackedBlob { block: 2, offset: 0, length: segment_length }),
            (
                external_hash,
                PackedBlob {
                    block: 2,
                    offset: segment_length,
                    length: u64::try_from(external.len()).unwrap(),
                },
            ),
        ]),
    };
    let idx = index.encode().unwrap();
    let index_slice = idx.as_slice();
    let pack_slice = packed.as_slice();
    let blocks = [
        Block::new(BlockKind::Skeleton, false, &skeleton),
        Block::new(BlockKind::ContentIndex, false, &index_slice),
        Block::new(BlockKind::SegmentPack, true, &pack_slice),
        Block::new(BlockKind::DefaultProvenance, true, &provenance),
        Block::new(BlockKind::SourceText, true, &source),
        Block { kind: 222, optional: true, bytes: &skeleton },
    ];
    let mut bytes = Vec::new();
    sidecar::write(&header, &blocks, &mut bytes).unwrap();
    let sidecar_parts = VPath::new(root, "top.record.parts").unwrap();
    let header_manifest = write_chunks(&bytes.as_slice(), 113, |i, bytes| {
        host.insert_file(&sidecar_parts.join(&chunk_name(i)).unwrap(), bytes).unwrap();
        Ok(())
    })
    .unwrap();
    let sidecar_source = ChunkedSource::new(&host, sidecar_parts, &header_manifest);
    let container = Sidecar::open(&sidecar_source, 2000).unwrap();
    assert!(Sidecar::open(&sidecar_source, 14).is_err());
    let mut skeleton_out = Vec::new();
    container.block_reader(0).unwrap().read_to_end(&mut skeleton_out).unwrap();
    assert_eq!(skeleton_out, skeleton);
    assert_eq!(container.header, header);
    container.header.check_gds(header.gds_length, [0xab; 16]).unwrap();
    assert!(container.header.check_gds(header.gds_length, [0xbb; 16]).is_err());
    let restored = container.content_index(2000).unwrap().unwrap();
    assert_eq!(index, restored);
    let mut read = Vec::new();
    restored.provenance_reader(&container, node).unwrap().unwrap().read_to_end(&mut read).unwrap();
    assert_eq!(read, provenance);
    read.clear();
    restored.source_reader(&container, 0).unwrap().unwrap().read_to_end(&mut read).unwrap();
    assert_eq!(read, source);
    let tables = restored.load_segment(&container, segment.hash(), 100_000).unwrap();
    let gds_source = ChunkedSource::new(&host, parts.clone(), header.gds_parts.as_ref().unwrap());
    let store = MemoryBlobStore::default();
    let mut equality = Vec::new();
    for (i, entry) in tables.directory().iter().enumerate() {
        let rebuilt = restored.rebuild_gds_page(node, i, &tables, &gds_source, &store).unwrap();
        assert_eq!(rebuilt, pages[&entry.hash].as_ref());
        equality.extend(entry.hash.0);
    }
    assert!(store.get(external_hash).unwrap().is_some());
    let mut copied = Vec::new();
    restored.copy_packed(&container, external_hash, &mut copied).unwrap();
    assert_eq!(copied, external);
    let mut mutated = gds.clone();
    let start = usize::try_from(index.structures[&node].pages[0].start).unwrap();
    mutated[start + 10] ^= 1;
    assert!(restored.rebuild_gds_page(node, 0, &tables, &mutated.as_slice(), &store).is_err());
    let mut broken = host.clone();
    broken.insert_file(&parts.join(&chunk_name(0)).unwrap(), b"short").unwrap();
    let wrong_chunk = ChunkedSource::new(&broken, parts, header.gds_parts.as_ref().unwrap());
    assert!(wrong_chunk.read_at(0, &mut [0]).is_err());

    let tail = u64::try_from(bytes.len()).unwrap();
    let unknown = container.blocks().last().unwrap();
    let flag = usize::try_from(container.blocks()[0].offset - 24 + 4).unwrap();
    assert_eq!(unknown.kind, 222);
    assert_eq!(unknown.offset + unknown.length, tail);
    let sidecar_hash = Hash::of(&bytes);
    equality.extend(sidecar_hash.0);
    equality.extend(header.gds_parts.unwrap().hashes().iter().flat_map(|hash| hash.0));
    bytes[flag] = 0;
    assert!(Sidecar::open(&bytes.as_slice(), 2000).is_err());
    record_equal!("sidecar/chunked.bin", &equality)
}

#[test]
fn e1_header_preserves_u64_and_exact_values() -> std::io::Result<()> {
    let header = Header {
        gds_length: u64::MAX,
        grid: Some(Num::ratio(-5, 8).unwrap()),
        ..Header::default()
    };
    let json = header.encode().unwrap();
    let exact = r#"{"num":"-5","den":"8","text":"-0.625"}"#;
    assert!(json.contains(&format!(r#""grid":{exact}"#)));
    assert_eq!(Header::decode(&json).unwrap(), header);
    let old = json.replace(exact, r#"{"den":"8","num":"-5","text":"-0.625"}"#);
    assert_eq!(Header::decode(&old).unwrap(), header);
    assert_eq!(Header::decode(&old).unwrap().encode().unwrap(), json);
    for broken in [
        json.replace("18446744073709551615", "18446744073709551616"),
        json.replace("-0.625", "-5/8"),
        json.replace("\"den\":\"8\"", "\"den\":\"16\",\"den\":\"8\""),
        json.replace(exact, r#"{"num":"-5","den":"8","text":"-0.625","extra":null}"#),
        json.replace(exact, r#"{"num":"-5","den":"8","extra":"-0.625"}"#),
        json.replace(exact, r#"{"num":-5,"den":"8","text":"-0.625"}"#),
    ] {
        assert!(Header::decode(&broken).is_err());
    }
    let limits = ExactLimits { max_field_bytes: 6, max_bits: 4 };
    assert_eq!(Header::decode_with_limits(&json, limits).unwrap(), header);
    for tight in
        [ExactLimits { max_field_bytes: 5, ..limits }, ExactLimits { max_bits: 3, ..limits }]
    {
        assert!(matches!(Header::decode_with_limits(&json, tight), Err(RecordError::Limit)));
    }
    record_equal!("sidecar/e1.json", json.as_bytes())
}

#[test]
fn e1_header_round_trips_logical_libnames() -> std::io::Result<()> {
    let cases = [
        (b"A\0\0".as_slice(), r#"{"bytes_hex":"410000"}"#),
        (b"\xff\x80".as_slice(), r#"{"bytes_hex":"ff80"}"#),
        (b"A".as_slice(), r#"{"utf8":"A"}"#),
        (b"".as_slice(), r#"{"utf8":""}"#),
    ];
    let mut golden = String::new();
    for (bytes, encoding) in cases {
        let header = Header { libname: Some(bytes.to_vec()), ..Header::default() };
        let json = header.encode().unwrap();
        assert!(json.contains(&format!(r#""libname":{encoding}"#)));
        let limits =
            ExactLimits { max_field_bytes: u64::try_from(bytes.len()).unwrap(), max_bits: 0 };
        assert_eq!(Header::decode_with_limits(&json, limits).unwrap(), header);
        if !bytes.is_empty() {
            let tight = ExactLimits { max_field_bytes: limits.max_field_bytes - 1, ..limits };
            assert!(matches!(Header::decode_with_limits(&json, tight), Err(RecordError::Limit)));
        }
        golden.push_str(&json);
        golden.push('\n');
    }
    let header = Header { libname: Some(b"A".to_vec()), ..Header::default() };
    let json = header.encode().unwrap();
    let old = json.replace(r#"{"utf8":"A"}"#, r#"{"bytes_hex":"41"}"#);
    assert_eq!(Header::decode(&old).unwrap(), header);
    for invalid in
        [r#"{"utf8":"A\u0000"}"#, r#"{"bytes_hex":"aB"}"#, r#"{"utf8":"A","bytes_hex":"41"}"#]
    {
        assert!(Header::decode(&json.replace(r#"{"utf8":"A"}"#, invalid)).is_err());
    }
    record_equal!("sidecar/e1-libnames.jsonl", golden.as_bytes())
}
