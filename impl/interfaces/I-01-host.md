# I-01 Host interface

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W01, crate `laylark-host` (layer L1: depends on `laylark-diag` only) |
| Users | W13 (`laylark-host-fs`, command line), W15 (evaluation), W17 (`view`), W20 (desktop and browser), W24 (import) |
| Machine-readable part | `crates/laylark-host/src/lib.rs` (trait and types), `src/mem.rs` (`MemHost`), `src/overlay.rs` (`Overlay`) |
| Design sources | toolchain.md 2.3; spec 0.4.1 item 5, 3.6.1, 4.2.3, 4.3.2, 12.2.2 |
| Stub | none needed: the trait, `MemHost` and `Overlay` are implemented; `laylark-host-fs` is W13's |

## 1. Purpose

The core never opens a file. Every input of an evaluation reaches it through a `Host`. Inputs
are sources, the technology implementation, netlists and external GDS files. Each is
named by a logical path (`VPath`, I-00) inside one of the roots of the evaluation configuration:
the workspace root, mounted module trees, authorized netlist directories and the external GDS search directories (spec
0.4.1 item 5). The same core therefore runs in the command line, the language server and
WebAssembly. The prelude (`BaseTech`, appendix I) is compiled in and does not come through a
host.

## 2. The trait

```rust
pub type Blob = Arc<[u8]>;

pub trait Host: Send + Sync {
    fn roots(&self) -> &[Root];
    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError>;
    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError>;
    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError>;
    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError>;
    fn resolve_entry(&self, path: &VPath) -> Result<Option<(VPath, Entry)>, HostError>;
    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError>;
    fn read_range(&self, path: &VPath, offset: u64, len: u64)
        -> Result<Option<Blob>, HostError>;          // default: slices read()
    fn display(&self, path: &VPath) -> String;     // default: "<root name>/<rel>"
}
impl<H: Host + ?Sized> Host for Arc<H> { ... }
```

- `Root { id, kind, name }`. `kind` is one of `Workspace`, `Mounted`, `NetlistSearch`, `GdsSearch`,
  `Other` or the legacy 0.1 `PackageSearch`. `name` is how the root is shown, for example the directory as the user gave it.
  Root ids are numbered in the order of the evaluation configuration.
- `same_file` compares existing physical files after authorization. Its default
  compares present canonical VPaths. Hosts with overlapping mounts or hard links
  must override it using physical identity. Equal bytes alone prove nothing.
  `MemHost::insert_hard_link` shares file identity across roots. An overlay
  delegates within the selected layer and treats different layers as distinct.
  Netlist search uses this identity for deduplication and first-read snapshots.
  Module identity always retains the logical root, even for aliased mounts.
- `Entry` is one of:
  - `File { len }`;
  - `Dir`;
  - `Link`, a symbolic link, not followed.
- `HostError { kind, path, detail }`. `kind` is one of:
  - `NoSuchRoot`;
  - `Git`;
  - `Escapes`;
  - `LinkLoop`;
  - `NotAFile`;
  - `NotADirectory`;
  - `Io`, anything the platform reports: permissions, a name that is not UTF-8, a read error.

  `detail` names the link that led astray, for example `lib/up -> ../../x`.

| Method | Follows a link at `path` itself | Follows links on the way | `None` when |
| --- | --- | --- | --- |
| `stat` | no | yes | nothing is there |
| `read`, `read_range` | yes | yes | no such file (a dangling link included); a directory is `NotAFile` |
| `list` | yes | yes | no such directory; a file is `NotADirectory`; entries are not followed |
| `canonical` | yes | yes | something on the way is missing (a dangling link included) |

`read_range` returns `Ok(None)` for a missing file. For an existing file it returns
up to `len` bytes, including `Ok(Some(empty))` at or beyond EOF.

## 3. Rules every host keeps

1. **Missing is not an error.** `Ok(None)` means "not there". The core decides which language
   error that is (`E4-1`, `E4-10`, `E12-1`, `E14-1`). This is how the browser host collects the
   list of missing files after a first evaluation (viewer.md 4). A `HostError` means the host
   could not answer.
2. **Two lines of defence.**
   - The core refuses `..` above the root, absolute paths, drive prefixes and `.git`, with its
     own error codes (spec 4.3.2, 12.2.2), and judges links by the spec (4.2.3).
     The loader checks each segment of the written path for `.git` before calling
     `VPath::resolve`. Lexical normalization can remove the segment, as in `.git/../x.lyk`.
   - The host refuses on its own, whatever the core asks: any path with a `.git` segment, any
     link that leads into `.git` (`Git`), any link that leads out of the root (`Escapes`), and
     more than 40 links in one resolution (`LinkLoop`).
   - A `VPath` cannot hold `..`, so the core cannot even name a place outside a root.
3. **Links: shown, then followed, inside the root.**
   - `stat` and `list` report a link as `Entry::Link`.
   - `canonical` gives the real path it leads to. With it the core checks the spec rules,
     which are narrower than the host's: a target strictly inside the mounted root
     (4.2.3, 4.3.2), not in `.git`, no directory cycle. A cycle is a link whose real target
     contains the link's own real location.
   - Links are followed the physical way: `..` in a link's text goes up from where the link
     really is, not from the path it was reached by (`tests/capability.rs`,
     `dot_dot_in_a_link_goes_up_from_the_real_place`).
4. **Deterministic.**
   - Listings are sorted by the UTF-8 bytes of the names (spec 4.2.3).
   - Module resolution rejects every entry named `.git` before inspecting its type or following
     a link. `Host::list` exposes directory entries for the caller to filter.
   - The same tree gives the same answers on every platform. The tests record a walk and
     compare native with wasm32.
5. **Names are UTF-8.** A name that is not UTF-8 is an `Io` error at the host. It never
   reaches the core as a lossy string.
6. **Read-only.** I-06 defines `BlobStore` separately for writing evaluation record blobs.
7. **No change notifications.** Watching files is the application's business (toolchain.md
   2.3). Caches judge by content digest.

## 4. Implementations

- **`MemHost`** (here) serves the browser, tests and embedding.
  - It keeps one tree per root.
  - It is built with `add_root`, `insert_file`, `insert_blob`, `insert_dir`, `insert_link`, `insert_hard_link` and
    `remove`, then shared as `Arc<MemHost>`.
  - Inserting adds missing parent directories and never goes through a link.
  - It passes the capability closure tests of `tests/capability.rs` (spec 3.6.1; W01
    acceptance).
- **`Overlay::new(upper, lower)`** (here) puts unsaved editor buffers over the disk (W19), and
  the files the user dropped in over the browser's fetched files (W20).
  - Each lookup goes to `upper` first, whole, then to `lower`.
  - A root that `upper` does not have counts as nothing there.
  - `list` merges both layers by name, and `upper` wins.
  - Roots and `display` are `lower`'s.
  - Links are followed within one layer. A dangling upper link falls through to
    the lower layer for reads, canonical paths, target metadata and physical
    identity. A forbidden link or other resolution failure propagates even if
    the two operands of `same_file` are in different layers.
  - `stat` still describes the unfollowed directory entry. Use `resolve_entry`
    for the canonical path and metadata of its target in the selected layer.
    Use that canonical path for containment and provenance. Use the original
    lookup path for `read`, `read_range` and `same_file` throughout the operation.
    An independent lookup of the canonical path may select a different layer.
  - There are no whiteouts: `upper` cannot hide a file of `lower`.
- **`laylark-host-fs`** (W13) is the native file system, for the applications only.
  - It must keep rules 1–5. Above all it follows links physically, like `MemHost`, and refuses
    links out of the root, also when the operating system would follow them.
  - `read_range` reads only the part asked for.
  - `same_file` walks both paths under their grants, then compares regular files.
    Unix compares the device and inode. Windows keeps both files open and
    compares each volume serial and 128-bit file ID from `FileIdInfo`. Only
    unsupported queries (Win32 errors 1, 50 or 87) fall back to the volume
    serial and 64-bit file index from `GetFileInformationByHandle`. Different
    ID formats compare unequal. Other query failures propagate as `Io`.
    Other targets can recognize canonical aliases only.
  - It should run the scenarios of `tests/capability.rs` against a temporary directory. A
    shared, host-generic form of those tests can move to `laylark-testkit` when W13 starts.

## 5. Memory and parallelism

- A host is `Send + Sync`, and every method takes `&self`, so parallel generations share one
  host without locks in the interface.
- File contents are `Blob`s (`Arc<[u8]>`). They are shared and never copied: `MemHost::read`
  hands out the stored `Arc`. `insert_blob` shares the caller's buffer.
- The default `read_range` calls `read` on the whole file and copies out the slice.
  A small requested `len` places no memory bound on that default. `MemHost` can
  reuse its resident blob for the whole-file read. Hosts used for bounded-memory GDS
  input override the default with a true range read.
- `MemHost` costs one tree node per entry. A lookup costs one map search per segment. Listing
  a directory costs its entries.

## 6. Changes from the sketch in toolchain.md 2.3

- `read` returns `Option` (rule 1) instead of an error for a missing file.
- `Entry::Link` carries no target. `canonical` was added, because the spec rules need the real
  target after every hop, not one hop's text.
- `read_range` was added, and bytes are `Arc<[u8]>`. `VPath` keeps its text private, so it can
  only be built valid.

## 7. Open before freezing

1. Comments from W13 (does `laylark-host-fs` fit; Windows links and junctions), W15 (is
   `canonical` enough for 4.2.3 enumeration and 4.3.2 `load`) and W20 (the browser host).
2. `crates/laylark-host/ISSUES.md` tracks the spec wording about `.git` files in worktrees and
   submodules. The loader applies rule 4 to all directory entry types.
