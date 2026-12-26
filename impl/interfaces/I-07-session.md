# I-07 Viewer session and replacement transactions

| | |
| --- | --- |
| Status | Laylark 0.2, LLDB v1 |
| Provider | W16, [laylark-view](../crates/laylark-view/src/lib.rs) |
| Consumers | W09/W10 viewer, W17 Worker, W20 CLI view, W26 coverage |
| Machine-readable part | [Session](../crates/laylark-view/src/session.rs), [messages](../crates/laylark-view/src/session/protocol.rs), [scheduler](../crates/laylark-view/src/session/schedule.rs) |
| Related | [I-10](I-10-load.md), [I-10a](I-10a-evaluation.md), [I-13](I-13-check.md) |

This interface covers queries and display requests over immutable record revisions. See
[I-06](I-06-eval-record.md) §§1, 5–7 and the [design](../../docs/design/eval-record.md)
§§3, 4 and 6. W25 owns the LLDB binary codec. W16 owns the transaction around those
bytes. Both hosts use **100% of the same Rust core** for traversal, decoding, budget
decisions and coverage. Web and embedded sessions never connect to a local core.
W17 runs in the Worker. W20 serves only a local CLI `laylark view` session.
W08 and the prototype remain frozen.

## 1. Session lifetime

Each transport endpoint starts a fresh session. Close drops pending work and
invalidates every key. Do not deliver old messages to a reopened endpoint.
Control messages carry the fields below independently of the host transport.
In JSON, every u64 (including revision, view, request, tx_id, sequence, frame
count, credit, byte charges and ordinal) is a **decimal string**. Signed i64
values also use decimal strings. Use canonical base ten, no plus sign, leading
zeros or negative zero. Check the range before conversion. Smaller integers are
JSON integers, flags are booleans and hashes are 64 lowercase hex digits.
Absent nullable values use null. LLDB columns remain little endian binary.

Every top-level control object has a case-sensitive `op` discriminator.
Use the operation names below or the query names in §6. `reply` carries the
corresponding request ID and stamp. A key, change row, source row, structure
or grid serialized on its own is a fragment. The host bounds control bytes
before parsing and rejects duplicate fields. Use the shared
[control helpers](../crates/laylark-view/src/session/control.rs) over the
I-06 JSON value, including its preserved numeric lexemes. Reject unknown
operations, wrong JSON types, out-of-range integers and invalid grid fields.
The helpers decode the common query envelope. Hosts bind operation-specific
arguments to the Rust query types. Only trusted host code supplies snapshot
addresses, usage and evidence verification results.

| Operation | Contract |
| --- | --- |
| `open` | Exchange offers and an initial viewport. Initialize `revision = view = 1`. Intersect the offers and verify the evidence before issuing capabilities. |
| `view` | Replace the whole viewport, advance `view` (the view token) and discard the active staging area. Pan, zoom, DPI, grid, raster parameter and filter definition changes require this operation. |
| `invalidate` | Advance the revision once, cancel staging and outstanding queries. A replacement publishes the stamp, recomputed `electrical` and sorted `changes` together. The Worker release acknowledgement carries only the stamp (§§1.1, 6.4). |
| `budget` | Update the current usage snapshot and byte credit. Neither counter changes. Return the pressure state in §5. |
| `tx_begin`, `frame`, `tx_commit` | Stage one set at a time as specified in §3. |
| `cancel` | Match the full key, release staging and return `run:cancelled` with the key. No diagnostic or publication. |
| `report` | Return coverage and degradation information as in §5. A report alone never commits data. |

A stamp is the exact pair `(revision, view)`. Every request and response for
a replacement carries a key `(revision, view, request, tx_id)`. Request and
transaction IDs are independent, positive, strictly increasing u64 values on
accepted begins, including after cancellation, invalidation and view changes.
This slice uses one replacement per request. Reopen before counter wrap. Drop
stale stamps and mismatched keys before changing any state, including on the
receiver immediately before publication. A busy session applies backpressure.
A transport may interleave control with frames. The synchronous scheduler's
private retries share one key and only the successful attempt goes on the wire.

`Offer` carries LLDB version, a four-bit vector kind mask, nine-bit coverage
plane mask, filter-group support and available electrical features. Both sides
must offer LLDB v1. Intersect known bits by family. A zero mask disables that
family. Partial vector masks support page transfers. A regional switch to
vectors requires all four kinds. Group zero means unfiltered. Nonzero IDs require mutual support and
identify a depth/cell filter bound to this view. Reserve unknown bits.
Only the trusted host verifier may supply I-06 §5.2 `VerifiedInputs`.
An identity map, complete evidence and applicable connectivity rules are all
required for electrical features. Full checking also requires assertions.
A scene, header, peer offer or LLDB frame cannot authorize an operation.
The enclosing host also advertises its own evaluation, rerun, spill and
ranged-read availability, concurrency and current budget as in design §3.1.
Display negotiation never implies one of those host services. Request replies
echo their request ID. Unsolicited invalidations carry the stamp alone as
their lifecycle identifier.

### 1.1 Evaluation snapshots and file changes

The session owns the display stamp and query lifetimes. Its host owns the
immutable I-01 filesystem, I-10a `Config`, `GenerateOptions` and verified
`Recording`. For the Worker see the [ABI](../bindings/laylark-wasm/README.md).
The transport version and LLDB layout stay at 1. Laylark source requires
`from __future__ import laylark_0_2`. An older marker produces `E1-1`.

* Use I-10 `load` for module inspection. Return each module's logical
  `{root, file}`, host-relative navigation path and exports in dependency
  completion order. Loading never advances either counter.
* For `record`, bind the whole assembly. Each root ID selects a
  `MountedRoot` with an authorized directory, local `mounts`, ordered
  `gds_names` and optional display-only `label`. Apply `load_overrides`
  per symbol, file-specific before root-wide, in one hop. Bind the complete
  `netlist_map`, GDS search paths and limits. Choose either
  `entry_root` / `entry_file` / optional `entry_name`, or a Route 1
  `single_cell` with an explicit technology locator and exact units.
  [Appendix E.5](../../docs/spec/appendix-e-delivery.md) defines the JSON.
* Validate the record and sidecar before replacing a snapshot. A successful
  record advances the revision once, preserves the view and cancels old
  staging and queries. A failure preserves the last good snapshot and both
  counters. Full and interval replays use the same host bytes, complete
  routing policy and entry selection. Neither replay advances the stamp.
* The watch set comes from E.3 `source_inputs.sources`. Use the canonical
  [SourceFile](../crates/laylark-view/src/session/source.rs) pair. Resolve
  `file` under that root's host `VPath` for physical file notifications.
  Distinct logical roots may mount the same directory. Invalidate all
  aliases of a changed file. Equal basenames in separate directories do
  not match. Source locations keep their lexical root, even inside a
  helper whose caller or owning cell is in a different root.
* An idle Worker accepts a host notification such as
  `{"op":"invalidate","revision":"2","files":[{"root":"pdk","file":"layers.lyk"}]}`.
  `Session::should_invalidate` checks the revision and validates all 1–512
  pairs before the host resolves them against the current inventory. It
  reserves 32 logical scratch bytes per pair and leaves the stamp unchanged.
  An unrelated batch returns `reply` with the same stamp.
  A hit drops the recording and advances once per batch. For assembly,
  configuration, GDS or netlist changes, send an unconditional
  `{"op":"invalidate"}`. Every `invalidate` response includes **both**
  decimal `revision` and `view`, even when the view is unchanged.
  Submit new files through a new record. No watcher mutates a running host.

### 1.2 Offline checks

Use I-13 `check_offline` on the exact E.3 bytes and matching GDS from
the retained revision. Use `OfflineRequest::check_roots` for configured
subsets. These check tops are logical output IDs such as `root:0`,
independent of the source root IDs. Keep the E.3 digest, embedded netlist
snapshots and per-root check level. The manifest, evidence, evaluation
report and check report all have `schema_version: "0.2"`.

The Worker decodes configured subsets with `OfflineRequest::decode`.
If this initial decode rejects invalid evidence, the Worker returns ABI
status 10 (`invalid record or hash`) without a report or any verdicts.
For all-root and single-root requests, `check_offline` can supply an
incomplete `invalid_evidence` report even at decode time. After a successful
decode, all selection modes publish an incomplete report when I-13 supplies
one. Invalid evidence without an attached report returns status 10.
Unknown requested root IDs are invalid controls (status 3).

A deferred netlist error such as `E14-6` or `E14-7` leaves the successful
evaluation intact. Return the E.4 report with the affected top incomplete,
the original diagnostic, lexical assertion location and netlist coordinates.
Discard tentative verdicts for that top and preserve completed siblings.
A check never changes the stamp or grants interactive electrical capabilities.

## 2. View grid and coverage

A viewport carries a positive half-open device box, transfer credit in bytes
and a grid. The immutable grid belongs to the view token and accompanies each
replacement (inline or by exact stamp). Use exact ratios `{num, den}` with
positive u32 denominators and signed i64 numerators. Encode `num` as a
decimal string and `den` as a JSON integer. Pattern and dash phase use
`dev - device_box.min` regardless of tile origin, pan or halo, following
[style format §8.1](../../viewer/style-format.md#81-像素与对齐).

* `center = [cx, cy]` in root dbu maps to the device-box center plus signed
  device-pixel `offset = [ox, oy]`. `dbu_per_pixel` is the positive scale
  `s` in root dbu per device pixel. Both axes increase right/up. Device
  coordinates are the shifted center plus the root displacement divided by s.
* Positive `dpr` fixes the base border width at **one style pixel**.
  Send or derive `k = max(1, round(dpr))` device pixels, with positive ties
  rounded up. Reject inconsistent k. `cross_width` is a positive device-pixel
  width for the optional cross planes. It is a single scalar ≥ 1 for the
  whole view. A change requires a new view.
* `halo` permits one additional tile around the viewport for inward border
  expansion and 7 × 7 text crosses. Request that area explicitly and include
  it in the budget and covered box. Sample neighboring tiles at seams before
  clipping to the viewport. With no halo, request enough adjacent data or
  defer affected samples. Prefer widths divisible by eight for WebGL2 R8UI
  upload (for example 256 × 256). Edge tiles may have any legal dimensions.

A tile's LLDB origin `(x,y)` is its inclusive **lower left** in device pixels.
For w × h samples at actual step t, coverage is
`[x,x+w*t) × [y,y+h*t)`. Bit `row*w+col` starts at the **upper left**, low
bit first without row padding. Its cell is
`[x+col*t,x+(col+1)*t) × [y+(h-1-row)*t,y+(h-row)*t)`. The same scan applies
to runs. Keep products wide. For `|dx| >= |dy|` classify borders as Top or
Bottom and widen inward along +row or −row respectively. Otherwise classify
Left or Right and widen along +col or −col. Tags 0–5 are baseline coverage.
Optional tags 6 and 7 use independent horizontal/vertical cross phases, with
ties horizontal. Tag 8 denotes vertices. The coverage provider and compositor
must agree on the same grid, width and step.

## 3. Atomic replacement

Before sending any `tx_begin`, a producer may use `Session::begin_private`
for an unpublished intent. Only this path permits `retry_tiles`. Keep the
request private until `finish` returns the winning batch. A retry discards
the entire staged prefix and keeps the key, box, layer and group.
Regional vectors may switch to baseline coverage. A tile retry keeps
the same mask and uses the same or a larger sampling step. Fixed counts
and page requests cannot retry.
Recheck credit before closing the attempt. Emit only the winning begin,
frames and commit. Once announced, a replacement has immutable scope.
Both receiver paths (`begin` and `begin_json`) reject retry, including
when the expected frame count is null.

The producer sets the boolean `tx_begin.preview` for temporary coverage
that requires a fresh draw. A zoom preview can have `step = 1`. Preserve
that flag with the transaction key through commit and retain it alongside
the receiving `Batch`, whose step alone cannot recover preview quality.
If the field is absent, treat a step above one as coarse coverage. Never
promote a preview to an exact source or reuse it as an exact stamp.

`tx_begin` carries the key, grid binding, optional `expected` frame count
and the scope below. Every scope includes a positive half-open `covered_box`
in **view device pixels** ordered `[xmin,ymin,xmax,ymax]`, a physical
`layer = [layer,purpose]`, filter `group`, replacement target, and actual u32 `step`.
The filter group is independent of `tx_id`.

| Target | Replacement unit |
| --- | --- |
| `page` | Node, page, layer, group and selected `kinds` bits, across **all** split frames. Step 1. The box is a visibility and eviction hint only. Do not clip structure-local geometry. This operation cannot retire regional tiles. |
| `vectors` | Complete regional coverage from all contributing pages for this layer and group. Require full negotiated support, the explicit JSON integer `"kinds": 15` (0b1111) in `tx_begin`, and step 1. Missing, partial, extra or mistyped masks are protocol errors, including for zero-frame sets. Clip composition to the box. On commit retire **all** tile planes 0–8 there. |
| `tiles` | The box, layer, group and selected `plane_mask` bits at a positive step. Clear omitted planes within that mask on commit. A baseline replacement can take over regional display. A supplemental cross/vertex update leaves baseline planes and other groups intact. |

Within a tile transaction, rectangles on the same plane must be pairwise
disjoint. Adjacent edges are legal. On baseline refresh or step change clear
old optional planes 6–8 whose (revision, view, step) differs. Apply
`Begin::retire_mask` only in the committed box, layer and group. A
supplemental update must match its current baseline grid. The frontend
compositor verifies this against the installed baseline before publication.
The current W16 overlap check allows 8,388,608 pair comparisons per transaction
including rejected overlap attempts. Exhaustion returns `Reduce`. Discard the
attempt and retry with smaller disjoint boxes. This local work limit leaves
the wire format unchanged. Any `Reduce` while staging invalidates the whole
attempt, including frames accepted before a failed memory reservation.

For `vectors`, `tx_begin.retained_pages` optionally lists complete GPU-resident
contributions in strictly increasing (node, page) order. Each item carries
`node`, `page` and `segment_hash`. The receiver must verify residency, address,
filter, display policy and seam compatibility, and keep all four kinds pinned
through commit. Abort and request retransmission on a miss. Never retransmit
a retained page in the same set. These entries do not count as frames.
`Session::begin_json` rejects stale stamps, reused IDs and busy sessions
before reserving scratch or changing cache residency. Validate and stage the
retained list before accepting the IDs. Encode an unknown `expected` count as null.

Each frame envelope carries the full key, zero-based contiguous u64 sequence
and one LLDB v1 frame. The 56-byte LLDB header has no transaction ID. Use a
standalone transferable ArrayBuffer at offset zero where possible. Otherwise
align **each** LLDB start to eight bytes and keep padding outside its length.
SharedArrayBuffer is optional. Check LLDB lengths, revision, view, layer,
group, family, selected kind/plane and page address or tile bounds and step.
The producer checks page and ordinal membership against the sealed directory.
The consumer checks it again before a join. Do not reinterpret a tile as a pick.

`tx_commit` carries the key, final `count` and `complete`. Require true,
contiguous frames and agreement with both the received count and any announced
count. With no initial count the explicit end marker is mandatory too. A
complete zero-frame set with no retained pages clears just the selected
scope. With retained pages it installs exactly those contributions. Omission means empty
only at commit. A missing page or companion, failed decode, cancellation,
stale stamp, disconnected transport or incomplete set leaves the old region
untouched. Discard failed attempts as a unit. Staging consumes credit only on
success. A refused frame can be retried at the same sequence after credit
increases. The producer must never declare success after silently dropping a
frame. The compositor installs one complete `Batch` atomically, retaining its
predecessor until that point. It owns release of any independent GPU copies.

## 4. Record traversal and LLDB generation

The inventory lends verified segments and restored I-06 companion rows.
Walk the physical reference graph from a selected node. Use **actual**
subtree extents and page layer bounds in local dbu, including overhang,
never declared language boxes. Expand the root query for text and stroke
effects. Invert exact translations. Visit conservatively for unhandled
transforms, unknown bounds, unsafe absolute widths and uncullable pages.
Use an AREF's whole envelope and descend once without enumerating instances.
The inventory may certify subtree culling only after checking transformed
coverage, including array extrema and absolute widths. A missing segment,
page or companion produces a distinct event. Recover by address and verify
against the skeleton and directory before retrying. Never infer zero references
from absent companion data.

Skeleton visits and invalidations expose `segment_hash`. Identical segment
content permits reuse of structure-local GPU columns across revisions if
layer, filter, page, kind, display policy and seam provenance also match.
Rebind the current node and stamp. A hash alone proves neither the same
instance mapping nor unchanged electrical evidence or screen coverage.

For family 0 use I-06 §7.1 columns, exact u64 ordinals and structure-local
i32 dbu. Split on primitive boundaries. Text bytes are logical GDS strings,
possibly invalid UTF-8. Rectangle, triangle and edge rows can repeat an ordinal.
Directed edges keep filled material on the left in y-up coordinates, exterior
CCW and holes CW. Cancel reversed bridge edges within a boundary. Cancel
known split seams only within one element or with common Place or RenderPin
identity in this structure. Flatten, external and unknown runs never prove
cross-element seams. Test the complete ordinal interval of each contributing
event, including gaps in the supplied page set. Unrelated missing pages alone
do not imply missing seam context.
Supply neighboring split pages and default provenance as context. Missing
context can leave a visible split seam and is reported in `DecodeStats`.

An intact axis-aligned rectangle emits one Rect `(x0,y0,x1,y1)` with
`x0 <= x1` and `y0 <= y1` and no Edge. A rectangle with a suppressed side
uses triangles plus remaining edges. When recognizing a whole rectangle
count kind 0–2 rows by ordinal over all split frames in the same node, page,
layer and group. Repeated Rect ordinals must not produce implicit borders
for individual pieces. Request these kinds together when changing geometry.

Display tessellation leaves the exact record untouched. W03 supplies the
P5 outline (Manhattan miter reach at most √2 h, or one rational diagonal).
For representable mixed walks, bevel using flush strips and outer triangles
within radius h. Round caps use an inscribed display polygon, counted in
`round_caps_approximated`. Zero-area paths add no fill. Negative WIDTH
requires proof of unit effective magnification for this local vector copy.
Fractional or out-of-range output coordinates, irrational offsets and other
unsupported outlines return an explicit ordinal and reason. Request coverage
or defer instead of truncating, wrapping or publishing a partial outline.
None of these display approximations define language readback or exact picks.

## 5. Admission and pressure

`Usage` reports the byte limit B, resident kernel K, evaluator E, irreducible
serial minimum E_min (part of E), and external CPU and GPU workspace.
Use u64 logical charges on every host. Exclude live leases and L2 payloads
from the host snapshot. Reserve before reading or materializing. Hold a
single lease through all borrows of a shared buffer. Charge each concurrent
copy separately until released, including host transfer and GPU uploads.
Retained old display and staged replacement coexist during a switch.

* The host accounts for skeleton, inventory, provenance and decoded companion
  columns, including row metadata. Encoded read limits alone cannot bound them.
  `InputBytes` borrows a pinned input lease or an existing L2 pin from the
  same budget. A pin prevents eviction without duplicating the payload.
* W16 reserves decoded page space, traversal stack, path scratch, point and
  mesh storage, frame assembly, descriptor growth and queued transfers.
  LLDB lengths include the header and ordinal column. Publication reclassifies
  transfer leases as display leases. Dropping an unpublished transaction
  releases its charges. Host-side copies stay in W until explicitly freed.
* Every reservation reconciles I-06 `Level2::rebalance(Charges, spill)`.
  Unpinned L2 storage is reclaimed first. `Fits` allows the charged work.
  `Reduce` blocks admission while the current set cannot fit. Release unpinned
  offscreen batches, reduce concurrency or retry with a smaller set.
  `Admission::Bitmap` bypasses vector generation for this attempt. A bitmap
  needs its own reservations. Only `K + E_min > B` yields `SerialLimit`
  (deterministic evaluation `resource_abort`). Display pressure can defer a
  region without aborting evaluation. Native and wasm32 use the same rules
  with host-specific B.
* Credit bounds the total LLDB bytes in a staging transaction. Budget or credit
  reductions also apply at commit. Host queues outside staging count against
  the usage snapshot. W17 can keep encoded snapshots outside linear memory
  with host handles or a fast BlobStore. Do not count a transfer as a release
  until ownership has actually moved.

W16 exports `CoverageProvider`. W26 supplies coverage and L6 hosts assemble
it without an L5 dependency cycle. Success promises the complete selected
region including empty samples. `Session::render` can retry with increasing
candidate steps supplied by policy. A new request tries vectors again when
space returns. The protocol fixes no thresholds, sample schedule or algorithm.
The streamed JSON `Report` carries the key, box, layer, group, target, mask
where applicable, actual step, completion and reason. Reasons are `vector`,
`cache_bypass`, `memory`, `credit`, `precision`, `missing` and `unsupported`.
On deferral, target and step describe the last plan, `complete` is false
and there is no batch. The receiver keeps the previous representation.

## 6. Queries

The [Rust query API](../crates/laylark-view/src/query.rs) takes a ticket
containing revision, view, request and group. Query requests share the session
request counter. They have no transaction ID. One outstanding query may
coexist with a display transfer. A newer query supersedes the old one.
Cancel by ticket and acknowledge with `op = run:cancelled`. Drop outstanding
queries on viewport or revision change. Check the ticket again after any
asynchronous fetch, rerun or Worker handoff. Only an active ticket may publish.
An adapter uses the same immutable snapshot throughout a retry.

The host supplies a verified graph, its skeleton address, segment directory,
companion rows validated against that graph, and pinned or cached input
buffers. Preserve their leases and bind every source table to that revision.
Process synchronous calls in bounded work units. Discard provisional callback
output on error. Meter nodes, statements, placements, companion summaries,
source intervals and raw GDS records before processing them, even when a
summary is missing or a filter hides a parent. A capacity or work limit
requests reduction or deferral.
An unavailable operation cannot produce an authoritative empty result.

### 6.1 Picking

`op = pick` selects a root, **closed** root-dbu window, sorted unique list
of visible physical layer pairs, `mode` (level or through), positive result
`limit`, maximum path depth, work and geometry scratch limits. A point has
identical lower and upper coordinates. Resolve nonzero groups with the
view's trusted visibility predicate for each node, path and layer. Missing
filter definitions fail closed. Each layer visibility check during recovery
consumes one pick unit. A level pick returns local shapes and
immediate instance envelopes. A through pick descends to source elements.
An optional `stop_depth` (unsigned 32-bit JSON integer) stops either mode
at a displayed instance box. Zero selects only the root box with an empty
path. One selects local geometry and immediate child boxes. Omission or
null keeps the mode's usual traversal. Each stopped placement produces
at most one `inst` hit, on the first visible requested layer. The separate
`max_depth` safety limit still requests reduction if traversal exceeds it.

Certify boxes using verified segment directories and all physical references,
including companion pages. Reconstruct omitted W15 reference bounds from
the transformed child bounds and array lattice extremes. Certification
shares the query work budget and memoizes nodes only for that pick.

Use exact inverse translations, quarter turns, reflection and positive
relative REAL8 scale. Round the local query outward only for candidate
page selection. Transform array displacement in the parent frame using
both rational spans divided by their respective counts. Bisect index
rectangles against the origin window. Keep a bounded stack even for
32767 × 32767 arrays. Do not discard absolute widths on shrinking references.
When an envelope cannot be certified, visit conservatively within the work
budget or report the missing input or unsupported extent. Non-orthogonal
and absolute-angle or absolute-magnification transforms require an unavailable
answer in this version. Never silently substitute an identity transform.

Each `reply` includes `stage`, `task_id` (the decimal request ID), `hits`,
`truncated` and the first pending item, if any. A hit carries node, layer
list (one layer per candidate), path, ordinal or null, kind and optional
pending item. Each path hop carries owner, reference element ordinal, child,
place sequence, optional flatten copy, and kind SREF or AREF. Only AREF
includes zero-based `col` and `row`. Copy zero differs from null.

* `coarse` means some segment, page, external blob or companion must be
  recovered. Expose the best known instance path and candidate layer, with
  the explicit need. The host can fetch or recompute, verify and retry the
  same ticket. Retain a pending item even if the hit list was truncated
  or the unresolved parent is hidden. A hidden parent alone says nothing
  about the visibility of its descendants.
* `exact` means no unresolved dependencies. Kinds are `el` for ordinary
  geometry, `text` for an anchor, `box` for GDS BOX and `inst` for level
  selection. Use original boundary parity, closed contacts, exact path
  outlines, round-cap distances and P6 quadratic signs. Never hit-test
  LLDB triangles, approximated caps or bitmap pixels. Undefined source
  outlines are unavailable. Sort text first, then increasing root envelope
  area, physical path, node, ordinal, layer and kind. P6 uses its outward
  unit-dbu box only for ranking. Keep at most the requested number of hits.

### 6.2 Source queries

`op = source` accepts node, ordinal, requested tier and, for logical joins,
the cold occurrence or root submission and physical path. `default_origin`
can inspect a physical run and its negative contributors independently of
the optional identity map. For occurrence-sensitive results, use `resolve`
and `trace`. Require LLSK v3 and revision-bound identity and event tables.
W25 rejects v1 skeletons. Missing v2 semantic fields are unavailable.
Resolve calls by parent-relative ordinal and arguments by verified slots.
For copied references, follow the immediate donor and original ordinal
through resident or restored rows, including trial donors with no stored
geometry. Check copy and array coordinates. Never guess a DFS or legacy ID.

Rows use `status` ok, pending for an explicit recovery need, or unavailable
for a missing capability or undefined answer. A successful trace carries
kind place, pin, external or flatten, primary location, decimal place sequence,
generation-local stack of position IDs, cuts, and owner `gen:N`, `trial:k`
or `aborted:k`. A pin includes the render location and optional producer
pin name. External data includes logical path and original structure name.
Names use the I-05 byte-safe form `{"utf8":"..."}` or `{"bytes_hex":"..."}`.
An absent optional label is null. Complete-tier entries require the requested
occurrence and singleton element interval plus both verified segment and
default-provenance addresses. A static host may report rerun unavailable.

For 0.2 modules, join the record-local file ID to the I-06 source table
with `Sources::source_at`. Its `root/file` spelling includes the logical
root ID. Keep raw external file rows separate. Reject ambiguous paths.

`op = search` accepts a logical file path, half-open one-based line range
or zero-based byte range, offset, positive limit, tier and work allowance.
Bind producer statement numbers to positions before searching resident
statement sets. Retain executed nodes even without emitted shapes. Default
search adds coalesced ordinal intervals, placement sites, rendered pins,
negative contributors and copied donor sources. A cell definition match
also returns its roots and matching physical references, preserving arrays
as ranges. Follow references to enumerate instances lazily. Distinguish
`hit`, `empty_emitted`, `unexecuted` and `unavailable`. Return the next
decimal offset or null. Both tiers require complete execution and coordinate
evidence for a negative answer. A missing statement set or an executed
position without a requested byte offset yields `unavailable`. This includes
the synthetic entry. An explicit empty statement set is evidence. Charge all
candidate negative intervals before filtering, including expired ones.
Restart pagination after filling a missing tier.

### 6.3 Exact values

`op = exact` addresses a node and optionally a sealed ordinal. `Query::exact`
defaults to 1,000,000,000 work units. `exact_with_work` sets an explicit
allowance shared by record reads, dimension scans and W03 geometry calls.
Borrow exact local columns, raw properties, logical text bytes and transform fields only
while the verified page is live. Preserve rectangle orientation, contour
order, signed widths and original raw bytes. Boundary dimensions and area
use exact dbu and dbu². Check the winding rule of §6.2.3 before reporting
physical area. Mixed winding signs or magnitude above one make area
unavailable even when the signed sum vanishes. Raw coordinates and
`dimensions()` remain readable. Opposite keyhole bridges cancel, and a
valid zero-winding boundary has zero area. Encode exact scalar results with I-05 canonical
`text` or the complete `{num, den, text}` form. Retain producer-versioned
argument and annotation bytes. Require the producer schema before exposing
parameter values, logical geometry or non-dbu units. Never derive these
from a rendered shape or invent values for omitted annotations.

### 6.3.1 Retained recording JSON

The [shared adapter](../crates/laylark-serve/src/queries/mod.rs) runs
synchronously on the recording owner. Send one object per call to
`POST /control` or Wasm `ll_request`, with no binary attachment. For example,

```json
{"op":"pick","revision":"2","view":"1","request":"11","group":0,"root":1,"window":["20","30","20","30"],"layers":[[1,0]],"mode":"through","limit":8,"max_depth":32,"work":"1000000","path_scratch":"1048576"}
{"op":"source","revision":"2","view":"1","request":"12","group":0,"node":1,"ordinal":"0","tier":"default","root":0,"path":[]}
{"op":"search","revision":"2","view":"1","request":"13","group":0,"file":"workspace/main.lyk","lines":[5,7],"offset":"0","limit":16,"tier":"default"}
{"op":"exact","revision":"2","view":"1","request":"14","group":0,"node":1,"ordinal":"0"}
```

Each reply echoes `revision`, `view`, `request` and `group`. Use one increasing
request sequence across accepted queries and display begins. Supply both
stamp fields even after an invalidation. A stale stamp or reused ID fails
before acquisition (HTTP 409, ABI 5). A query never advances either stamp
field. Hosts reject nonzero groups until filters are installed. Rejected
controls leave the request sequence unchanged. A successful reply,
including a reduction, consumes its ID. The work budget includes one unit
per encoded skeleton, content index and companion index byte. Optional decimal
`work` defaults to and is capped at 1,000,000,000. A query reply fits in
64 KiB or the adapter discards it and returns `status: "unavailable"` with
`reason: "reduce"`. Reduce the requested page size on output pressure.
Missing dependencies can yield `status: "pending"` and a `pending` need.
Missing capabilities, unknown files or undefined answers are unavailable.

* Pick `root` is a **node ID**. The four window values are xmin, ymin,
  xmax, ymax. A limit above 1024 requests reduction before allocating hits.
  `path_scratch` is a decimal byte allowance. Use the §6.1
  stage and pending fields before interpreting any hits.
* Source `root` is a **zero-based submission index**. Supply it with a
  pick path, or supply `cold` (decimal or null for an import). Omitting
  both requires a unique verified occurrence. Success includes `status: "ok"`,
  owner, cold, ordinal, node and nullable definition. Resident adds
  `statements` with logical file and inclusive first/last statement IDs
  (u32 byte starts). Default adds `trace` rows with logical `source` and
  `render_source` plus the §6.2 `origin`. Complete also returns the verified
  singleton rerun in `complete` with placement arguments and loop bindings.
* Search accepts exactly one of `lines` (u32 pair) or `bytes` (decimal pair).
  Tier is resident or default. A page contains `status`, `hits`, `pending`
  and `next`. Kinds are executed, definition, root, placement and elements.
  Element ranges use decimal `first` and exclusive `end`. Placement arrays
  retain column and row counts. An unavailable page cannot certify absence.
* Exact success includes `status: "ok"`, node, `structure`, W15 v1 `args`,
  opaque byte-safe `annotation_bytes` and `element` (null for omitted or
  null ordinal). Local points are sealed i32 dbu pairs. Rectangles have
  min/max points and orientation. Dimensions and area use canonical exact
  strings in dbu and dbu², null when undefined. Raw elements retain their
  original GDS records. Byte-safe values use I-05 names.

### 6.4 Revision deltas

`op = delta` compares two ordered revisions of the same session. For a
new evaluation use `changes` before publication, then `Session::invalidate`
once with the entire ascending `changes: [{node, segment_hash}]` list, even
when empty. Reject repeated or unordered node IDs. Recompute and publish
`electrical` from fresh trusted inputs in that same event. Switch off Mark
Net and assertion controls immediately when evidence ceases to qualify.

The ABI 1 Worker handles `invalidate` as a snapshot release. It has no
replacement skeleton to publish. Its reply is exactly
`{"op":"invalidate","revision":"3","view":"1"}` for a release at revision
2 and view 1. Both counters are required decimal strings. The Worker
omits `changes` and `electrical`. It discards the previous recording,
leaves interactive electrical features disabled and publishes a fresh
inventory only through a subsequent `record` product. Consumers must
retire the previous revision even when the view counter stays unchanged.

The delta stream skips the synthetic entry. Return old and new segment
hashes, removal flag, new structure or null, and the lowest previous node
with the same verified hash as a reuse candidate. Report changes to name
or either frame even if the geometry is unchanged. A null hash never
proves equality. `structure_name` uses byte-safe encoding. `spatial_bounds`
is the conservative physical extent, empty or unknown. `declared_bbox`
is optional and `language_bounds` carries unavailable, empty, uncomputable
or known exact coordinates. Retain the full current skeleton for graph
changes. A segment delta does not replace the graph or prove filter,
placement or seam compatibility.

## 7. Freeze checklist

### Viewer integration status (0.2, V-A through V-C)

- [x] Native CLI session with explicit UI directory, one-use launch exchange,
  authenticated local files, revision polling and serialized control requests.
- [x] Worker and native viewers consume LLDB v1 with revision/view/request
  validation, staged commits, vector geometry and coverage planes. Picks,
  source, search and exact queries share the display request sequence.
- [x] Offline E.4.2 results are scoped to the recording. Native POST /check
  and Worker check/checkAll/checkWith run independently of interactive offers.
  The viewer keeps `OFFER.electrical.connectivity: false`, assertions and
  check_full false. No Mark Net queries or graph writeback are enabled.
- [x] Embedded sessions use only the Worker and an origin-bound parent
  channel. They have no native session or persistent storage adapter.

These items describe the frontend integration only. The independent protocol
review, storage and pixel-equivalence requirements below remain open.

### Protocol review

W16 accepts I-06 v1's binary layout for this slice. Record the grid and
one-style-pixel convention, interior-left edges and whole-element rectangle
rule in I-06 before joint sign-off. No LLDB byte changes are needed. The
actual-extent contract requires conservative fallback until W03 and the
producer can certify every transformed bound. W15 supplies placement identity.
For §9.2, a display ordinal addresses physical geometry only. A later source
join must bind (node, cold occurrence) through the identity map to the
correct export namespace, including trials. Bind nested slots at the call,
then resolve the owner's placement sequence, optional flatten copy and
immediate donor through the route table. No copy and copy zero are distinct.
An empty event emits no reference. Keep exact annotations and signed logical
layers separate from LLDB. A display visit never replays evaluator warnings.
Retain snapshots, slot bindings, dependency and read-back leases through
full-tier validation. Optional record data does not gate independent checking.

| Reviewer | Evidence required before status-only freeze |
| --- | --- |
| W09/W10 | Confirm coordinate and phase conventions, overlap rejection, masks, step changes, retained pages, zero-frame clears, grouped picks, namespace joins and both frames. The compositor must check supplemental planes against the installed baseline revision, view and step before commit. |
| W17/W20 with W09/W10 | Treat delta reuse as a structure-local candidate only. The host must verify snapshot, filter, placement and seam compatibility before retaining GPU buffers. |
| W17 | Confirm Worker control limits, stale response dropping, transfer alignment and ownership, JS/OPFS leases, cancellation and offline recovery. |
| W20 | Confirm the same control and query fixtures, revision binding, file lifetime and CLI-only service boundary. |
| W26 | Confirm acyclic provider assembly, absolute widths, directed seams, independent cross phases, disjoint tile coverage, halos, pressure and restoration. |
| Independent review | Check the [fixtures](../crates/laylark-view/tests) on native and WASI, including adverse input, unavailable data and exact hit cases. |

This remains a draft pending review. Real storage adapters and W26 pixel
equality are separate integration milestones.
