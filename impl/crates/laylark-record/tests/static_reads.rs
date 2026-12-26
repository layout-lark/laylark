//! I-01 permits short reads. A chunk is usable only after its size and hash agree.
use laylark_host::{Blob, Entry, Host, HostError, MemHost, Root, RootKind, VPath};
use laylark_record::{
    Hash, RecordError, Result,
    blob::ReadAt,
    chunks::{ChunkManifest, ChunkedSource, RangeReader, chunk_name, write_chunks},
    sidecar::{self, Block, BlockKind, Header, Sidecar},
};
use std::sync::atomic::{AtomicUsize, Ordering};

struct PartialHost {
    files: MemHost,
    cap: u64,
    requests: AtomicUsize,
}

impl Host for PartialHost {
    fn roots(&self) -> &[Root] {
        self.files.roots()
    }
    fn stat(&self, path: &VPath) -> std::result::Result<Option<Entry>, HostError> {
        self.files.stat(path)
    }
    fn list(&self, path: &VPath) -> std::result::Result<Option<Vec<(String, Entry)>>, HostError> {
        self.files.list(path)
    }
    fn read(&self, path: &VPath) -> std::result::Result<Option<Blob>, HostError> {
        self.files.read(path)
    }
    fn canonical(&self, path: &VPath) -> std::result::Result<Option<VPath>, HostError> {
        self.files.canonical(path)
    }
    fn read_range(
        &self,
        path: &VPath,
        offset: u64,
        len: u64,
    ) -> std::result::Result<Option<Blob>, HostError> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        self.files.read_range(path, offset, len.min(self.cap))
    }
}

fn parts(cap: u64, data: &[&[u8]]) -> (PartialHost, VPath) {
    let mut files = MemHost::new();
    let root = files.add_root(RootKind::Workspace, "");
    let dir = VPath::new(root, "example.parts").unwrap();
    for (i, bytes) in data.iter().enumerate() {
        files.insert_file(&dir.join(&chunk_name(i as u64)).unwrap(), bytes).unwrap();
    }
    (PartialHost { files, cap, requests: AtomicUsize::new(0) }, dir)
}

#[test]
fn complete_chunks_can_arrive_in_parts() -> std::io::Result<()> {
    let data = b"abcdefg".as_slice();
    let manifest = write_chunks(&data, 5, |_, _| Ok(())).unwrap();
    let mut actual = [0; 7];
    for cap in [1, 2, 5, 9] {
        let (host, dir) = parts(cap, &[b"abcde", b"fg"]);
        let source = ChunkedSource::new(&host, dir, &manifest);
        let mut reader = RangeReader::new(&source, 0..source.length()).unwrap();
        std::io::Read::read_exact(&mut reader, &mut actual)?;
        assert_eq!(&actual, data);
        let calls = host.requests.load(Ordering::Relaxed);
        let mut last = [0];
        assert_eq!(source.read_at(6, &mut last).unwrap(), 1);
        assert_eq!(last[0], b'g');
        assert_eq!(host.requests.load(Ordering::Relaxed), calls);
    }
    laylark_testkit::record_equal!("chunks/partial-reads", &actual)
}

#[test]
fn invalid_chunks_never_reach_the_cache() {
    let manifest = ChunkManifest::new(4, 4, vec![Hash::of(b"abcd")]).unwrap();
    for cap in [1, 2, 4, 9] {
        for bytes in [b"".as_slice(), b"abc", b"abcde", b"abce"] {
            let (host, dir) = parts(cap, &[bytes]);
            let source = ChunkedSource::new(&host, dir, &manifest);
            let mut dst = [0; 4];
            for _ in 0..2 {
                let result = source.read_at(0, &mut dst);
                if bytes.len() == 4 {
                    assert!(matches!(result, Err(RecordError::HashMismatch { .. })));
                } else {
                    assert!(matches!(result, Err(RecordError::Format(_))));
                }
                assert_eq!(dst, [0; 4]);
            }
        }
    }
}

#[test]
fn block_budget_and_streamed_window_agree() -> Result<()> {
    let payload = b"abcdef".as_slice();
    let mut buf = Vec::new();
    sidecar::write(
        &Header::default(),
        &[Block::new(BlockKind::Skeleton, false, &payload)],
        &mut buf,
    )?;
    let bytes = buf.as_slice();
    let sidecar = Sidecar::open(&bytes, bytes.length())?;
    assert!(matches!(sidecar.block_bytes(0, 5), Err(RecordError::Limit)));
    let mut window = Vec::new();
    std::io::Read::read_to_end(&mut sidecar.block_reader(0)?, &mut window)?;
    assert_eq!(sidecar.block_bytes(0, 6)?, window);
    assert_eq!(window, payload);
    Ok(())
}
