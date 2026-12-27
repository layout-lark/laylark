# laylark-wasm · ABI 1

Build from `impl/` with `cargo build --locked --profile wasm --target wasm32-unknown-unknown -p laylark-wasm`.
Instantiate `laylark_wasm.wasm` with no imports. Use one single-threaded
instance per session. A generation token prevents an old session from driving
its successor. Replace the instance after a trap. Web and embedded sessions
never connect to a local service.

The binding drives the same W15 evaluator, W21 checker and W16/W26 display
engine as a native host. The display adapter consumes sealed W25 page
addresses and trusted, already filtered occurrences. External GDS blobs,
arbitrary placement transforms and persistent storage remain host concerns.
The ESM and Worker wrappers live outside the Rust workspace.

## Exports

All arguments and results are unsigned 32-bit words on wasm32. Interpret
pointers as byte offsets into exported `memory`. Counts are bytes. Only
the two allocating functions return a value in place of a status.

| Function | Result or effect |
| --- | --- |
| `ll_abi_version()` | 1 |
| `ll_session_new(limit)` | Positive session ID, zero on failure. Zero limit selects 256 MiB. Maximum 512 MiB. |
| `ll_session_drop(id)` | Drop pending work, leases and all remaining input slots. |
| `ll_alloc(len)` | Zero-initialized, 8-byte aligned input slot, zero on failure or for zero length. |
| `ll_dealloc(ptr,len)` | Release the exact live input slot. |
| `ll_request(id,ptr,len,bin_ptr,bin_len)` | Submit UTF-8 JSON, optionally with a separate binary LLDB frame. |
| `ll_poll(id)` | Advance one cooperative step or drain one output message. |
| `ll_feed(id,ticket,ptr,len)` | Supply the bytes requested by the current pull. |
| `ll_result_ptr()`, `ll_result_len()` | Borrow the UTF-8 JSON reply. |
| `ll_binary_ptr()`, `ll_binary_len()` | Borrow one aligned LLDB frame or (0,0). |
| `ll_error_code()`, `ll_error_ptr()`, `ll_error_len()` | Last status and borrowed UTF-8 error text. |

Use only live allocations returned by this instance. Pass exactly (0,0)
for absent data. Interior addresses, mismatched lengths and overlapping
control and binary slots are invalid. Write only to the allocated input
range, never while Rust is running. Free each input after its call, even on
error. Read the status before freeing since allocation and release also set
status. Reacquire the memory view after calls that can grow memory. Copy
borrowed outputs before the next request, poll, feed or session change.
Do not free output pointers or use released addresses, which can be reused.

| Status | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Unknown or expired session |
| 2 | Invalid address, length or allocation |
| 3 | Invalid control, UTF-8 or protocol field |
| 4 | Wrong phase, second live session or no free input slot |
| 5 | Stale stamp, ID or ticket |
| 6 | Reduce work or working set |
| 7 | Serial minimum exceeds budget (`resource_abort`) |
| 8 | Transfer credit exhausted |
| 9 | Unsupported operation or source |
| 10 | Invalid record or content hash |

## Evaluation and verification

After opening a session, supply the current decimal `revision` on each of
these requests. The response is a sequence of `product` envelopes with
`kind`, decimal `revision`, `offset` and `total`, and boolean `last`.
Copy each binary chunk before polling for the next. Concatenate without
padding and publish only at `last`. A `diagnostic` product contains a complete
I-00 JSON diagnostic. An unsuccessful evaluation leaves the last verified
snapshot and revision unchanged.

* `load` and `record` require ordered `files` rows with workspace-relative
  `path` and integer `length`. Concatenate their bytes into the second slot.
  A submission fits 512 files and 8 MiB. Use `laylark_0_2` in all source
  modules. The previous marker yields `E1-1`. The optional `cache` flag and
  decimal `steps` ceiling apply to either configuration form below.
* Direct requests accept `entry_file`, optional `entry_root` (default
  `workspace`) and optional `entry_name`. Without a root table the whole
  virtual workspace mounts as `workspace`. Alternatively supply `single_cell`
  with a target, technology, exact `dbu` and `grid`, and optional typed
  `pos_args`, `args`, declarations and `netlist_binding`. Each `roots` value
  has `path`, optional `label`, `mounts` and ordered `gds_names`. Use
  `load_overrides` for symbol redirects, `netlist_map` for netlist overrides
  and `gds_search_paths` for ordered GDS lookup. The direct aliases `entry`
  and `gds_paths` remain available. Search lists admit up to 64 paths each.
* Alternatively `eval_config` is a [0.2 E.5](../../../docs/spec/appendix-e-delivery.md)
  object or the workspace path of a UTF-8 document up to 64 KiB. Supply
  `schema: "laylark.eval_config"`, `schema_version: "0.2"` and `roots`.
  Directory grants resolve within the virtual filesystem relative to the
  document's parent or, for inline objects, the workspace. No OS paths
  are available. Configured memory and step limits can lower session ceilings.
* Loading returns module `root`, `file`, workspace `path`, exports and warnings.
  A single-cell load inspects the target module without binding technology.
  Recording returns content, output roots, node and physical page addresses,
  occurrence IDs, cold ordinals, loaded `sources` pairs and warnings.
* A successful `record` advances the revision and replaces the single
  retained MemHost, Config, generation options and authenticated Recording.
  `invalidate` and session destruction release that snapshot. This is the
  replay working set. No independent segment cache is added to linear
  memory. `replay` verifies the entire entry against the original snapshot.
  `replay_interval` requires integer `node`, decimal `cold`, `start` and `end`
  (nonempty half-open element range), plus `segment` and `default_provenance`
  hashes. It returns encoded complete provenance after a verified whole
  rerun. Both operations reuse all configuration. If a raw replay repeats
  policy fields, each must match the originally submitted JSON value.
  Changed or additional policy returns status 5.
* `artifact` accepts `kind` equal to `gds`, `sidecar`, `manifest`, `evidence`
  or `report`. For `segment` or `origins` include `node`. For `page` include
  both `node` and a zero-based `page`. Copy artifacts out before rendering.
* `check` applies `check_tops` and `check_level` (default all roots, auto).
  `check_all` always visits all output roots. `check_with` requires one
  logical `root` such as `root:0`. The optional `level` is `"auto"`, `"full"`
  or `{"depth":"1"}`. I-13 reads the exact E.3 bytes and matching GDS,
  including embedded netlist snapshots. Inspect overall and per-top
  `completed`, unchecked scopes and diagnostics in the canonical 0.2 report.
  Deferred netlist errors abort only affected tops. The standalone checker
  never grants interactive electrical capabilities.
* After `record`, use `ll_request` with no binary data for `pick`, `source`,
  `search` and `exact`. [I-07 §6](../../interfaces/I-07-session.md#631-retained-recording-json)
  defines the same controls and replies as native `POST /control`. Use the
  exact decimal revision and view and an increasing decimal request ID
  shared with display begins. Stale stamps and reused IDs return 5.
  These calls return one JSON reply and preserve the stamp. Inspect
  coarse picks, pending needs and unavailable answers before using hits.
  Complete source queries rerun against the retained memory host.
  The native `--ui-dir` and `POST /file` belong to the loopback service.
  Wasm applications already supply their own UI and workspace bytes.
* `invalidate` without files releases the whole snapshot. For source changes
  supply the current `revision` and 1–512 `files` rows with `root` and `file`.
  A loaded file or host alias advances once. Unrelated edits return an
  unchanged `reply`. Both responses include `revision` and `view`. See
  [I-07 §1](../../interfaces/I-07-session.md) for lifecycle details.

The coordinator reserves one fifth of the current budget per job and
another fifth for output. The live recording holds a separate fifth.
The host snapshot pays its input length and 2 KiB per file. A replacement
can overlap the old recording. Replay retains its original evaluator limit
and can defer if the new budget is smaller. Checker geometry, GDS input
and occurrence limits are capped by the job share. These are logical
admission limits. Individual evaluation and check calls are synchronous.

## Host loop

1. Create the session. Send an I-07 `open` offer with an additional
   `viewport` field containing a complete `view` control. Both counters
   start at one. All electrical capabilities stay disabled. Use the I-07
   decimal strings for u64/i64 values and lowercase hex for BLAKE3 addresses.
2. Send `op = render` with `begin` (private I-07 `tx_begin`, normally
   `expected = null`), `content` (trusted snapshot digest), `work` (decimal
   string), `bitmap` (boolean bypass), `tile` (sample width and height, 1–512)
   and `pages` (up to 256 occurrences). Each entry gives numeric `node` and
   `page`, `segment_hash`, `page_hash`, root-dbu translation `offset` (two
   decimal strings), optional `transform` and optional `origins` (hash of
   that node's complete W25 default provenance table). Include all visible occurrences and seam
   context in the input design. This adapter decodes one page per visit.
3. Poll on `pending` or an incomplete `report`. On `need`, look up `hash`
   outside Wasm and feed the indicated numeric `ticket`. Kinds are
   `segment` (I-06 encoded segment header), `origins` and `page`.
   Read each feed reply before polling again. Repeated polls repeat the
   outstanding pull. Wrong tickets or hashes leave it pending. W26 may ask
   again after a private retry or for a different tile.
4. During computation use I-07 `cancel`, `view` or trusted `budget`
   updates. Once a complete report arrives, poll through `tx_begin`,
   contiguous zero-based `frame` messages with binary data and `tx_commit`.
   Only commit a complete set. The host keeps the old region on failure.
   With an idle engine, `invalidate` advances the revision and `stats`
   reports live core charges. The receiver path also accepts I-07
   `tx_begin`, `frame`, `tx_commit` and acknowledges the validated count.
5. Keep segment, provenance and page caches in the host. The binding drops
   its current input window after consumption or retry, releases the W26
   hot tiles after each run and drops the output batch at commit. Cancel
   or drop a stalled session to release its working set.

### Page placement

`pages[i].transform` is a row-major array of exactly four JSON integers
`[a,b,c,d]`. Omission means `[1,0,0,1]`. Each row and column must contain
one ±1 and one zero. For example, `"transform":[0,-1,1,0],"offset":["50","20"]`
maps local `(x,y)` to root dbu `(50-y,20+x)`. Apply the matrix before
translation and device projection. Wrong types, wrong lengths and matrices
outside the eight signed permutations return ABI 3 (invalid control).

Send the **composed** matrix and root offset for each SREF or AREF member.
Reflect local Y before rotating. AREF pitch vectors are in parent axes.
Apply the parent map to the member origin, including both pitch contributions.
Keep all occurrences for bitmap fallback even when they share a page.
Vector bytes stay structure-local. Do not approximate non-unit magnification,
other angles or fractional root offsets with a D4 matrix.

The configurable limit bounds W16 logical charges, including host-reported
usage. It cannot increase beyond the session ceiling. Reserve 256 bytes per
manifest row, 256 + 64 times encoded length per decoded header or provenance
table, and the pinned page length. W26 also accounts for decoded pages,
geometry, plane storage and staging. Sampling candidates are 1, 2, 4, 8
and 16. The synchronous decode allowance is 1,000,000 work units per page.
The limit is separate from the Wasm allocator high-water mark and bounded
transport storage (two input slots of up to 8 MiB each, 32 MiB for standalone
`record_gds`, 64 KiB control limit or 1 MiB for `render_rgba`/`viewport_texts`,
64 KiB reply text, and 64 KiB binary output or single-band RGBA pixel buffers),
JSON parsing and task state.
Freeing allocations permits reuse within linear memory.

The native test fixture in `src/tests/fixture.rs` gives a complete request.
After `cargo xtask ci`, `target/equality/native/laylark-wasm/abi/` holds
the request pair, inputs and direct W26 reference outputs. Each `.bin`
output concatenates the LLDB frames. Each `.wire` output contains the
winning publication as repeated pairs of length-prefixed JSON and binary
data, including zero binary lengths. Length prefixes are little-endian u32.

## Float usage

Evaluation, geometry, checking and rasterization remain integer-exact.
Floating-point types (`f64`) are used only in `driver/rgba.rs` and
`evaluation/scene.rs` for RGBA fill opacity lookup tables and `viewport_texts`
display-overlay queries, matching the native Desktop wire contract.
