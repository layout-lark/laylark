# I-06 Evaluation record and display blocks

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W25, `laylark-record`, with W16 and W09/W10 |
| Users | W04 (GDS), W09/W10 (viewer), W15 (evaluation), W16 (queries/display), W17 (wasm), W20 (CLI view), W26 (rasterization) |
| Machine-readable part | [Rust codecs and types](../crates/laylark-record/src/lib.rs), with native/WASI fixtures |
| Freeze | Pending consumer review in §9. I-03 v1 bridge reviewed separately |

This draft specifies the interfaces for the [evaluation record design](../../docs/design/eval-record.md),
especially sections 2 and 4. This is the v1 review candidate for Laylark 0.1. W25 owns
the element codec and consumes complete GDS element records. W04 owns GDS library and structure
framing, record validation and GDS diagnostics. `laylark-gds` depends on `laylark-record`.

The Rust protocol below defines the required fields. W08 and the Python prototype
are frozen differential references. No prototype writer or migration backend is
required. W25 owns the binary storage and display envelopes. W15 supplies semantic
values, W16 queries them, W26 supplies coverage, and W09/W10 consume messages.
Sections 3–5 also describe producer obligations above the codecs. Opaque annotation
and argument payloads belong to the producer. Their presence cannot grant a capability.

## 1. Segment format

A sealed structure contributes one segment of elements, from the first element record through
the last `ENDEL`. W04 retains library and structure framing, including timestamps. The graph holds names and external `STRCLASS`. Element ordinals
are zero-based and retain sealing order. A split region contributes consecutive elements, and
flattened copies keep child order at the placement site. GDS output, pages and provenance share
these ordinals.

| Low bits of kind byte | Form | Payload in addition to the kind and layer index |
| --- | --- | --- |
| 0 | Rectangle | For an axis-aligned five-point `BOUNDARY`, four `i32` extrema and three bits for the first corner and winding in the kind byte |
| 1 | Polygon | For other eligible `BOUNDARY` elements, point count and ordered `(x, y)` pairs with the repeated closing point implied |
| 2 | Path | Point count, ordered centerline, signed `WIDTH`, `PATHTYPE`, and type 4's signed start and end extensions |
| 3 | `SREF` | Target name index, origin, `STRANS`, and any stored `MAG` and `ANGLE` as their original eight-byte `REAL8` fields |
| 4 | `AREF` | As for `SREF`, with the three native points and `COLROW` in place of the origin |
| 5 | Text | For a `TEXT` with default optional fields, anchor and logical string index |
| 6 | Raw | Length and original bytes from the element opener through `ENDEL` |
| 7 | External raw | Original byte length and 32-byte BLAKE3 address of the unchanged original bytes, stored separately |

`BOX`, `NODE`, and any element with attributes, `ELFLAGS` or `PLEX` take the raw form. For every
compact candidate, encode it as GDS and compare the result to the entire input element byte
for byte. A mismatch uses the raw form. This also preserves noncanonical record order,
explicit default records and unusual padding whenever the compact writer would change them.
Geometry equivalence is insufficient for this test.

The draft byte layout uses little-endian fixed-width fields and shortest-form unsigned LEB128
where a field is marked variable-length. Coordinates use signed `i32` dbu. The segment header
starts with a `u32` encoding version, equal to 1, followed by the element count, layer table,
target-name table, logical string table and page directory. Segment counts and byte offsets
use `u64`. The tables assign indices in first-use order of the encoded elements. Layer
entries are pairs of `u16` values, meaning layer number and element-specific type number.
Name and string entries are length-prefixed byte sequences. Each table and the page directory
start with a `u64` entry count.

Each page starts with four `u32` fields (row count, kind-specific field bytes, coordinate pair
count and raw byte count) and a flags byte. Columns follow in this order: kind (`u8`), layer
index, kind-specific fields, coordinate pairs, then raw bytes. Within each column, payloads
are consumed in element order. The layer column uses `u16` by default. Flag bit 0 widens the
whole page's layer column to `u32` when a row uses an index above 65,535. Earlier pages whose
indices fit in `u16` keep their narrow columns. Both raw forms use kind-byte bit 3 to indicate
that the layer slot is meaningful. Rectangle orientation uses bits 3–5. The counts for
polygon and path points, table indices for text and names, and raw lengths use unsigned LEB128.
The reader decodes coordinates once into aligned integers and lends slices to element readers.
View-only exact geometry follows §3.2 outside the segment codec and has no GDS export.

Pages are consecutive, at most 256 KiB (262,144 encoded bytes, including page-local metadata).
Pack rows in order until adding a row would exceed the page limit, then seal the page. If an
inline raw row would exceed the limit even in an empty page, store the original bytes as an
external raw blob and put its length and address in the row. This address is part of the
hashed page bytes, so any change to the blob changes the segment address. An empty segment
has no pages. A directory entry gives the first element
ordinal, element count, byte offset relative to the first page, encoded byte length, page hash,
a one-byte uncullable flag and per-layer bounds. The bounds entries are ordered by layer and store the pair, absolute-width
flag and four `i64` extrema. A page hash is the 32-byte BLAKE3 digest of the exact encoded page bytes.
The segment hash is BLAKE3 of the canonical segment header followed by the page hashes in page
order. In that input the header includes the version, tables and directory fields other than
the page hashes. The ordered hash vector contributes once, and the segment hash itself is
external to its input. Each directory row stores three `u64` fields, a `u32`
length, the flag (0 or 1), a `u64` layer count and 37 bytes per bound before the
separate hash vector. Names and strings have unsigned LEB128 byte lengths.
Reference fields store the name index, then AREF counts if present (two `u16`),
`u16` transform flags, a presence byte (bit 0 MAG, bit 1 ANGLE) and the present
REAL8 values in original GDS byte order. No machine-sized value, struct padding or native byte order enters it.

### Page bounds

Page bounds are conservative, integer, local-coordinate boxes for viewport culling. They
cover this page's own geometry, classified by layer and element-specific type. `BOUNDARY`
and `BOX` use vertex extrema. `TEXT` and `NODE` use point extrema, so text culling that
accounts for glyph extents also needs a display margin. Raw elements use the same rules.
An unavailable bound keeps the affected page eligible for fetching. References are culled
using placements and child bounds under §3. The language's structure bounds in
[spec 8.5](../../docs/spec/08-placement.md) are computed independently.

For `PATH`, let `h = |WIDTH| / 2` exactly. Omitted fields take their GDS defaults.

| `PATHTYPE` | Endpoint rule | Term to allow for the cap |
| --- | --- | --- |
| 0 | Flush endpoints, zero longitudinal extension | `h` |
| 1 | Round cap of radius `h` centered on each endpoint | `h` |
| 2 | Square cap extends `h` along the tangent at each end | At most `2h` |
| 4 | The tangent extensions are the signed `BGNEXTN` and `ENDEXTN` values | `h + max(abs(BGNEXTN), abs(ENDEXTN))` |

Expand the centerline box on all four sides by
`ceil(max(|WIDTH|, h + max(|BGNEXTN|, |ENDEXTN|)))`, with the explicit extension terms
set to zero for types 0, 1 and 2. For those types `|WIDTH| = 2h` already bounds the caps
and joins. W16 must bevel corners or cap miter reach at **at most twice the half-width**,
measured from the centerline vertex. Compute extrema and expansion in `i64` or wider so
`i32::MIN`, odd widths and expansion beyond the GDS coordinate range remain conservative.
Negative `WIDTH` means absolute width. Mark affected layers in the page directory so a
reader can account for the unscaled stroke under shrinking references or skip that cull
without inspecting the page first. Apply the same precaution to hierarchical bounds when
that hint is unavailable. Transformed bounds also round outward.

**Memory and parallelism.** Sealed pages and headers live at cache levels 2 and 3. A rectangle
is about 19 bytes in a narrow page, a compact polygon about `5 + 8n` bytes for `n` stored
vertices, and a raw element uses its GDS length plus index overhead. The directory costs
tens of bytes per page plus sparse layer bounds (37 bytes per entry). Independent
page hashes and reads can run in parallel. Page packing, table indices and hash order follow
element order.

## 2. Segment API

| Rust surface | Contract |
| --- | --- |
| `Hash([u8; 32])` | BLAKE3 content address, with raw bytes exposed independent of pointer width |
| `SegmentBuilder::push_gds_element(bytes)` | Append one validated element from W04 with the round-trip check in §1 |
| `SegmentBuilder::begin_gds_element(store)` | Start one element. `ElementAppender::push_chunk(bytes)` accepts records or arbitrary byte chunks. `finish()` requires the complete stream through `ENDEL` |
| `SegmentBuilder::push_compact(element)` | Append a typed element from W15 and use its canonical GDS form |
| `SegmentBuilder::finish()` | Seal the current page and return the immutable segment header and address. The caller chooses where sealed pages are held |
| `Segment::directory()`, `Segment::open_page(index, bytes)` | Find an ordinal or a viewport's candidate pages, validate page length and hash, and return an immutable page |
| `Page::elements()`, `ElementView` | Borrow kind, ordinal, layer, coordinates, original inline records, or the external raw address |
| `ElementView::write_gds(sink, get_blob)` | Write one element to the caller's byte sink and verify the external blob when this row requires one |
| `ElementView::write_gds_stream(sink, store)` | Read an external element from an immutable blob snapshot, verify its `u64` length and BLAKE3 address, then write the same snapshot in bounded chunks |

The builder accepts a callback for sealed pages and slice-based external blobs. With the
streamed entry point, it retains at most a 256 KiB prefix, one GDS record under 64 KiB,
and the fixed set of fields needed for layer and bounds. It hashes input incrementally
and stages oversized bytes through `BlobStore` (§6). The raw row's length and address
enter the segment only after `ENDEL` and a successful complete blob commit. Dropping an
appender or failing validation discards its stage. The GDS reader still validates the
record semantics through I-03. W04 supplies the structure framing on export. The export
reader checks exact length and EOF as part of a BLAKE3 prepass and then copies the same
snapshot to the sink using at most 64 KiB of scratch. A failed integrity check leaves
the sink untouched. The caller stages larger output when it must also handle write
failures atomically.

**Memory and parallelism.** Decoded pages and segment headers can be shared as immutable
`Arc`-backed data. Element views borrow from a page. Page reads, validation and decoding can
proceed independently once the header is available. Each builder receives one structure's
elements in order. Independent structures can be built concurrently by their caller.

## 3. Generation graph and skeleton

A dense `NodeId` identifies a stored result within one record. Equal cache keys (spec 5.4.2)
share a node. A noncacheable call has its own node and no key. The entry is a synthetic root
holding the ordered calls and the committed output roots. Cache keys identify reusable nodes
across records. Logical generations remain individual calls, including trial calls with no
placement.

Submit a generated output with `GraphBuilder::commit_root_call` and its zero-based
entry call ordinal. `Graph::roots()` gives the nodes in submission order and
`root_calls()` preserves their provenance. `root_generation(i)` resolves the cold
preorder generation of output i. A node-only `commit_root` is for direct structures
without an entry call (including external GDS) or a unique entry call. Ambiguous
submissions and duplicate calls are invalid at finish. W15 diagnoses repeated
submission of the same logical generation as E5-6, never by comparing node IDs.
New graphs write `LLSK\x03`. As in v2, each root node varint is followed by a
varint for its call ordinal plus one, or zero for a direct structure. Version 1
does not encode this distinction. LLRC, the segment codec and I-03 remain at v1. The container validates framing separately from `Sidecar::load_graph`.

| Node fields | Location |
| --- | --- |
| Dense ID, cache-key digest, cell identity, structure name as bytes, optional external GDS identity (`STRCLASS`, source digest and original name), and segment address | Skeleton columns. Cell table interns logical source root, module, definition, source location and `cell_lines` |
| Exact argument snapshot | Up to 256 encoded bytes inline. Larger snapshots use a content-addressed blob with hash and byte count in the node. Structure slots require the occurrence bindings below. Netlist views need their fingerprints and recoverable inputs for replay |
| Conservative subtree extent and physical layer bitset indexed by the record's layer table | Skeleton. Per-layer boxes come from page directories or an evictable subtree summary. Language bounds are independent |
| `NodeSemantics`, own and subtree assertion counts | Resident v3 columns. Exact language frame, ordered declarations and `check_flatten` are independent of the physical extent. Detailed assertion bodies are evictable |
| Counts by element kind, flattened counts, logical subtree size and deterministic work counts | Skeleton, with `u64` for expanded counts. Runtime timing and peak-memory observations are application data outside the canonical record bytes |
| Evaluation and residency states, executed-statement set ID, dependency-set ID | Skeleton. Distinguish completed, partial with diagnostics, resource-aborted, running and pending states, and track residency of each evictable part |
| Pins, anchors, nets and devices, assertions, waivers and warnings | Per-node annotations, evictable with segment data |

The graph has four edge kinds.

| Edge | Data |
| --- | --- |
| Call | Parent or entry, child, call location, explicit naming and evaluation order. Consecutive calls with the same child and call metadata form a counted run |
| Placement | Parent, child, element ordinal for a reference or an element interval for a flattened copy, exact transform, location, `place_seq`, and the originating call ordinal, argument, external source or copied-reference discriminator. Keep native `AREF` points, counts and exact steps without enumerating the array |
| Read-back | Parent, node read, and what was read (bounds, pins, anchors, selected layers or flattening). This includes reads through arguments and identifies data to pin before rerun |
| Source dependency | Node to interned set of logical paths and content digests for reachable source and bound technology, the prelude version, and external inputs actually read |

A placement continues to name its original child node after GDS same-name merging.
`GraphBuilder` receives conservative reference bounds in the parent's coordinates.
It unions these with local bounds and propagates the referenced nodes' layer bitsets.
An unknown bound keeps traversal eligible. The evaluator supplies the transformed bounds,
including exact array coverage and absolute-width handling.

A node with more than a configurable number of reference placements (default 4096) keeps
only reference-page bounds and counts in the skeleton. Its detailed reference placements
move into an evictable companion keyed by node and page, separate from the immutable page
bytes. This retains the original child, the call occurrence and the placement's source
metadata even when identical GDS pages are shared. Flattened-placement records remain in
the skeleton. The builder returns the companion and large argument blobs for the caller to
store, and the static reader validates and retrieves them under §5.1.

**Logical numbering.** For each node, `S = 1 + sum(run_count * S(child))`, with checked
`u64` arithmetic and prefix sums of those run contributions. Start the synthetic entry at
internal cold index 0. Given a parent logical number `p`, a run whose preceding runs contribute `P`,
and its zero-based repetition `j`, the child index is `p + 1 + P + j * S(child)`. A
placement path follows each edge's originating call occurrence when one exists. Thus a
cached subtree receives the same numbered range it would have received when evaluated
cold. Completion order has no effect on the numbering.

**Resident semantics (LLSK v3).** Following all evaluation and residency
rows and before the cell table, write one semantic row per node including
the synthetic entry. Use shortest unsigned varints except for the two byte
tags. The [semantic codec](../crates/laylark-record/src/graph/semantics.rs)
uses this order:

1. One language-bounds byte: 0 unavailable (including an incomplete producer),
   1 empty, 2 uncomputable (§8.5, E8-9), 3 known followed by an exact Box.
   This is the final GRID-rounded frame, independent of the spatial extent.
2. Declaration count followed by (position ID, raw Box) pairs in execution
   order. Each Box has four scalars in xmin, ymin, xmax, ymax order in language
   units. Encode each scalar as three length-prefixed UTF-8 strings in I-05
   num, den, text order. Preserve repeated sites. The last declaration wins.
   Its rounded result is `declared_bbox`; with no declaration that field is
   null even when implicit language bounds are known. The decoder checks
   containment of the last declaration. The producer must perform exact
   outward rounding to GRID.
3. One strict boolean byte for `check_flatten`, then local and subtree
   assertion counts. Imports have no local assertions, explicit declarations
   or free expansion flag. Entry has default local metadata.

Count assertions along **placement** edges. Start with locally registered
assertions, then add the target subtree once per SREF and columns × rows times
per AREF, with checked u64 arithmetic. Do not count call runs, discarded trial
calls or a flatten donor as placed instances. A copied reference contributes
through its actual target. The synthetic entry sums the submitted roots once
per submission. Every v3 reference-page summary appends the page's weighted
assertion contribution after its extent. The reader checks aggregate counts
on load and verifies each contribution again on companion recovery. This
provides skip counts without reading evicted annotations or expanding arrays.

The resident cost includes every declaration's position and original exact
Box. This refines the design's last-box-plus-sites estimate to preserve the
full redefinition history without fetching warning blobs. Earlier boxes do
not affect the final frame. The call graph work column remains independent
of these placement counts.

### 3.1 Occurrences, snapshots and export

Within one evaluation identify a generated value by **(node, cold occurrence)**.
Resolve each call ordinal relative to its parent occurrence, including repetitions
inside a run. Validate the node at every hop from entry. A cold index alone does
not authenticate its owner. Reusing a structure value preserves its occurrence.
Repeated calls can share storage while contributing distinct occurrences. Keep
import instance and original structure identity for external values without a call.

For each structure-valued leaf in the bound snapshot, record a formal slot plus
an ordered nested path (sequence index, mapping entry and key/value side, or set
iteration index as applicable). Preserve aliases. Bind the slot at the **call**
to a validated producer occurrence or import, following forwarded slots to their
source. Resolve argument placements, reads and flattened copies through this
binding in the consuming occurrence. A direct call origin instead uses its local
ordinal. A dangling slot, cycle, inconsistent node or ambiguous origin invalidates
the join. Never choose the first matching child. `PlacementOrigin::Argument` identifies the origin kind. Join the
slot and producer through the kind-11 table (§5.1) or report the precise
origin unavailable. Store relative recipes for repeated subtrees,
rebasing at each call. Split runs or carry per-occurrence overrides when bindings differ.

Keep three separate inputs:

* **H2 naming** uses the language's `arg_hash()` domain after binding and promotion.
  Preserve runtime numeric kind and recursive container tags. Untyped 1 and 1.0
  differ, while both arrive as num at a num formal. Only eligible direct list/dict
  literals and comprehensions receive contextual tags. Existing values and star
  expansions retain theirs. Typed sets require explicit construction.
* **Replay** retains the complete frozen value graph, ordered entries, first
  representative key types, exact values, original construction fields, class
  identities, slot bindings and netlist inputs. A name digest cannot restore it.
* **Reuse** requires the full §5.4.2 key including structure generation identities,
  source and technology closure, effective versions, configuration, naming inputs
  and actual external reads. Distinct producers of the same node must not alias
  in a consumer key. Revalidate dependencies and identity across evaluations or
  bypass reuse. A local integer, segment hash or H2 match cannot establish a hit.

Use an explicit, versioned crosswalk per evaluation. The Rust export uses the following namespaces. Historical IDs are an optional explicit join.

| Namespace | Resolution |
| --- | --- |
| Internal cold | `child_generation` and `root_generation` as above. Entry is synthetic and never exported as a generated value |
| `root:i` | Zero-based submission order. Map to the submitted occurrence and its exported ID. Direct imports need no invented cold call |
| Evidence `gen:i` | Zero-based first visit in depth-first root order, following sealed SREF/AREF elements in order before name merging. Visit each logical value once, retaining every instance path. Array members share a target |
| Trial | Each completed generated occurrence outside that closure, including flatten-only donors. Retain skipped declaration counts. `trial:k` uses the original one-based logical seal serial, including reachable calls in the count |
| Aborted | `aborted:k` identifies an unsealed occurrence in the evaluation trace, with no seal serial or exported master |
| Legacy viewer | Generated `gen:k` uses that seal serial even when the same spelling identifies a different evidence row. Qualify IDs by producer/schema and evaluation. Join through the occurrence, retaining merged aliases and external sources |

Replay seal events in logical execution order on hits. Do not derive serials
from worker completion or renumber just the trials. A flattened donor contributes
no reachability edge, but copied references in the parent do. Missing companions
make that traversal incomplete: defer classification, never mark unseen calls as
trials. Keep the crosswalk lazy or stream it in export order. Its expanded cost
is proportional to reported occurrences, independent of array multiplicity.

[`draft_identity.rs`](../crates/laylark-record/tests/draft_identity.rs) exercises
two same-node calls, a nested donor and a root already reached through an argument.

### 3.2 Language geometry and physical coverage

Keep these domains separate through cache eviction, display and evidence export:

| Domain | Required data and use |
| --- | --- |
| Structure metadata | Optional exact declared Box and source, plus resolved §8.5 language bounds (Box, empty or unavailable with reason). In an active cell each valid positive-area Box passed to `set_bbox` replaces the previous declaration and returns None. Preserve every declaration site. Use the last valid declaration, otherwise the implicit rule. Round minima down and maxima up to GRID after exact evaluation in the requested frame |
| Spatial coverage | Actual retained geometry, with per-page bounds and conservative transformed child extents including overhang, arrays and absolute widths. Unknown means visit. Never cull, clip, or prove electrical isolation with the declared box. A flattened parent gets the copies and no inherited declaration |
| Logical layers | Preserve signed layer and purpose identities, polarity, retained check-only shapes and their provenance outside physical dictionaries. Layer number −1 is available for special non-output layers. No reserved boundary semantics or implicit emission. A physical outline needs an explicit ordinary placement. GDS `BOUNDARY` remains an element kind |

For example, a declared x interval [−1/3, 5/3] at GRID 1 resolves to [−1, 2].
An actual rail extending to 4 must remain findable at 3. A check-only shape on
(−1, 0) can exist without a single GDS element or page.

For exact view payloads use a separate producer-versioned, length-delimited annotation
with explicit local frame, unit (including exact dbu conversion), kind, ordered
points, contour breaks and transform fields. Each scalar uses I-05 E.1 exact
JSON (§5), including origins, widths, signed extensions, magnification, angles and
array steps when present. Preserve the original transform for an unevaluated
non-orthogonal path. Never approximate its transformed points as exact.
Apply byte, number-bit and point-count budgets before allocation. A missing
decoder disables that capability. Quantize only display copies. Preserve native
GDS REAL8 and AREF triples in §1 independently. `PlacementTransform::Exact` is
currently opaque flatten data, not a reference or an agreed view codec.
Index exact blocks by logical owner and range, charge their bytes to level 2,
and decode independent blocks in parallel within the budget.

W15 builds the graph with ordered call, placement, read-back and dependency events and
attaches sealed segment addresses and executed-statement IDs to nodes. W16 reads the
immutable graph for coarse traversal, generation lookup and source queries. W04 consumes
each output node's structure metadata and segment. The graph supports the resident columns
and companion encoders. Loading them from the sidecar belongs to the sidecar implementation.

**Memory and parallelism.** Before the v3 additions the skeleton used roughly 130 fixed bytes
per node plus small arguments, around 40 bytes per ordinary placement (16 more for an array)
and 16 per call run. The v3 wire adds at least five bytes per node, the actual
exact fields and declaration history, and one varint per spilled reference
page. Charge decoded semantic rows and their backing storage separately from
these wire estimates. Interned tables and display configuration account for roughly 4 KiB
per record before source-specific growth. ER0 estimated about 0.5 KiB per distinct generation
after removing per-layer bounds. Large blobs and annotations can spill. Workers can build
independent results and commit in logical order, sharing a single immutable result per key.

## 4. Source provenance

| Tier | Encoding and location | Size and concurrency |
| --- | --- | --- |
| Resident | Per file, encode ranges of executed statement IDs with unsigned varints. The syntax tree assigns IDs in source order. Include ordinary calls made within the generation and count a child cell's body in that child's set. Intern identical cross-file sets and put their IDs in nodes | Typically a few dozen bytes per execution set plus about 0.5 KiB fixed per record in ER0. Generations collect sets independently before canonical interning |
| Default | Per-node runs in element order, stored as an evictable block. Each run holds kind, first element ordinal, first `place_seq`, stride between rounds, round count and ordered items. Each item holds the source position ID, generation-local stack ID and element count. Integers use varints | About 8–20 bytes per run plus item data. ER0's open-process corpus used about 2.5–4% of geometry bytes, with a synthetic worst case of about 4 bytes per element plus the position table. Runs are built per node |
| On demand | Rerun a node for a requested element or `place_seq` interval to recover loop values, actual placement arguments and expression traces. Cache the response by node and interval at the same tier as pages | Zero precomputed payload. Size scales with the request. Independent reruns may run in parallel subject to pinned read-back inputs and the memory budget |

The source, resident, default and complete codecs each provide `encode` and
`decode`. A default decoder takes the expected physical element count. It
derives the first ordinal by prefix sum and checks repeated strides and cuts
without expanding rounds. A complete answer requires the requested node,
nonempty interval and both original addresses. Verify the enclosing occurrence
before joining a cached relative answer. Source IDs refer to this record's
position and stack tables, never to the loader's filesystem.

The default run kind distinguishes placement, pin rendering, external GDS and flattened
copies. A flat run refers to the child node and first child element so a query can follow
the original source, with the parent placement preserved. An external node can use a
single run pointing to the `gds_file()` location, source file and original structure name.
A sparse interval table adds the negative placements that actually cut an element.
Keep position IDs in a shared table sorted by logical file and source position, and intern
in-generation call stacks by content. The graph supplies the stack across generations.

W15 supplies a placement origin, stack, `place_seq`, and the finalized count of
elements it contributed. The builder combines repeating item patterns with a constant
stride and uses lookahead of at most two eight-item rounds. `place_seq` starts at zero
within a generation (spec 8.2.5) and counts even placements that produce no emitted
elements. Consecutive items use their ordinal within the round as the implicit delta.
A run with gaps records each delta from that round's first `place_seq`. An unknown
sequence can be recorded explicitly. The placement and renderer positions for a pin
can both participate in source queries.

### 4.1 Logical events and copied references

Retain a generation-local event even for a known empty physical interval
`[first, first)` at any insertion point through the segment end. Examples are
special-layer placements, fully removed shapes and empty flatten operations.
Several events can share that insertion point. No dummy element, page or
positive-length source run is allocated. Distinguish unknown coverage from zero.
W11 supplies the final interval after sealing. Write a kind-11 event route
for each known empty placement interval, including a cell with no pages.
For an empty copy whose donor has no physical element, preserve logical
ownership in the versioned annotation instead. W15 annotation v1 records
`empty_events` and `empty_copies` with the parent sequence, copy index,
insertion offset and available donor sequence and copy index. Never
invent a kind-11 `donor_element` for such a copy. Leave a
zero-count `Flatten` out of the physical graph. Retain the position, stack
and signed layer in the logical annotations even when no default run exists.
Metadata declarations do not consume a placement sequence. Validate checked
round-base + item-delta arithmetic, retaining gaps across empty events.

One flatten event consumes one parent `place_seq`. Preserve its source occurrence
or slot, transform and ordered copy table. Each copy has the zero-based
`flatten_copy` assigned at copying, donor element/source, final parent interval(s)
and, for a copied reference, its original target occurrence and binding. Preserve
nested routes hop by hop. Splitting or deleting earlier geometry never renumbers
copies. For instance paths add this discriminator to the ordinary sequence and
array column/row when present. Absent and copy zero differ. Walk copied references
in parent element order even if the donor's own segment is omitted. Count their
physical coverage once. For inverse source queries retain both parent and donor
sites, including events with no physical hit.

A copied SREF or AREF has its own reference row in parent element order.
In v3 the placement origin tag 3 carries a varint copy ordinal and requires
a parent `place_seq`. Tags 0–2 retain local call, argument and import semantics.
A `Flatten` range by itself is a source link. For a copied reference follow
kind 11 to the immediate donor occurrence and donor element, then resolve
the donor's original reference binding. If a trial segment is omitted, keep
the necessary donor reference rows resident or retain a verifiable companion
and its segment header. Missing donor data makes the join unavailable.
[The traversal fixture](../crates/laylark-record/tests/draft_identity.rs)
restores spilled parent rows and visits a copied target with no donor segment.

### 4.2 Replay and diagnostic ownership

Record a generation-local ordered stream of local warning events and child-call
markers, or its equivalent lossless expansion. A marker identifies a relative
call ordinal, including the repetition. A cache hit substitutes the complete
logical subtree at that exact point, once. A cold caller that already consumed
a child's stream must not append it again. Reads, placements, copied instances
and export walks never replay warnings. Keep module and entry events in the
outer stream. Speculative execution and provenance reruns publish no new events.

Keep code, phase, exact payload, original source spans and relative owner until
sealing and the §3.1 join. Preserve `warning:int-from-num` and, from the second
valid declaration onward, one `warning:bbox-redefined` per declaration, retaining
the immediately preceding and current sites (`previous_loc`, `loc`) and
raw, unrounded `previous_bbox` and `new_bbox` as exact
`[[xmin, ymin], [xmax, ymax]]` arrays. Three declarations yield 1→2 then 2→3.
Illegal declarations are errors and produce no redefinition event. Use null generation
and name for an unsealed owner or a phase without a generated value. Include
trials. Store streams with immutable annotations, charge per local event and
marker, and merge workers by logical order. Missing replay data defeats a hit.

Complete queries need the §3.1 input snapshot, bound slot environment, dependency
and read-back leases, source identity, execution settings and requested logical
interval. Validate recovered inputs and both result addresses before publishing
a trace. Key occurrence-sensitive answers by evaluation and occurrence as well
as interval, or bind a verified relative trace on read.

1. **Element to source.** Given a node and element ordinal or interval, return position,
   generation-local stack, and `place_seq`, following flatten links as needed and
   reporting any negative contributors. If a caller supplies a placement path, it can
   also obtain the logical generation stack. A missing tier is distinct from no source.
2. **Source to elements.** Given a logical file and a half-open line or byte span, find
   candidate nodes via the resident statements. Seek the covered position-table range
   with lower and upper searches, then find the matching node and element intervals in
   loaded default runs, together with placements whose positions match. Return the
   executed nodes even when no elements were emitted and distinguish unexecuted source
   from unavailable default data.

Rerun is a caller capability. The complete tier accepts loop bindings, actual argument
bytes and optional expression traces from the evaluator after verifying both the
original segment and default-provenance addresses. The result identifies the requested
node and element interval. A static reader can serve stored source data and report
that rerun is unavailable. Bytes and line/column coordinates follow
[I-00](I-00-diagnostics.md). The record keeps a sorted byte-offset index for positions
that have an offset.

### 4.3 Producer handoff to W11 and W15

* **W11 sealing.** Publish only after a successful freeze. Map each placement
  to its final half-open ranges, including §4.1 empty events. Keep
  `special_layer_shapes` with signed logical (L, D), owner, event identity
  and retained geometry in the versioned annotation payload. Persist its
  digest in the node's `annotations` column and its bytes in the content
  index's packed-blob table (kind 5) for static retrieval. No unsigned layer
  cast or synthetic physical row is allowed. Per-layer area envelopes and
  opaque geometry are likewise annotation inputs, independent of page bounds.
* **Occurrence join.** W11 and W15 supply resident §3 metadata and the
  lexical cell identity. Use the node and cold occurrence plus kinds 10–11
  for recursive source attribution, effective bindings, copy routes and
  per-occurrence overrides. Store occurrence-dependent annotation rows keyed
  by that occurrence within the versioned payload. Shared node data is valid
  only for invariant fields. Carry complete §17.5 evidence separately (§5.2).
* **W15 call and work accounting.** Assign a zero-based local call ordinal
  before deduplication, including cached and trial calls. Bind structure slots
  as specified in §5.1. W15 owns the versioned frozen argument and warning
  payloads. Check their versions before replay. `own_work` excludes child
  calls. `subtree_work` adds each child cost times its run count. On a hit
  charge the cold subtree exactly once and replay §4.2 events in order.
  Never charge array multiplicity or placement count as evaluation calls.
  If a limit could interrupt the subtree, preserve the cold stopping site
  by replaying the step trace or evaluating cold.
* **Storage ownership.** W15 reserves transient builder, active argument,
  layout scratch and uncommitted stage bytes in E and supplies the serial
  minimum. The host owns staging, atomic commit and rollback. Transfer
  charges to K for resident columns, C for admitted payloads or the separate
  level-3 quota on publication. Release failed stages and superseded leases.
  The shared budget counts overlapping copies until released. W25 performs
  L2 admission and reports pressure to W16. Hosts charge their buffers too.

## 5. Sidecar and static export

`laylark-record/1` binds a sidecar to one byte-exact GDS stream. The export caller supplies
its MD5 as `[u8; 16]`, including when the stream is emitted in chunks. The open caller
supplies the digest of the stream it expects to bind. A known mismatch invalidates the
binding. Static readers can verify accepted chunks against the sidecar manifest without
fetching the full stream. Whole-stream MD5 verification requires the whole stream.

Container, with little-endian binary integers:

```text
"LLRC" | u32 container_version (= 1) | u32 JSON byte length | UTF-8 JSON
       | zero padding to 8-byte boundary
       | u32 block_count | u32 reserved (= 0) | block descriptors | block payloads
```

A descriptor is `u32 kind, u32 flags, u64 offset, u64 length` (24 bytes). Offsets are
absolute from the beginning of the sidecar. The payloads follow the table in descriptor
order with no gaps. Flag bit 0 marks optional blocks. The required skeleton (`1`) comes
first. Other block kinds are content index (`2`), per-node default provenance (`3`),
source text (`4`), segment pack (`5`), source tables (`6`), resident provenance (`7`)
placement companion (`8`), companion index (`9`), identity map (`10`) and event
routes (`11`). Kinds 1, 2, 6, 7, 9, 10 and 11 are singletons across the
record, including optional descriptors. Writers and readers reject duplicates.
An unfamiliar optional block can be skipped by length.
An unfamiliar required block produces a version error. Incompatible changes raise the
container major version. Segment encoding has its own version.

Content index version 1 starts with `u32 version`, followed by four sorted tables with
`u32` row counts. The GDS table has `u32 node, [u8; 32] segment, u64 BGNSTR, u32 page_count`
and one `(u64 start, u64 end)` per page. The next two tables map `u32 node` and `u32 file`
to `u32` block ordinals for provenance and source text. The last maps `[u8; 32] hash`
to `u32 block, u64 offset_within_block, u64 length` in a segment pack. It provides the
headers for GDS-backed segments and any included payloads with no GDS representative.
Trial segments are omitted by default. Keep their logical rows and any routes
needed to understand reachable copies independently. `Sidecar` opens descriptors with a metadata byte limit.
It exposes skeleton and provenance payloads as bounded byte readers or slices of data
for the caller to decode in their respective formats.

| JSON header fields | Contents |
| --- | --- |
| `schema`, `schema_version` | `"laylark-record/1"`, `"0.1"` under Appendix E.1. Binary versioning is independent |
| `gds_md5`, `gds_length` | Whole-stream MD5 and byte count. JSON byte counts and offsets use decimal strings for exact 64-bit interchange |
| `entry`, `libname`, `dbu`, `grid`, `dbu_um` | Entry, original library name and exact unit values |
| `evaluation`, `layers`, `technology`, `sources` | Mode, relaxed configuration, status and limits. Layer IDs, names and grouping. Bound technology and tool configuration. Source logical paths and MD5 values |
| `gds_parts` | Optional static GDS chunk size and ordered manifest of BLAKE3 addresses of raw chunk bytes |
| `extensions` | Optional object with tool-specific data under tool-name keys |

The [Appendix E.1](../../docs/spec/appendix-e-delivery.md) encoding applies to header values.
Encode exact rationals as `{"num":"…","den":"…","text":"…"}`, with reduced decimal
integer strings, a positive denominator and the canonical spelling from spec 2.3.2.
Writers emit the three members in that order. Readers accept any order and require
exactly these three string members.
Write `gds_md5` and source MD5s as 32 lowercase hexadecimal characters. BLAKE3 entries
are content addresses and use 64 lowercase hexadecimal characters in JSON, with BLAKE3
identified by their field. Encode raw GDS names and strings as an object with exactly one
of `bytes_hex` (lowercase hex for any logical bytes, including embedded NUL) or `utf8`
(valid UTF-8 without NUL). The value is the logical bytes before GDS record padding.
The header uses [I-05](I-05-evidence.md) for exact numbers and logical bytes. The caller
supplies the digest. Default scalar budgets use the serialized header's byte length for
each field and four times that length for each exact term in bits. The container checks
its metadata byte budget before decoding. `Header::decode_with_limits` accepts tighter
scalar budgets. Readers ignore unknown top-level header fields.
Four fields are required for every bound header: `schema`, `schema_version`,
`gds_md5`, `gds_length`. Reject the superseded draft spelling and unknown
versions. All other header fields are optional. Use I-05 scalars for units and
library bytes, strings for entry and source paths, and `{path, md5}` for each
source. Optional evaluation, technology and layer JSON is producer metadata,
never proof of an electrical capability. A chunked export additionally requires
`gds_parts = {chunk_size, blake3}` with a decimal size string and an array of
lowercase digests. A single-file export can omit it. A valid logical record
requires the leading LLSK v3 skeleton for current semantic coverage.
Index-based retrieval requires kind 2,
source lookups require their referenced tables, and spilled references require
both kinds 8 and 9 for static recovery. If an optional group is missing, disable
its operations. Never infer absent fields from a historical scene.

For GDS-backed segments, each page's half-open absolute GDS range starts at its first
element opener and ends immediately after its last `ENDEL`. `BGNSTR`, `STRNAME`, `ENDSTR`
and library framing are outside page ranges. The caller records these offsets when
writing or importing GDS. `ContentIndex::rebuild_gds_page` streams the selected range
through the same codec as import, preserving the original segment's dictionary indices,
then verifies the reconstructed page hash. Static export uses 1 MiB chunks by default,
named starting at `x.gds.parts/000000`. The same writer accepts a configurable width.
For an offset `o` and chunk size `n`, fetch the
chunk numbered `o / n` and start at `o % n`, taking as many chunks as the range spans.
Concatenating chunks in order yields the bound GDS byte stream. `ChunkedSource` reads
and hashes one part at a time over [I-01](I-01-host.md) `read_range`, while `HostSource`
handles single-file range reads. Bounded-memory hosts override the default whole-file
`read_range`. The sidecar can itself be chunked with the header and skeleton first in
the stream and its manifest supplied separately to the reader.

Chunk verification fills short reads and checks EOF separately before caching.
Caller budget and format limits return `RecordError::Limit`. Failure to represent or
reserve a contiguous chunk, metadata or block buffer returns `RecordError::Capacity`.
For a large payload the caller can use `block_reader` with a bounded window instead.

**Memory and parallelism.** Display configuration is resident at a few KiB. On disk or
static hosting the sidecar uses space proportional to its index, provenance and optional
payloads. GDS-backed geometry lives in GDS. The writer streams payloads in index order,
and readers bootstrap with the header and skeleton, then fetch and decode only requested
blocks or source ranges. Reconstruction can run page by page in parallel.
Each reconstruction worker builds dictionary lookups from the shared header and holds
one page under construction. String and name bytes in the dictionaries are shared.

### 5.1 Bootstrap, placement recovery and identity

Require the §5 schema/version, GDS length and MD5 for a bound header. Missing
optional units, sources or display metadata disable dependent operations.
Discover chunks from the declared positive part size, total length and ordered
hashes (including the shorter final part). Validate count and lengths. Without
a manifest use a bound single-file source or report unavailable. Read descriptors
within budget before touching payloads. Check the skeleton magic and internal
version separately. LLSK v2 retains root-call provenance but lacks the v3
semantic and assertion-count extensions. Reading and re-encoding v2 preserves
v2. `NodeView::semantics` and `subtree_assertions` return `None` in that case.
Never guess from node equality in v1. An unsupported skeleton disables logical queries
even if physical GDS can still be read. The current container exposes opaque
blocks and performs no skeleton upgrade.

Call `Sidecar::load_graph` with a combined wire-byte limit for the skeleton and
optional companion directory. `Graph::decode_skeleton` also caps cumulative
dependency path expansion by the supplied limit. It reconstructs column data,
checks call counts, work, prefix sums, IDs, resident reference cycles and root
ordinals. `Graph::cold_owner` resolves a cold index via run boundaries without
expanding runs. Missing pages still require separate validation on retrieval.
The [skeleton writer](../crates/laylark-record/src/graph/encode.rs) defines field
order. IDs are unsigned varints. Optional IDs are zero or ID plus one. Counted
lists begin with a varint count. Bounds use tags empty/known/unknown (0/1/2)
and four signed little-endian i64 extrema for known physical bounds.
Compare wire lengths, counts and indices with their containing slice or table
in u64 before narrowing. Out-of-domain input gives `Format` on both targets.
After validating counts, check decoded vector capacity and reserve fallibly.
An unrepresentable allocation or failed reserve gives `Capacity`, a caller's
exceeded byte budget or expanded count overflow gives `Limit`.

Kind 9 is optional and unique. Its v1 layout is `u32 version = 1`, 32-byte
BLAKE3 of the exact skeleton block, `u32 count`, then 92-byte rows sorted
strictly by `(u32 node, u32 page)`. Each key is followed by the segment hash,
companion payload hash, `u32` kind-8 block ordinal and two `u64` values for
offset inside that block and byte length. One range holds the count and all
reference rows from `GraphPayloads::encode_placement_page`. The skeleton supplies
the expected row count, extent and (in v3) weighted assertion count.
`StoredGraph::placements` verifies the digest
before decoding, checks the segment, page, increasing element ordinals, child
and local call relation, extent and exact exhaustion. A shared GDS page hash
cannot key these rows. Join semantic slot and copy routes separately (§§3–4).
Merge resident flatten events with recovered references by sealed order.

Kind 10 is optional and unique. `IdentityMap` v1 starts with `u32 version = 1`,
the same skeleton digest and a varint row count. Each row has a byte tag
(generation 0, trial 1, aborted 2), then varints for export number, node,
cold index (0 for direct imports) and legacy seal (0 for absent). Order by
tag then number, strictly. `StoredGraph::identities` checks dense exported IDs,
one row per cold occurrence, node ownership, seal uniqueness and reachable
roots. Trial number n reserves seal n even without an explicit legacy seal.
When present the legacy seal must match n. A second row cannot claim that
serial in any namespace. The reader does not derive DFS order from untrusted
metadata. Before enabling
cross-file joins the owning consumer verifies reference closure and the bound
evidence revision, including slot and copy routes. Store the map once per
evaluation, with no expansion per array member.

Kind 11 is optional and unique. `RouteTable` v1 starts with the version and
skeleton digest as in kind 10, then a varint event count. Sort strictly by
(owner cold index, local `place_seq`, optional `flatten_copy` with absent first).
Encode the two indices as varints. Optional u64 values use a boolean byte
followed by the varint when present. After the optional copy number write
the snapshot slot (zero or ordinal plus one), a producer-present byte and,
if present, the producer node and optional cold index. Then write the optional
donor element, range count and ordered (start, length) varint pairs. Each
event has at least one range. Zero length is legal only for a single empty
interval. Copy zero is distinct from an absent copy. Synthetic entry (cold
zero) cannot own a route. Pass the actual parent (node, cold occurrence) and
its row to `RouteTable::argument`. The parent must match the event owner and
the graph's cold index. An ordinary reference has no copy discriminator and
requires exactly its one-element range. A flatten copy's ranges must lie in
the enclosing flatten span. An empty event never identifies an emitted reference.

W15 numbers structure leaves in formal order, recursively in snapshot traversal
order (mapping key before value), and resolves forwarded arguments before
recording an event. A slot producer must already have sealed. A kind-11
copy route names its immediate donor and element. For a nonphysical copy
without a donor ordinal, use the versioned logical annotation in §4.
Follow the donor's reference to resolve the target.
`StoredGraph::event_routes` validates ownership, range limits,
donor ordinals and consistent slot bindings. This sparse table is required for
precise joins where the physical origin alone is insufficient. It can be absent
for geometry-only use. Budget the optional joins per recorded occurrence or
event, independently of segment storage.

On a miss fetch a verified immutable snapshot from level 3 or static storage,
or use a verified rerun with its original bindings. GDS alone restores physical
rows only. Missing optional data leaves provenance unavailable. Reject corruption
and stale joins explicitly. Never treat an absent companion as zero references.
Preserve `Limit` for budget rejection and `Capacity` for representation or
allocation failure. A streaming retry can reduce contiguous demand while still
respecting the budget. [The static fixture](../crates/laylark-record/tests/companion.rs) recovers a typed AREF and exercises stale, corrupt and over-budget reads.

### 5.2 Checking inputs and capabilities

The independent checker consumes bound GDS plus versioned §17.5 evidence.
Optional `--record` output, source reruns, cache contents and display blocks
are never prerequisites. The 0.2 check evidence and report use `schema_version: "0.2"`.
Keep `check_level` independent of evaluation mode, memory pressure and residency.
An old scene, a missing verified identity join, incomplete evidence or absent
connectivity rules closes all three viewer gates: `connectivity`, `assertions`,
`check_full`. `VerifiedInputs::capabilities` intersects these prerequisites with
implemented features. Full checking also requires assertions. The trusted host
derives the inputs from validated data. A header or scene cannot grant itself
these capabilities. This viewer gate does not prohibit independent checks
that do not depend on electrical rules.

**Expansion and scope.** The CLI uses `--check-level 0|<k>|auto|full`. Report
the effective level at the root and in each top summary.

| Level | Geometry | Evaluated assertions |
| --- | --- | --- |
| Integer k ≥ 0 | Start at the selected top. Each ordinary SREF or AREF edge independently consumes one remaining level. A child with `check_flatten=true` costs zero, even at zero remaining budget. Stop at a truncated parent, including all its descendants | Top only |
| `auto` (default) | At least the zero-cost closure of each expanded parent. Disclose strategy ID, version, thresholds/budgets and actual frontier | Top only |
| `full` | Complete semantic expansion including arrays and merged aliases, streaming when equivalent | Every reachable assertion instance, zero intentional skips |

Preserve array member identities and the distinction between physical flattening
and free check expansion. Only the former brings copied shapes into `own`.
For every non-full level count all child assertions across the placement tree,
including hidden members and expanded geometry. Keep `skipped_subcell_assertions`
and per-statement `skipped_count` independent of trial declarations, unchecked
results, `exec_count` and `unexecuted_statements`. The last two are level invariant.

**Evidence validation precedes truncation.** Require `cell_source` (null for
imports), boolean `check_flatten` (false for imports), `declared_bbox` (last
valid declaration rounded outward, otherwise null), resolved language bounds
and `content_envelope` with `overall` and `by_layer`. Preserve `unknown` versus
null (no area, including text-only content). Do not deliver `interface_summary`.
W21 validates the bound GDS and rule DAG, opaque records and bottom-up coverage
of direct positive-area and special shapes, opaque extents and transformed
**declared child envelopes** including arrays. Unknown child coverage propagates.
Reject incomplete, inconsistent or underestimated evidence as `invalid_evidence`
before reporting results. The physical page bounds used for drawing text are
not the area-only evidence envelope.

At a cutoff use the validated envelope and complete declaration tree. Keep
derived proofs internal, keyed by sealed inputs, level, strategy, root, instance
path, assertion, rules, transforms, bindings and relevant surrounding geometry.
A parent stop can invalidate a child's equivalence. Never inspect truncated
geometry to repair uncertainty. A definitive result must be stable under every
compatible completion and agree with full semantics. Otherwise retain
`unchecked_scope` with reason and sources. Preserve covered known violations
alongside black-box uncertainty, full-tree waiver disambiguation and unresolved
finite `max_hits` competition. Preserve §16.1.4 passthrough uncertainty even in
full mode. The four states are satisfied, violation, waived and unchecked.

A definite mixed-net pin selection is E16-2 even behind a cutoff or array.
Abort only the affected top with its location, zero completed instances, all
expected instances unvisited, four zero state counts and actual skipped and
unexecuted counts. Preserve other tops and successful evaluation outputs.
For interrupted expansion or invalid evidence retain actual completed counts
and unknown totals as required by §17.3.1.

| Evidence group | Required semantic coverage, inline or losslessly recoverable from the bound pair |
| --- | --- |
| Binding | GDS MD5, exact units and GRID, evaluation settings, input digests, technology identity, external file/root and original name bytes, versioned rule table and digest or explicit absence |
| Structure | §3.1 logical roots, reachable identities and physical aliases, per-reference targets, exact transforms, array steps and correspondence, copy-sensitive paths, effective parameter snapshots and declaration sites |
| Geometry | Retained logical layer membership after clipping, including non-output shapes, actual coverage, declared and resolved bounds, obstructions, opaque regions and provenance for empty or split contributions |
| Electrical | Original pin declarations and access order, point and area data, rendered layers, nets, devices, netlist snapshots, root and instance bindings, effective renames and outer explicit devmap overrides |
| Intent | All registered assertions, selector trees including `sel.own` and `assert_keepout` scope, bound parameters, source positions, waivers and unexecuted statements. Retain full declarations and reproducible expansion inputs, independent of internal proof caches |

Preserve conductor masks and each rule's separate stop and within operands.
Clip via support per rule before connected-component splitting. A straddling
MIM via can yield different inner and outer relations. Explicit pin maps take
precedence, including derived conductors. A point attaches on the closed set of
each eligible piece and introduces no bridge. Preserve effective net identity:
`assert_connected` rejects mixed effective nets in a pin selection. Its `expect`
counts access points for pin selections and connected components for a net name.
The record carries these inputs. W21 owns the actual predicates and diagnostics.
Use the standard assertion set including `assert_isolated` and `assert_connected`
without a draft feature gate. Partition cached check results by level and strategy, root,
instance path, assertion and effective dependencies. A bounded or auto result cannot
satisfy a full request.

## 6. Storage and eviction

`laylark-record` owns the `BlobStore` trait for level 3. Applications implement
it on disk or OPFS. [I-01](I-01-host.md) stays read-only and supplies the static reads
in §5. At this boundary a blob is immutable and addressed by its hash.

| Operation | Proposed behavior |
| --- | --- |
| `put(hash, bytes)` | Store one complete blob atomically under an agreed address. Repeating a successful write of the same content is idempotent. A conflicting value is an error |
| `get(hash)` | Return an immutable `ReadAt` snapshot, a missing result, or an error. A snapshot survives deletion and supports short reads at `u64` offsets. The record reader verifies the address before decoding |
| `stage()` | Return a private `Write` sink. `commit(BlobInfo { hash, length })` validates and publishes it atomically. Dropping an uncommitted stage discards it |
| `delete(hash)` | Remove a blob. Deleting a missing address succeeds |
| `list()` | Enumerate addresses and encoded lengths as `u64`, in hash-byte order, for inventory and quota accounting |

All I/O is fallible. Publication exposes only completed blobs. A backend may synchronize
its own operations. The core uses synchronous operations and receives the capability
from the caller. Disk and OPFS adapters own staging and lifetime management.

The session's level 2 budget is `C = B − K − E − W`, where `B` is its limit, `K` is
the resident skeleton, display configuration and source indexes/text, `E` is the active
generation chain and its pinned input, and `W` is the viewer's working set. Allocate
`K` and `E` first and charge shared bytes once. The viewer reports `W`; its default
ceiling is `B / 4`. Shrink the evictable cache as active evaluation grows, then reduce
the viewer working set. Use bitmap mode when the visible working set still cannot fit.
Only a minimum serial evaluation chain over budget triggers the evaluation resource limit.

1. **Level 1 (`W`).** Viewer display blocks and bit planes in page memory and GPU buffers.
2. **Level 2 (`C`).** Segment pages and directories, default provenance, annotations and
   argument blobs in backend memory. Pin visible pages, material pinned by an
   ensure-resident lease, and active read-back inputs. Refresh near-viewport and focus
   pages on view changes. Evict unpinned pages, provenance and annotations in LRU order,
   with a separate LRU queue for large argument blobs that is selected last. `Level2`
   holds immutable encoded payloads and uses `CachePin` leases for independent consumers.
   Admission signals bitmap mode when the required room cannot be made without breaking
   a pin. Resize evicts available candidates and reports whether remaining pins fit.
3. **Level 3.** Store evicted blobs by hash in the supplied persistent store when present.
   Apply the same LRU policy to its separate byte quota (default 10 GiB, configurable).
   `trim_store` applies the application-supplied persistent recency order and protects
   active addresses. Already stored content can be released from RAM without rewriting it.
4. **Level 4.** The caller recovers discarded data by rerunning the node or refetching
   the static GDS range. If a large argument snapshot is gone, rerun from the closest
   ancestor whose inputs are available. Release leases explicitly so those pins stop
   preventing eviction.

**Memory and parallelism.** Cache accounting uses byte lengths and per-entry metadata
for address, size, recency and pin state. A logical access counter gives LRU a deterministic
order without consulting a wall clock. Shared immutable blobs avoid duplicate payloads.
Backend scheduling admits parallel work while it fits the budget, reducing concurrency
before treating the serial chain as over budget. Application-owned spill storage can
also hold ordered logs of unsealed elements for later negative clipping.

## 7. Display block messages

The browser Worker (`laylark-wasm`, `@laylark/runtime`) and local CLI
`laylark view` service (`laylark-serve`) use the same Rust core, including W16
and W26. Web and embedded viewers stay in the browser under pressure. The CLI
service is never a fallback. I-07 owns request IDs, revision and view lifetimes,
capability negotiation, viewport and budget updates, cancellation, backpressure,
invalidation and replacement events. I-06 owns the typed bytes below. W09/W10
compose styles and display the actual resolution. W16 generates page geometry
and handles picking. W26 produces coverage directly from the same geometry rules.

### 7.1 Display frame v1

One transfer contains exactly one little-endian
[`DisplayBlock`](../crates/laylark-record/src/display.rs). A 56-byte header
precedes a single borrowed payload. Reject unknown versions or tags, nonzero
reserved fields, length mismatches and frames over the caller's byte limit.
I-07 negotiates version and supported kinds before sending. Ignore stale
revision/view pairs and commit a complete replacement group atomically.
I-07 v1 must identify the replacement transaction separately from LLDB's
filter group. Include the covered box, target representation, actual sample
step and a frame count or explicit end-of-set marker. A complete zero-frame
set clears its scope unless I-07 lists retained vector pages to install.
A partial, cancelled or stale transfer leaves the previous region intact.
During a bitmap-to-vector switch, retire the old tiles only when the new
group commits.

| Offset | Field |
| --- | --- |
| 0 | ASCII `LLDB`, u32 version 1 |
| 8 | u64 evaluation revision, u64 view token |
| 24 | u16 physical layer, u16 purpose, u32 group (0 unfiltered, otherwise an I-07 depth/cell filter ID) |
| 32 | u32 payload byte length |
| 36 | u8 family, u8 kind, u8 encoding, zero byte |
| 40 | Four family-specific words as below |

**Vectors (family 0, encoding 0).** The four u32 words are owner node, page,
nonzero primitive count and zero. The payload starts with one u64 sealed
element ordinal per primitive. Rectangles, triangles and edges split from
one element share its ordinal, including across frames.
Next come signed i32 dbu coordinates relative to the owning structure in
primitive order. Kinds 0–3 are rectangle (min, max), triangle (three points),
directed outline edge (two points) and text anchor (one point). Text alone
appends one varint-length logical GDS byte string per row. Preserve the bytes
before record padding, including embedded NUL and invalid UTF-8. The JSON
form follows [I-05 §2](I-05-evidence.md#2-logical-gds-bytes). Preserve u64 values
exactly across JavaScript transfer. The consumer checks the page and ordinal
domain before joining with a picked instance path. W16 removes bridge edges
and known split seams, honors §1 stroke limits and keeps exact source data
separate from display tessellation. Split oversized frames on primitive
boundaries. Quantize only display copies (§3.2). If an outline coordinate
is fractional (as with an odd `PATH` width) or outside i32, report the
ordinal and reason. Request coverage or defer display without truncating
or wrapping coordinates.

In structure-local y-up coordinates, `Rect` is `(x0,y0,x1,y1)` with
`x0 <= x1` and `y0 <= y1`. An intact axis-aligned rectangle emits one
`Rect` and no `Edge`. Infer its border only if this is the sole kind 0–2
row for that ordinal across all frames of the same node, page, layer and
group. Directed `Edge` rows keep the interior on the left (outer rings CCW,
holes CW). Account for reflection when transforming the interior side.

**Coverage (family 1).** Fields are signed i32 x and y device-pixel origin
in the view grid, u16 width and height in samples and u32 device-pixel step
per sample, all dimensions and step positive. In the y-up grid, the inclusive
lower-left origin `(ox,oy)`, width `w`, height `h` and step `t` cover
`[ox,ox+w*t) × [oy,oy+h*t)`. Row zero is the top row. Sample `row*w+col`
covers `[ox+col*t,ox+(col+1)*t) × [oy+(h-1-row)*t,oy+(h-row)*t)`.

Baseline plane tags 0–5 denote interior, top, bottom, left, right and text
origins. The base border band is one style pixel, or
`k = max(1, round(dpr))` device pixels on screen. Apply `ceil(v − 0.5)`
to device coordinates before classifying edges, following the
[style format](../../viewer/style-format.md) §§8.1 and 8.4. For
`|dx| >= |dy|`, including ties, use Top (1) if the interior is below
(widen along +row) or Bottom (2) if above (−row). For `|dx| < |dy|`,
use Left (3) if the interior is to the right (+col) or Right (4) if
to the left (−col).

Tags 6–8 are optional. Tag 6 is the horizontal-dominant
cross plane (`|dx| >= |dy|`, including ties), tag 7 the vertical-dominant
cross plane (`|dx| < |dy|`) and tag 8 the vertex plane. Compose each cross
direction with its own dash phase. Optional planes and groups require
negotiation. Cell frames use language bounds as vectors. Tiles can coexist
with vector regions. A tile identifies coverage only. A source query needs
a separate exact pick.

* Omit empty planes from a completed tile set. Encoding 0 (`Full`) sets
  every sample with zero payload bytes.
* Encoding 1 (`Raw`) packs row-major bits from the upper left, x increasing first,
  low bit first, without row padding. Unused high bits of the last byte are zero.
  Reject all-zero raw payloads. Empty planes are represented by omission.
* Encoding 2 (`Runs`) contains successive unsigned varint pairs (clear gap, positive
  set length) in the same linear order. Begin at zero, permit zero gap only
  before the first run, and leave the remaining suffix clear. Runs must fit
  the tile. Fall back to raw if the pairs would exceed the raw length.

### 7.2 Active memory limits

W16 admits work against B **before** materializing it, charging K, E, pinned
inputs, decoded pages, scratch, queued transfers and W (including reported
GPU use). Count shared buffers once and charge concurrent copies until release.
A retained snapshot that outlives eviction remains charged to its consumer.
Display bytes include the header and eight ordinal bytes per vector primitive.
Lazy companion and graph limits bound encoded reads, not total heap use.
Account for decoded columns, per-row metadata and temporary allocations
separately. Decode independent pages or tiles in parallel only with reservations.

`Level2::rebalance(Charges, spill)` reclaims unpinned storage against
`max(0, B − K − E − W)`. `Fits` permits the accounted work. `Reduce` blocks
further admission until the shared core releases leases, lowers concurrency
or reduces the working set. `Admission::Bitmap` signals cache pressure at
insertion. Neither signal authorizes an unbudgeted bitmap allocation. W16
can evict off-screen blocks, request regional W26 coverage, reduce sampling
or defer display. Replace degraded areas with vectors when they fit. I-07
reports the affected area, representation, actual step, coverage completeness
and reason. Never present a partial or stale tile as exact. No strategy,
threshold or sampling schedule is fixed by this wire format.

Keep the two L5 crates acyclic. One option is a W16 coverage-provider trait
implemented by W26 and assembled by the L6 Worker and CLI hosts. LLDB does
not mandate a Cargo dependency direction. The current in-process L2 uses
`Arc<[u8]>`. A Worker may keep cold payloads in external JS ArrayBuffers via
host handles or a fast `BlobStore` spill adapter to limit linear-memory
growth. Charge retained host buffers, in-flight copies and staging separately
while live, with one charge per shared backing store. The storage handle
type and adapter choice remain host decisions.

Only `SerialLimit` (`K + E_min > B` after all applicable reductions) warrants
a deterministic evaluation `resource_abort`. The evaluator supplies a verified
irreducible minimum. A failed display allocation, lost OPFS handle or temporary
excess from pins does not establish that minimum. Honor the tighter wasm32
address space in the same admission path. `laylark-wasm` and `laylark-serve`
share 100% of the Rust core for active memory limits and bitmap degradation.
Web and embedded sessions never connect to a local core.

## 8. Acceptance

- Compare GDS element bytes after round-tripping the conformance suite's `ext_leaf.gds`
  fixtures and fixed-seed mutated element tables. Record page and segment hashes under
  `cargo xtask ci` for native and wasm32 byte comparison.
- Keep the full round-trip with the two open-process fixture sets and prototype-generated
  GDS as a `#[ignore]` test. The segment PR documents the command to regenerate and run it.
- Measure encoded segments, skeleton and provenance against ER0 with
  `tools/difftest/drivers/record/er0.py` and the ignored `er0_sizes` test.
  For a like-for-like skeleton baseline, subtract the old per-layer bounds and the
  display configuration from ER0's original estimate. The resident tier is part of
  the skeleton. Report it separately without counting it twice in the total.
- Compare cache eviction traces with `python -I -B tools/difftest/drivers/record/cache_trace.py`
  from `impl/`. The control uses ER0's disk/LRU model with its own request order and sizes.
  Match hits, misses, evictions and bytes read where ER0 preserves pins. Under pressure
  require L2 to stay within budget and keep admitted pins, reporting bitmap admission
  where ER0 evicts pinned entries. The default native/wasm comparison also covers chunked
  page reconstruction, streamed raw elements, E.1 encoding and L2 policy.

### Incremental review fixtures

From `impl/` run `cargo test --locked -p laylark-record` for the normal
fixtures and `cargo xtask ci` for the native/WASI byte comparison. The
[companion test](../crates/laylark-record/tests/companion.rs) borrows actual
sidecar ranges. The [display tests](../crates/laylark-record/tests/display.rs)
exercise transfer framing, tile validation and pressure. The draft fixtures
exercise IDs, events and check-level handoff with in-memory producer inputs.
They do not provide a connectivity engine, rasterizer or OS storage adapter.

## 9. Sign-off checklist

1. **W04/W25, bridge reviewed.** I-03 v1 owns validated records, library and
   structure framing and staged publication. W25 owns ordered element bytes,
   per-page width, external raw snapshots, hashes and reconstruction. Compare
   `PageOffset` against the sealed directory and publish only after the W04
   writer finishes. The segment codec and bridge API stay at v1.
2. **W15/W16 and independent review, pending.** Verify structural slots and
   copy routes, cold/DFS/legacy joins, exact coordinates, declared versus
   actual extents, missing companions, replay ordering and complete-tier
   leases against §§3–5. W21 confirms the independent evidence boundary.
   W03 v1 should confirm exact transformed envelopes, path approximation
   limits and seam ownership with W16. Language-specific annotation bytes
   and snapshot producers require their own version checks.
3. **W16, W09/W10 and host consumers, pending.** Review LLDB column order,
   text handling, groups, sample steps, transfer ownership, viewport credits,
   invalidation and partial coverage. W26 reviews coverage tags and border
   convention. W17/W20 confirm common I-07 behavior and storage lifetime.
   Real OPFS/disk and pixel equality are later host and raster milestones.
   W08 has no new deliverable. Record independent review and downstream
   acceptance before a separate status-only freeze.
