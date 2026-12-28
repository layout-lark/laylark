# Native viewer transport for Laylark 0.2

`Server::start(config, launch, generate, factory)` binds only
`127.0.0.1` (port zero by default). Use `Server::addr` for the actual port.
Dropping the handle stops the listener and joins the session thread.
This library starts no viewer automatically and supplies no browser fallback.

## Opening a design

Use `Server::design_with(config, entry, options, launch)` for a loose entry
file. Its parent is the implicit `workspace` root. An explicit
`DesignOptions::workspace_root` can widen that grant. Use
`Server::design_config(config, file, options, launch)` for a trusted
Appendix E.5 document. The owner reads up to 4 MiB, resolves relative
grants from the file's directory and watches that file. A configuration
edit can change grants, so keep the file under the operator's control.
For an in-memory CLI selection use
`Server::design_document(config, base, bytes, options, launch)` with the
complete E.5 bytes and a directory for relative grants. The corresponding
`Design` constructors are `open`, `open_config` and `open_document`.

Use `DesignOptions::default()` to retain E.5 policy. An explicit entry
name, a nonempty GDS path list or a complete `Some(limits)` replaces
the corresponding settings on every reload. CLI paths resolve from the
working directory. Source files require `from __future__ import laylark_0_2`.
W15 selects an ordinary entry or evaluates the supplied Route 1
`single_cell` and technology directly. Downcast an evaluation error to
`EvaluationFailure` to obtain the underlying W15 diagnostic.

Design constructors reject `Config::workspace`. The generic `Server::start`
can still serve a separately authorized private directory. Keep static
assets disjoint from every design grant, including GDS and netlist roots.
Both `laylark view` and `laylark serve` accept `--ui-dir DIR` to set
`Config::assets`. A missing or invalid directory, missing `index.html`
or overlap exits 4. The optional default is `viewer/ui` beside the
executable. An absent, invalid or overlapping default leaves the built-in
script-free service notice in place. The launcher writes a one-line
`--ui-dir` hint to stderr. Refer to scripts under `/assets/`.
The service rechecks that constraint when installing a new configuration.

## Read-only workspace previews

The native viewer and checker recognize `laylark.workspace_envelope` 0.1.
Use only locally trusted envelopes. Opening one grants the selected entry
access to every listed input, including local files when remote modules
are present. Review the file list before approving a mixed workspace.

```sh
laylark check --deep --json --config mixed.json
laylark view mixed.json
laylark serve --config web.json --allow-remote --allow-origin https://example.org
```

The default is offline. With `--allow-remote` alone, the caller approves
all public HTTPS origins in this envelope. Repeat `--allow-origin` to
restrict them. The built-in fetcher uses system curl, direct HTTPS on
port 443, a checked DNS address and zero redirects. The default remote
budget is 8 MiB. A disk envelope cannot use message attachments.
The native document limit is 64 MiB and the inner configuration limit
is 65,536 bytes. Native files are limited to 256 MiB each. TOA mixed
exports use absolute local paths. Relative local paths resolve from the
process working directory.

For a native confirmation dialog, call `WorkspaceEnvelope::parse` and
`inspect()` on the retained bytes. Neither operation accesses the
listed paths or the network. The public fields and `to_json()` include
private local paths and must stay in the trusted host. After approval
pass the same bytes to `PreparedDesign::open_envelope_with_fetcher`.
The host checks the whole origin set before reading local inputs,
reads only named files, and checks sizes and SHA-256 before evaluating.
All subsequent evaluation, source lookup, rendering, replay and checks
use the immutable in-memory snapshot. Saving, reloading from disk and
changing entry are disabled. Re-export and reopen to change the entry.

The native equivalence test also accepts `LAYLARK_TOA_RUNS` and
`LAYLARK_TOA_EXPORTS`. Supply paired directories for `s1-sealed`,
`s2a` and `s3c` with the original `eval-config.json` and exported
`mixed.json` and `web.json`. The test serves `https://example.org/`
virtual paths from the corresponding approved local fixture bytes.

## Browsing a GDS library

Use `laylark view FILE.gds` or `laylark serve FILE.gds` with optional
`--ui-dir`, `--port` and `--no-open`. The extensions `.gdsii` and `.gds2`
also select this read-only mode. Native hosts can use `Server::gds` or
`GdsDesign::open`. The owner indexes libraries up to 16 GiB with a 2 MiB
read window and rebuilds verified pages on demand. Keep the source file
available throughout the session. Replace it atomically for live updates.
In-place edits can invalidate uncached ranges in an older revision.

When `/load` reports `has_inventory`, request `/inventory` directly.
The authenticated GET and empty POST forms return the same JSON. Index
`structs` by each object's `node`. The inventory includes roots, layers,
local and subtree bounds, page ordinal ranges and physical layer keys.
It omits individual shapes. A structure with `refsOnDisk: true` has
`refCount` references in the original library, resolved by the server
during rendering and picking. Its empty `refs` list is not a leaf.

The compact `/record` contains segment headers and byte ranges. A native
host should pass `scene.query_source()` to `run_query` for access to the
live page store. The browser uses `/control` as usual. Oversized raw
properties may be omitted from an exact response with `raw: null` and
`raw_bytes` giving the original length. Downloads from `/gds` above
256 MiB return 413. Entry selection and saving return 403.

### Parallel opening and disk cache

Both viewer commands accept `--workers N` for raw GDS. The default is
the available parallelism capped at 16. An explicit count is capped at
64. One worker runs digesting and indexing sequentially. Multiple workers
overlap those passes and scan independent cells in bottom-up waves.
A single cell keeps its original element order on one worker.

Disk caching is opt-in. For example, `laylark serve chip.gds --workers 8
--cache-dir ./indices --cache-max-mb 512` sets a 512 MiB limit. The
default with a directory is 1 GiB. Zero disables caching. Choose a
private directory outside the UI assets. Entries contain design metadata.
The cache verifies the entire stored payload, then validates the LLRC
index and graph. Source identity uses length, modification time and
64 KiB samples at the beginning, middle and end. An edit outside these
ranges preserving both size and timestamp can escape detection. Clear
the cache or open without caching after such edits.

Hosts can pass `GdsOptions` to `GdsDesign::open_with_options` or
`Server::gds_with_options`. Progress counters reset per stage. Callbacks
can run on scanning workers. Setting the cancellation flag interrupts
opening with `io::ErrorKind::Interrupted`. Use `gds_cache_stats` and
`gds_cache_clear` to inspect and remove index entries. The separate
`set_runtime_limits` method adjusts the soft in-memory page and blob
cache target within the session budget.

### Parallel layer rendering

`render_layers_parallel` accepts a batch of `LayerJob` values and divides
the memory limit among active workers. The caller receives one result
per input index in completion order. Each ready packet is an independent
LLDB transaction with revision and view 1 and request and transaction
IDs equal to the input index plus one. For a coarse bitmap pass, use
`preview_step: Some(4)` with covered dimensions divisible by four.
Submit a second batch at step one to refine. Coarser steps reduce tile
data but still require placement traversal. Handle `Reduce` per layer.
Set the cancellation flag to discard obsolete work during navigation.

For a surround pass, set `covered_box` to the full grid and `focus_box`
to the visible rectangle. An omitted focus uses the covered rectangle.
The GDS streaming API dispatches 256×256 sample tiles center-out and
finishes the focused tiles across layers before starting the surround.
Set `streamed_only` to false for a self-contained LLDB result. When it
is true and `diagnostics.streamed_complete` is set on a ready result,
assemble the layer from its partials, including empty tile rectangles.
The terminal LLDB payload is empty in that case.

## Planning generated and external layouts

The planner works on physical pages and placement bounds for both
`.lyk` and GDS. It resolves the layer mask once per request, rejects
off-screen subtrees and bisects AREF index ranges before visiting members.
The generated design keeps its original recording and source routes.
A separate physical graph supplies bounds for planning and picking.
Generated layouts expose the same authenticated `/inventory` endpoint
and advertise it in `/load` when the generated GDS exceeds 16 MiB.

Auto uses bitmap coverage for a visible D4 layer exceeding 4 MiB of
unique GDS page ranges or either of the following limits.

| Input | Unique pages | Placed pages |
| --- | ---: | ---: |
| Generated design | 64 | 4,096 |
| External GDS | 32 | 256 |

Small generated designs still prefetch complete vector layers. Zooming
can restore vectors for a dense layer. Visible disk-only placements
require server-side coverage. A fully visible subtree exceeding 200,000
placed pages bypasses expansion. A vector request can then use one
copy of each structure-local page when the client has the placement
graph and the local pages fit. The same fallback handles non-D4
transforms. Local pages disable raster retries because they lack world
placements. A `Reduce` reply means the client should narrow the viewport.

The ignored `gds_design::stress::mpw` release test reads the MPW fixtures
listed in `LAYLARK_STRESS_GDS` using the OS path separator. It measures
512 by 512 fit and center views, page loads and live queries. Budget
samples are taken between producer steps and exclude host allocations.

## Bootstrap and HTTP/1.1

The launcher must inject a fresh 32-byte OS CSPRNG token and an independent
fallible key generator. No entropy fallback is provided. Deliver the launch
token privately, for example in a URL fragment cleared immediately by the UI.
Never put credentials in the request target. All credentials are 64 lowercase
hex digits sent as `Authorization: Bearer <hex>`. Comparison folds all 64
bytes for a fixed-length candidate. There are no cookies or request logs.

| Request | Contract |
| --- | --- |
| `GET /` | Trusted static root's `index.html` |
| `GET /assets/<relative>` | Relative to the same root. HTML, JS/MJS, CSS, WASM, PNG, JSON and SVG only |
| `POST /exchange` | Empty body with launch bearer. Consume once before invoking the generator. Return `{"key":"..."}`. A failed generator, zero key or reused launch secret requires a new server |
| `GET /workspace/<relative>` | Session bearer. Read-only octets from the optional private root |
| `POST /control` | Session bearer. UTF-8 JSON with the I-07 operation below |
| `POST /status` | Generation, saved and recorded entry digests, sidecar digest, stale flag, diagnostics and latest replacement event |
| `POST /load` | I-10 modules in completion order with logical root, relative file, navigation path, exports and active `entry_name` |
| `POST /entry` | Select an exported `@entry` in memory or reset the override. Returns the updated `/status` body |
| `POST /source`, `/gds`, `/record` | Original entry, generated library or I-06 sidecar from the retained revision |
| `POST /file` | Send `{"root":"workspace","file":"main.lyk"}` for UTF-8 `text`, `root`, `file` and `readonly` |
| `POST /manifest`, `/evidence`, `/report` | E.2, E.3 or evaluation E.4 JSON with final LF |
| `POST /check` | Offline E.4 check report for the retained evidence and GDS |
| `POST /replay`, `/replay_interval` | Full verification or I-14 trace request against frozen inputs |
| `POST /save` | Replace only the ordinary entry using `{"base":"<digest>","text":"..."}` |
| `POST /shutdown` | Acknowledge and stop |

A failed reevaluation leaves the previous recording intact. While stale,
`diagnostics` carries the latest evaluator diagnostic (logical root/file,
one-based line and column when available). Recovery clears the array.
Read-only entries and entries covered by other grants reject saves with 403.

All design operations require the session bearer. A stale save base
returns 409. The server rechecks the entry and disk digest before staging
and again before rename. Keep writers cooperative during the final replace.
Route 1 has no editable entry. Its status uses the document digest, source
returns 404 and save returns 403.

`/file` reads frozen bytes only for exact E.3 `source_inputs.sources`
pairs. Unlisted pairs (including filesystem aliases) return 404 and
malformed bodies return 400. Only the ordinary entry has `readonly:false`.
All Route 1 modules are read-only. Private workspace files always use
`application/octet-stream`, including JSON and SVG.

### Selecting an entry

Read `modules[entry].exports` from `/load` and list rows with `kind` equal to
`"entry"`. The top-level `entry_name` matches the retained report's
`entry.target`, even for a private declaration absent from the export list.
Aliases of entry functions appear as `"kind":"alias"` and cannot be selected.
Route 1 returns null and rejects selection with 403.

Send exactly `{"entry_name":"sky"}` to `/entry` to override the selection for
this session, including future watch reloads. Send `{"entry_name":null}` to
clear the override and use the current configuration or automatic selection.
A loose file with several entries has no automatic default. The server never
writes a source or configuration file for this operation.

Every successful selection returns 200 with the new generation and status.
After I-07 open, apply its `invalidation` as for a watch reload and fetch
`/load` again. Before open the invalidation is null. Malformed requests,
empty names and unknown or non-entry exports return 400. Evaluation errors
return 422 with `error` and `diagnostics`. A failed switch leaves the selection,
recording and display revision unchanged.

### Retained queries

After open, send `pick`, `source`, `search` or `exact` to `POST /control`.
See [I-07 §6](../../interfaces/I-07-session.md#631-retained-recording-json)
for complete examples and reply fields. Use the exact decimal stamp and
an increasing decimal request ID shared with display begins. Stale requests
return 409. Queries preserve both counters. Check coarse, pending and
unavailable answers before interpreting the result. Complete provenance
uses an address-verified replay of the retained inputs.

### Offline checks

The application that links I-13 enables checks at launch.

```rust
let options = laylark_serve::DesignOptions {
    checker: Some(laylark_serve::offline_checker!(laylark_check)),
    ..Default::default()
};
```

An empty body uses E.5 `check_tops` and `check_level`, defaulting to all
tops and auto. Optional JSON fields `root` (e.g. `"root:0"`) and `level`
(`"auto"`, `"full"`, a nonnegative integer or `{"depth":0}` as in the Worker)
override those choices.
Unknown tops return 400. The adapter passes the exact E.3 bytes and
matching GDS to `check_offline` or `OfflineRequest::check_roots`, keeping
attached incomplete reports. Without a checker the operation returns 503.
Checking leaves both counters and interactive capabilities unchanged.

Use exactly one `Host: 127.0.0.1:<actual port>`. POST requires that exact
HTTP origin and a decimal Content-Length, even for zero bytes. If supplied,
Origin must match and Sec-Fetch-Site must be `same-origin` (also `none` for GET
navigation). Reject duplicate authority, credential, origin, fetch metadata
and length fields. No transfer codings, upgrades, Expect, CORS grants or
keep-alive. Every response sets `no-store`, `nosniff`, `no-referrer` and CSP
with `default-src 'none'`, `script-src 'self' 'wasm-unsafe-eval'`,
`frame-ancestors 'none'`, `base-uri 'none'`, same-origin styles and connections,
and same-origin or blob images.

Supply separate, non-overlapping, stable local roots. Only bundle trusted
public assets. The workspace grant includes every accessible regular file
below it. No listing, writes, Git metadata, parent components, symlinks,
junctions, reparse points or UNC paths. Request paths use literal ASCII
segments without percent encoding or fragments. Static paths reject query
strings too, including cache-busting suffixes.
As with I-01, callers must exclude concurrent filesystem mutation.

## Session and binary responses

The factory runs once on the sole owner thread, borrowing its W16 `Budget`.
It supplies a `Scene`. Bind plans to the trusted snapshot and current viewport,
account for host storage, and retain W16 leases through each use. `Feed::supply`
loads missing segments and pages before resuming the same run. An external
blob miss instead ends the W26 attempt. After the host supplies the blob,
HTTP 200 returns a `reply` with `error: "RetryWithNewKey"` and the aborted
`key`. Resubmit the intent with **both** IDs increased. No frames were
published. Keep callbacks bounded. No engine, lease or store crosses threads.

Display requests require `request`, a positive canonical u64 decimal
string. JSON replies echo `request`, `revision` and `view` at top level.

The I-07 watch notification omits `request`. Send
`{"op":"invalidate","revision":"1","files":[{"root":"lib","file":"a.lyk"}]}`
for 1–512 logical source pairs. The owner validates the entire batch and
matches it against E.3, including physical aliases. An unrelated batch
returns `reply` with the current stamp. A hit or an unconditional
`{"op":"invalidate"}` rebuilds the snapshot, advances revision once and
returns `invalidate` with decimal `revision` and `view`, the negotiated
`electrical` flags and ascending `changes` rows. Each row contains `node`
and the new `segment_hash` (null for a removal). An unchanged graph has
an empty list. Old revisions return 409. Failed reloads retain the last
good recording, replay, stamp and replacement event.

Both polling and explicit notifications prepare the full I-07 delta
before installing a replacement. The `invalidation` field of `/status`
holds the most recent event since open, or null before the first replacement.
Compare its stamp with the displayed revision. If the client missed
an intermediate revision, fetch the latest record before drawing again.
The owner rechecks the identity map, evidence binding and connectivity
rules for each revision. The interactive offer remains disabled.

- `open` takes the I-07 offer with an additional `viewport` object (I-07 `view`).
  Open once. Electrical capabilities are disabled. `view` advances the stamp.
  Both return JSON with negotiated display capabilities, stamp and memory cap.
- `tx_begin` is a private producer intent without retained pages. W26 owns
  vector admission, retries, cache and raster sampling. Exhaustion returns a
  JSON `Reduce` reply with the key. Each accepted begin advances both
  `request` and `tx_id` independently, even if the run later fails or the
  viewport changes. Stale stamps and non-increasing IDs return 409 before
  host preparation. Host budgets,
  scene identity and verified inputs cannot be set by the browser.
- Success streams a close-delimited `application/octet-stream` body from
  `Publication::messages`. Each record begins with little-endian u32 JSON and
  binary lengths. Follow with UTF-8 JSON and optional unchanged LLDB bytes,
  padding each independently to eight bytes with zeros outside the lengths.
  Require the matching complete `tx_commit` before display. Discard truncation.
  Report, begin, frame and commit encodings come directly from W26.

### Bitmap placement

The recording owner composes unit-scale quarter turns and X reflections
for nested SREF and AREF placements. Array pitches act in parent axes.
Absolute angles replace inherited rotation and preserve reflection parity.
Absolute and relative unit magnification agree. Non-quarter turns, other
magnifications, fractional pitches and unrepresentable coordinates return
`Reduce`. The native plan charges traversal and occurrence storage against
the budget before decoding the graph. It allows up to 100,000 planning units
(visits, page checks, all placement rows including flattened rows, and
retained contributions). It culls known offscreen layer bounds in
device space with room for markers and strokes. Unknown bounds stay eligible.

## Bounds and scope

At most two sockets in flight, with a single active handler. Both may queue
before the owner thread wakes. Excess connections close. Each connection
handles one request. Queue time, request reads and checks between producer
steps share five seconds from acceptance.
Trusted host callbacks are synchronous and cannot be preempted. Once the
response starts, headers and body share a fresh five-second write deadline.
The request line is limited to 2048 bytes. Headers including the request line
are limited to 8192 bytes and 48 fields. The body limit of 16384 bytes is
checked before allocation. File limit 16 MiB, streamed. `Config::memory`
defaults to 4 GiB for the shared engine. HTTP buffers, parsed control JSON and
thread stacks are separate from this cap. No copy of the full batch is queued.

The owner polls every 500 ms between requests. It retains each source's
logical and canonical disk spellings to match deletion notifications
through junctions or case aliases. Changes to the document,
loaded sources, external GDS, netlists, include files, physical identities
or prior resolution answers trigger one full reload. E.5 and WorkspaceEnvelope
use single-pass `record_config_spilled_light` (`ArtifactMask::GDS_ONLY`,
`skip_placements: true`), and loose `.lyk` uses `record_spilled_light`, so open
and hot reload produce the GDS, binary sidecar, and compact `RecordingMeta`
with zero E.2/E.3/E.4 JSON construction. The resolver authorizes directories
when W15 requests them, including netlist roots at step 6. Missing or denied
directories and malformed documents retain W15 diagnostic codes through
`EvaluationFailure`. The E.5 projection uses the I-05 limits of 96 levels and
2,000,000 values within the native 4 MiB input cap. It preserves number
spellings for W15's integer checks. The sidecar and HTTP codecs keep their own
64-level limit.
Full `manifest`, `evidence`, and `report` JSON documents are lazily
materialized and cached once per `Snapshot` against frozen captured inputs on
the first `/manifest`, `/evidence`, `/report`, or `/check` request, rejecting
any GDS MD5/length or evidence digest drift with HTTP `409`. Replay has no disk
access. Each snapshot allows 256 MiB of captured files and 100000 directory
entries and identity comparisons. W15 evaluation and recording are separate
from the engine budget.
