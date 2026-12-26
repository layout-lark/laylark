# I-08 Layout model

| | |
| --- | --- |
| Status | Laylark 0.2 |
| Provider | W11, `laylark-layout` (L3) |
| Consumer | W15, `laylark-eval` |
| Rust API | [Exports](../crates/laylark-layout/src/lib.rs), [builder and frozen cell](../crates/laylark-layout/src/cell.rs), [output](../crates/laylark-layout/src/output.rs) |
| Executable examples | [Leaves](../crates/laylark-layout/tests/leaf.rs), [hierarchy and differential cases](../crates/laylark-layout/tests/hierarchy.rs), [external GDS](../crates/laylark-layout/tests/external.rs) |
| Inputs | [I-00](I-00-diagnostics.md), [I-02](I-02-numbers.md), [I-03](I-03-gds.md), [I-04 v1](I-04-geom.md), [I-06 v1](I-06-eval-record.md), [evaluation record design](../../docs/design/eval-record.md) |

## 1. Available now

W15 owns language values and argument binding, evaluation mode, technology dispatch, call and
placement sites, caches and the generation graph. W11 consumes resolved values and makes no
host calls. Coordinates and lengths in this API are exact I-02 `Num` values in micrometres.
This draft covers conservative placement, sealed hierarchies, readback and assembly.
For external files use §5. See §6 for pending consumer checks and limits on nonorthogonal queries.

| Operation | Contract for W15 |
| --- | --- |
| `Layer::new(l,d)`, `negative()`, `physical()` | Check both language tags are `int` before passing their numeric values. Identity is (L,D), independent of aliases. Direct D is unsigned 16-bit. L extends down without bound through −1. Only ordinary layers have physical pairs and can derive negatives (D becomes −D−1). `Display` follows §7.5 and `name_layer()` follows §11.1.2. Do not expose Rust table ordering to language comparisons. |
| `Grid::new(dbu,step,UnitSpec)` | Require positive DBU and GRID with integral GRID/DBU. `Generated` uses I-03 mode 1. `Raw` and `Exact` require two positive normalized REAL8s and mode 2 consistency of the second field relative to the entry target (§10.2.6). Preserve all 16 bytes. Always use exact entry DBU for coordinates. An all-zero explicit pair is E5-4, including 16 raw zero bytes. W15 validates the rest of the entry header (§5.6.2). |
| `CellBuilder::new(info,grid,limits)` | The plain constructor allocates no buffers. Use `CellBuilder::with_budget` for fallible construction (§1.1). One private mutable builder per active generation. `CellInfo` holds the candidate name, lexical `cell_source` and effective `check_flatten`. It carries no generation or cache ID. |
| `place(ctx,layer,shape,net)` | Pass a local `Shape::{Box,Polygon,Region,Text,Path,Record}` (§6). `place_with_fields` accepts validated I-04 `RecordFields` including ordered properties. Apply `Shape::transformed(ctx,t)` first for a nonidentity I-04 orthogonal placement. An optional nonempty net is valid only on exact nonempty area on ordinary or special layers (§13.2.1). The returned zero-based sequence is for provenance. W15 returns the language result. |
| `Pin::new`, `place_pin(ctx,pin,render)` | Resolve inheritance and enums first. Construction checks the declared ordinary layer, positive Box, Polygon or Region shape and closed-set membership of any label. Grid checks wait for rendering. Use `Pin::render_default` for BaseTech or dispatch the bound renderer in the supplied builder and context. Its error type must implement `From<LayoutError>`. Registration precedes rendering. Nested pin placement in that cell fails. Failure rolls back this call's registrations, declarations and placements. W15 manages its own traces. |
| `set_bbox(box,loc)` | A valid declaration consumes no sequence. Deliver any returned I-00 warning immediately in execution order, including on replay. The warning relates the previous valid site and carries both raw boxes. No physical record is generated. |
| `freeze(ctx,save_page)` | Consumes the builder. The callback takes `(laylark_record::Hash, &[u8])` and returns `laylark_record::Result<()>`. Save **every** value by address before returning, including generated raw elements too large for an inline page (256 KiB). They are separate content-addressed values even though this callback also saves pages. Only an `Ok(FrozenCell)` makes the segment and its event intervals usable. Unreferenced stored values are safe to reuse. |
| `FrozenCell` | Share by immutable borrow or `Arc`. Access `info()`, `grid()`, `segment()`, `events()`, `usage()`, `declarations()`, `bbox()`, `pin_names()` and `pins(name)`. Keys follow first placement and same-name access points follow placement order. Names must agree in direction and use, including absence. Logical pin values survive cuts unchanged. |
| `CellInfo::validate_name()`, `Assembly::new`, `Assembly::write` | W15 checks every generated name including trials at the output-name phase. Build a plan from submitted roots only. Pass a validated I-03 header, a staged sink, blob store and loader to write the plan after successful evaluation. The loader resolves all values saved by `freeze`. For an external row, both export APIs check the blob store first, then the loader on a miss. Imported oversized elements are staged directly in the blob store (§5). Use `write_leaves` only as a convenience with a fresh default geometry context and submission indices as root IDs. |

A minimal placement sequence, assuming W15 supplies `info`, `grid`, `limits`, `ctx`, `box2`
and a page store, is

```rust
let mut cell = CellBuilder::new(info, grid, limits);
let layer = Layer::new(68, 20)?;
let seq = cell.place(ctx, layer.clone(), Shape::Box(box2), Some("p".into()))?;
let pin = Pin::new(ctx, "p", layer, None, Some(Point::new(0, 0)), None, None)?;
cell.place_pin(ctx, pin, Pin::render_default)?;
let frozen = cell.freeze(ctx, save_page)?;
```

### 1.1 W15 handoff, rollback and shared accounting

The following contract responds to I-10a §5.

- Construct with `CellBuilder::with_budget(info, grid, limits, accept)?`. Connect the
  owned synchronous `FnMut(Charge) -> bool + Send + 'static` to the same coordinator
  as I-04. This hook offers **deltas** before committing work. Charge one Cell,
  Placement per call, Copy per flatten copy, Declaration per metadata append,
  Element with its XY count, RawBytes for the exceptional row buffer reservation
  and Seal with its event count. False aborts with `limit:layout-budget`. W15
  can use the event counts to budget the live working set. Geometry has its own
  cumulative counters. Do not charge the same geometry work again.
- Share one caller-owned `GeomContext` across placements, queries, sealing and
  merging. `ReadContext::new(ctx, &mut load)` borrows it and a fallible I-06
  page/blob loader returning immutable `Arc<[u8]>` by hash. The store owns
  residency and charges stored bytes. W15 owns source stacks, binding snapshots,
  cold replay and cache charges. No timers or process-dependent object sizes
  enter this contract. A failed layout vector reservation or I-06 capacity
  failure during sealing yields `limit:layout-capacity` (I-00 ResourceAbort).
- Every mutation returns a Result. Use `transaction(|cell| ...)` for a compound
  operation. An Err restores the pending prefix, pin tuples and key order, bbox
  history, anchors, obstructions and annotations. Renderers use this automatically.
  Earlier work stays charged. W15 discards provisional handles and joins, while
  preserving already emitted runtime warnings required by §17.2.7. Dropping an
  unsealed builder aborts that generation. A failed consuming freeze publishes
  no cell. Rebuild from the evaluator's replay state if needed.
- Identify a placement by logical generation plus `PlacementId` (place_seq,
  optional flatten_copy, optional array member). Distinguish absent from zero.
  The next valid call can reuse an aborted sequence. Stale handles cannot bind
  a waiver to its replacement. For an active read record the generation and
  `next_sequence()` prefix, and for a sealed read the bound occurrence. Add the
  instance ID if applicable, query kind, layer and exact window. W15 assigns the
  read's own execution ordinal. A read never consumes a placement sequence.

### 1.2 Placement and sealing

Use `next_sequence()` before entering a call to index its source and stack in W15.
All successful calls in a generation share one sequence, including pin registrations,
their nested render placements, negative masks and special layers. Input validation
precedes mutation. Check negative legality before grid, then signed DBU range. For
`E8-1` count individual scalar occurrences and choose the minimum (value, field, index).
Regions and cut contours count distinct off-grid vertices and choose the minimum (x,y).

Sealing unions local masks by numeric layer, retaining presence even for empty masks.
Process positive placements in sequence order. Subtract from the whole placement
before splitting. Preserve uncut boxes and polygon vertex order. A self-intersecting
polygon with a mask gives `E8-4`. Complete erasure of a net gives `E8-6` except for
pin rendering. Check surviving vertices for `E8-3` then `E8-2`. Delete text only in
the strict interior of the union. The last valid declared box, otherwise the implicit
ordinary area extent, rounds outwards to GRID. Empty and uncomputable are different.
Only a query raises `E8-9`. Actual page coverage and special-layer geometry remain
independent of this alignment box. A physical outline requires an ordinary placement.

`Limits` caps placements, emitted elements and physical XY pairs (closure included)
per cell. Each limit is inclusive, defaults to u64::MAX and is checked before append.
`usage()` returns the corresponding u64 totals. W15 supplies the job's I-04
`GeomContext` with its work, vertex, scratch and exact-number limits and budget hook.
Account for the usage delta and page/store bytes separately. Charge cached work in
logical order. W15 also owns argument, annotation and retained-memory budgets.
Layout-limit failures are I-00 resource aborts. Match `LayoutError::Diagnostic` for
owned diagnostics, attach location and context, and distinguish geometry invariants,
store failures, I-03 errors and development stubs. A delayed placement diagnostic
carries `place_seq` and, where applicable, `flatten_copy`. Keep the GDS and offset reports provisional through writer finish.

## 2. Record and output order

One successful generation has one I-06 segment. Physical ordinals are zero-based.
An `Event` records source kind, layer, net, enclosing pin sequence, registration
(name, access index), cut flag and a half-open physical interval. An empty interval
at the current insertion point is meaningful. Keep such events outside positive
I-06 source runs. Special geometry stays on the logical event. Never allocate a
dummy GDS row. W15 joins events to positions and stacks by sequence, and binds the
segment address to the graph node, separately from logical call occurrences.

Emit in execution order, with each placement's fragments adjacent in I-04
`BOUNDARY_SPLITTER` order. Boxes begin at lower left and walk counterclockwise.
Use I-06 compact rows for plain BOUNDARY, TEXT, SREF and AREF. For fields that require raw rows, stage one I-03 element and preserve explicit defaults and ordered properties. I-03 `Writer::write_segment`
consumes the stored pages and verifies them. Generated timestamps are fixed to
[100,1,1,0,0,0] twice. Return page offsets in representative structure order then page directory order.
The tests compare the emitted GDS, segment header and rendered diagnostic bytes
between native and wasm32-wasip1, and re-import the GDS to verify the segment hash.

## 3. Hierarchy, readback and flattening

[Reference and handle types](../crates/laylark-layout/src/instance.rs) and
[queries](../crates/laylark-layout/src/read.rs) use the same exact geometry types
as direct placement.

- `place_ref(ctx, child: Arc<FrozenCell>, spec: Reference)` returns an immutable
  `Instance`. Supply an optional occurrence slot local to the parent. W15 maps
  it to a call, argument or external identity. `Reference::correspondence` holds
  canonical declaration and netlist mapping bytes. A placement always targets its
  original logical child, even after physical merging.
- W15 rejects mixed orientation/native arguments, partial array tuples and
  incompatible flatten keywords (`E8-10`). Check integer tags and wide counts
  before narrowing. Use `Pose::new(orient, origin)` for shorthand and build
  native fields from `Pose::default()`. Only the shorthand sets
  `angle_from_orient`. When flattening cancels a rotation, omit a derived
  zero angle but retain an explicitly specified native ANGLE. This spelling
  flag does not participate in merge or check identity. The builder checks
  exact REAL8 MAG and ANGLE, positive magnification and grid/range.
  Reflect across X first, then rotate, scale and translate. Preserve native array
  counts in 1..32767 and parent-frame steps C,R. Test P0,C,R on GRID and P0,
  P0+cols·C, P0+rows·R for signed DBU range. `member(i,j)` returns a virtual
  handle at P0+i·C+j·R. Bounds need only the four extreme members.
- Use `pos()`, `bbox(ctx)`, `anchor(ctx,name)` and `pins(ctx,name)` in the
  parent frame. The last two require a single placement or member (`E13-5`).
  In a builder, `anchor` and `obstruction` record local declarations without
  writing elements. `declared_bbox()` returns only the rounded explicit box.
  `content_envelope()` includes actual geometry by layer and overall, including
  overhang, special layers and child coverage. Retain Unknown conservatively.
  Empty and text-only content contribute no area.
- Import the `Readback` trait. Call `region(read,layer,window)` or
  `texts(read,layer,window)` on a builder, cell or instance. `Window` is All,
  Box or Region. Masks affect the local prefix only. Sealed rows are decoded
  from verified I-06 pages and joined with logical special events. Area windows
  regularize, while even a point box can select text. Labels retain duplicates
  and sort by position, logical bytes and placement path. The source ID and path
  are provenance. Use `Label::utf8()` for the string value of any valid UTF-8
  sequence, including embedded NUL. On None use `Label.text` as raw bytes.
  A negative layer gives `E9-4`. An area query with a zero-area window
  short-circuits. Per-layer area and text presence can exclude a whole array
  before visiting individual members.
- `flatten(read,donor,pose)` copies one level in donor order under one sequence.
  The caller receives that sequence for provenance and returns None to the
  program. Inspect `events()[seq].copies` for stable identities, donor event and
  physical ordinal, and final intervals. A special-layer region uses the same
  ordered splitter and has no physical ordinal. `items()` substitutes copies in place.
  The donor itself stays outside reachability unless separately referenced.
  Preserve uncut one-to-one shapes, use emitted polygons for regions and splits,
  transform reference origins and steps, normalize composed angles and retain
  ELFLAGS and PLEX on copied references. Drop donor declarations, correspondence,
  props and pin-rendered labels. Reject non-unit or nonorthogonal flatten poses
  before external donors or absolute references. Validate all composed REAL8
  angles before testing copy grids. Check all copies for grid errors before
  returning an overflow. Commit only a complete successful call.
- `check_flatten` changes the checking depth cost of entering a child
  (`Instance::check_depth_cost()`, zero for transparent and one otherwise).
  It leaves GDS hierarchy, readback, ownership and array identities intact.
  W21 applies the checking depth policy separately.

## 4. Assembly and ambiguity contract

[Assembly](../crates/laylark-layout/src/assembly.rs) takes a slice of
`Root { id, cell, binding }` in submission order. Supply the logical root ID
independently of cache identity, with optional canonical top netlist binding
bytes. `roots()` keeps every submission. `structures()` gives physical masters.
`root(id)` retrieves one logical root and `select(read,name)` checks ambiguity.
For arbitrary GDS names use `select_bytes(read,name)` with the original or rewritten bytes.
A missing selection yields None. Use `CellBuilder::at(site)` to retain both
locations for a conflict. W15 attaches call stacks to the I-00 diagnostic.

W15 resolves templates, mounted-root `gds_names` and explicit call names, then supplies the
final candidate. Generated names must fully match `[A-Za-z0-9_]{1,32}` (`E11-3`).
Diagnose duplicate root submission immediately in W15. The plan rechecks IDs (`E5-6`).
Traverse reachable definitions depth first from roots in submission order and children
in element order. Visit each logical definition before grouping by final name bytes.
The first representative fixes stream position. Exclude trials from merging. Preserve
each placement's original logical child and each output root's binding after merging.
Every special-layer item consumes one I-04 work unit on traversal, including
trailing items with no physical rows. Generated special shapes with an exact
region contribute to obstructions by layer. Compare other generated special
shapes by field and multiplicity. External record keys always include the
destination layer. For imports to special layers, also compare the original
unsigned pair in `Event::source_layer`. A physical mapping replaces the pair,
so different sources can agree on the same final ordinary layer. In field
comparisons, an absent PLEX differs from explicit zero. Absent ELFLAGS
compares equal to zero (§10.4.5).

| Same-name candidates | Decision |
| --- | --- |
| Generated | Require §10.6.4 geometry equivalence and all §11.4.1 fields. Compare area unions per layer and unordered property set by exact XOR. Compare remaining elements as multisets with defaults, including native arrays. Compare rounded bounds (including empty and unavailable), pin name sets with ordered access declarations, obstruction and special-layer regions by layer, and anchor maps. Report both sites and difference category on `E11-1`. |
| External | Require record equivalence after all rewrites, including STRCLASS, ordered property pairs, default equivalence and element multiplicity. Ignore timestamps and element order. Report both sources on `E11-1`. |
| Mixed | Always `E11-2`, even with identical physical bytes. |

**Checking by name is a separate operation (§11.5.1).** The checker normally checks
each submitted root separately. For a name-only selection, compare root occurrences
using exact structural keys, memoized bottom up. W15 supplies canonical annotation
and binding values and keeps the evidence needed by the independent checker.
Use `annotate` for one canonical, type-tagged value per assertion, device,
unscoped waiver or other W15-owned declaration. Exclude locations and execution
ordinals. Use `annotate_placement(handle,value)` for a scoped waiver. W11
groups these by direct reference, retaining member indices and multiplicity
even for coincident placements. W11 derives net keys from the surviving exact
area per placement. Ordered pin declarations already agree by §11.4.1.

1. Include the lexical `cell_source`. `DefinitionRoot(pub String)` holds the
   mounted root ID. `DefinitionRoot::workspace()` returns the implicit
   `"workspace"` root. `CellSource { root, module, definition }` maps to the
   E.3 object `{"root": root_id, "file": canonical_rel_path, "cell": cell_name}`.
   The definition uses the function name or the defining `DefClass.Method`.
   Host paths and display labels have no role in definition identity.
   `cell_source` is `Some(CellSource)` for generated cells. External definitions
   use `None` with `check_flatten` forced false. Include the effective `check_flatten` flag.
   Neither field constrains GDS merging.
2. Include the unordered **multiset** of normalized local declarations, assertions
   and waivers, including relative paths, array indices, values and selector trees.
3. Include a multiset of pairs of (placement key, recursive child semantic key).
   The placement key includes final target name, position, transform, native array
   parameters and attached declaration/netlist mappings. Require a bijection within
   each group. Swapping unequal children between two positions changes the key.
4. Include `top_netlist_binding` at the root. Exclude runtime IDs, allocation order,
   and cache hits. A hash can index candidates only. Resolve equality with full keys.

Any differing pair for the selected name requires `E11-6` at check configuration
time unless a unique logical root is specified. The GDS remains valid. For example,
two otherwise identical leaves from definitions A and B can share one physical
master. Their parents still differ recursively if a waiver targets only A.
Check conflicting hcell bindings separately at assembly (§11.6.2, `E11-7`).

## 5. External mount and full export

W15 checks argument/config types, resolves paths and caches the first immutable
snapshot per physical identity through [I-01](I-01-host.md). Check any MD5 against
that snapshot. Construct [MountOptions](../crates/laylark-layout/src/cell/external.rs)
after resolving configuration overrides and layer-map unions. Use raw logical name
bytes without GDS padding. `root` and the keys of `rename` identify originals.
The source keys of `layers` are unsigned pairs. An explicit None value drops
elements. Call `validate()` before lookup for `E12-5` and `E12-9`. W15 checks
language types, MD5 spelling, path resolution and snapshot identity.

```rust
let source = ExternalSource { path, input, limits };
let mounted = options.mount(ctx, &grid, source, blobs, save_page)?;
let root = mounted.root.clone();
let handle = builder.place_ref(ctx, root, Reference::default())?;
```

Use I-03 `Input::Slice` or `Input::Source` with one stable snapshot for all
passes. Supply its logical I-00 VPath and I-03 ReadLimits. The source can be
released after mount. Preserve the snapshot separately for cache invalidation
or whole-file reproduction. The mount applies the following steps.

1. Validate the whole stream and duplicate names, identify source DBU by mode 3
   (declared value first, output DBU second, simplest rational third).
2. Select by original bytes or require one unreferenced top. Validate only the
   reachable graph for missing targets and cycles. Retain empty definitions.
3. Map unsigned layer pairs once per reachable definition, including TEXT, BOX
   and NODE. Missing differs from explicit discard. Forbid negative destinations.
   Keep special destinations logical. Scale retained XY, widths and extensions
   by the exact DBU ratio, including reference XY. Any fraction gives `E10-7`
   before any integral overflow gives `E10-1`. Never re-grid external contents.
4. Apply rename then prefix, rejecting unused rename keys. Validate complete
   rewritten names and rewrite every SNAME. Preserve unmodified original bytes
   without imposing generated-name limits. Then perform §4 assembly.
5. Preserve STRCLASS, record presence, order, properties, strings and native
   REAL8 bytes except for specified edits. The entry owns the output header.
   Keep legacy library metadata for independent whole-file round trips.

The returned `Mounted` carries the exact source DBU in micrometres and counts
`used` and `dropped` by original pair, once per reachable definition. An
empty definition remains reachable through references. Retained events keep
the original zero-based element ordinal in `place_seq` (possibly sparse after
discard) and absolute opener offset in `source_offset`. An imported AREF
retains native endpoints. Its derived member steps can be fractional.

Use `FrozenCell::name_bytes()` for STRNAME, SNAME and all name keys.
`CellInfo.name` is display text for imports and can be ambiguous. The
`external()` identity retains the logical source, original structure range,
original name and final byte name. `strclass()` preserves presence. Invalid
stream and graph diagnostics carry binary locations when available.
`Assembly::new` checks collisions across all reachable definitions, including
collisions introduced within one mount. Comparison normalizes the defaults
in §10.4.5 without editing the representative's bytes.

The first pass indexes the whole stream. The next pass records destinations
and checks dimensions before any pages are saved. Finally each reachable
structure is sealed child first, one element at a time. I-06
`begin_gds_element` accepts I-03 record chunks. Rows exceeding a page use
the supplied staging BlobStore. Preserve that store along with the saved
pages. Typed event metadata includes ordered property values. Charge this
memory as well as the page directory, live mapping plans, I-04 work and
uncommitted blobs. For queries and merges supply a hash loader covering both
pages and blobs. For export, `Assembly::write` streams validated pages and
verified raw blobs through I-03, without loading a whole library. The fallback
loader returns an immutable snapshot of one generated raw row. I-06 checks
its length and digest before writing. Retain
offsets only after successful finish. On error discard unpublished output.

## 6. Geometry and W15 freeze checklist

### 6.1 Paths, record shapes and cuts

Use `Shape::Record(Box<RecordShape>)` for single-record BOUNDARY, PATH,
TEXT, BOX and NODE. The record owns ELFLAGS, PLEX and any original props.
Adding another props source gives `E8-10`. BOX contributes to ordinary
alignment bounds. Neither BOX nor NODE contributes area or changes under
a mask. Record TEXT uses the same deletion and readback rules as plain text.
Flattening strips donor properties and retains ELFLAGS and PLEX, including
for copied records. External donors remain ineligible.

I-04 v1 supplies `Path::outline`, `RecordShape::path_outline` and exact
conversion through `to_region` for P3–P5. P3/P4 contribute empty area.
Plain P5 may be split after subtraction. An actual interior cut to a record
P5 or record BOUNDARY gives `E8-4`. P1/P2/P7 reject any same-layer mask,
including an empty one. A P6 uses the exact quadratic-surd corners for its
outward GRID bounds and strict `intersects_interior` for `E8-5`. Tangency
alone preserves the original path. For P2 and P6 finite-window readback,
map the window into local coordinates with the inverse orthogonal pose and
reciprocal MAG. Only interior contact triggers `E9-2`. Zero-width P2 never
contributes area, even if its nonconstant centre line has alignment bounds.

After successful sealing, iterate `cut_warnings()` in placement order.
`Event::warning_code()` distinguishes `warning:label-deleted` from
`warning:pin-render-cut`. Join the event's layer and `pin_seq` to the pin
registration's `access` (name and tuple index). `cut_info` supplies the
removed logical bytes and registration point, or the pre-cut bounds,
surviving area and full-erasure flag. Join its ordered negative placement IDs
to W15 source locations. For a deleted label on a seam internal to the mask
union, include all closed contributors. For area cuts require positive-area
intersection. W15 adds structure, generation and trace information.

### 6.2 Remaining limits and consumer review

* **Nonorthogonal readback.** Exact composition requires representable
  intermediate origins. Continue traversal under unresolved origins to let
  definite opaque errors and full-layer text errors win independent of
  sibling order. Exact coverage can settle an entire finite area window.
  Unresolved rotated window contact, nested irrational origins and mixed
  rational/rotated unions return `LayoutError::NotImplemented`. For unbounded
  rotated area with rational origins and no exact area, also defer if two
  or more placements contribute and any angle is an odd multiple of 45°.
  Multiple shapes in one cell frame count once. An R0 child of a rotated
  parent starts another frame, so a shared 45° rotation across both frames
  can conservatively defer. Otherwise report `E9-1`.
  Never present a development error as a language diagnostic.
* **Prefix caching.** Current reads use layer presence and conservative
  envelopes, then visit the matching hierarchy. They allocate no retained
  LayerIndex. Before introducing one, tie it to immutable input and key it
  by logical generation, prefix version, signed layer pair and query kind.
  Invalidate on rollback and keep sealed snapshots separate. Query local
  inverse windows conservatively. Unknown extents must remain candidates.
  Budget the packed index's resident bytes separately from input, temporary
  work and query results. No additional I-04 accessor is required.
* **W15 input and lifetime.** Confirm immutable snapshot and digest ownership,
  per-job limits, native byte-name selection, raw text projection, stable
  occurrence joins, failed-stage cleanup and page/blob availability on replay.
* **W15 record producer.** Follow I-06 §§3–4.3. Preserve ordered exact bbox
  declarations and sites. Use kind-11 event routes for empty intervals even
  without pages. Keep signed special pairs, owner, event ID, retained geometry
  and real coverage in the versioned annotation payload (kind 5). Bind node
  and cold occurrence through kinds 10–11 for copy routes and overrides.
  Confirm the canonical encoding of check metadata, `cell_source`, effective
  `check_flatten`, local annotations and top netlist binding. Keep §17.5
  evidence separate. Replay cut warnings with the occurrence's actual sites.

## 7. Reproducing the differential cases

Run `python -I -B tests/oracle.py` in the layout crate with the frozen prototype
available. Compare stdout as LF lines against [oracle.txt](../crates/laylark-layout/tests/oracle.txt).
Eight rows compare positions, array and prefix areas and every STRNAME through
ENDSTR byte for SREF, AREF and flatten placements. Eight more compare merge
and check-selection outcomes. Two compare complete external structure spans
after raw-name preservation or rename plus prefix, DBU scaling, mapping and
discard. Four compare P5 subtraction and P6 miss, read and cut results.
Cargo tests consume all 22 vectors on native and WASI. They do not start
Python or modify the prototype. Separate tests exercise staged raw blobs,
metadata preservation, transformed windows and warning provenance.
When two reachable names collide after `rename` within one mount, check
for `E11-1` at `Assembly::new` (§11.3.1 and §20.2.3). The frozen prototype
reports this earlier inside `gds_file(...)` (`external.py:513–521`). W15
differential tests should account for this phase difference.
For flatten numbering use §9.4.5 even where the prototype increments per copy.
For invalid explicit entry units use §5.6.2 E5-4 even where the prototype
reports E10-7.
