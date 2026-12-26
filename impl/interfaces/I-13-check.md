# I-13 Independent checking and connectivity

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W21, `laylark-check` (L4) |
| Consumers | W13 command registration, W17 runtime, W20 serve |
| Inputs | [I-04 v1](I-04-geom.md), [I-05](I-05-evidence.md), [I-11](I-11-netlist.md), I-03 GDS reader, I-00 diagnostics and I-02 exact numbers |
| Normative sources | [15](../../docs/spec/15-connectivity.md), [16](../../docs/spec/16-assertions.md), [17](../../docs/spec/17-reports.md), [appendix E.3/E.4](../../docs/spec/appendix-e-delivery.md), appendix F.2 item 3 |
| Machine-readable part | [crate root](../crates/laylark-check/src/lib.rs), [rules](../crates/laylark-check/src/rules.rs), [graph](../crates/laylark-check/src/graph.rs), [viewer](../crates/laylark-check/src/search.rs), [reports](../crates/laylark-check/src/evidence/checks/delivery.rs) |

## Inputs and trust boundary

Both viewer hosts link this pure Rust implementation. It has no evaluator,
filesystem, network or clock entry point. Coordinates are exact micrometres.
The caller owns the input bytes. I-05 accepts only schema version `0.2`
for both E.3 and E.4. Production code never upgrades a legacy document.
Each `loc` carries the mounted root, canonical relative file, line and
column. The defining `cell_source` carries `root`, `file` and `cell` and
can differ from the helper's lexical location.

* `extract(Request { evidence, gds, root, limits }) -> Result<Extraction>`
  accepts a validated `CheckEvidence`, final GDS bytes and one
  `logical_root_id`. Select by logical identity even when generations share
  a master. The caller enumerates roots in evidence order. A successful result
  owns its `scene`, optional `rules` and `connectivity`.
* Before expansion, verify the actual MD5 and UNITS, resolve every generation,
  and match the multisets of references and opaque records against physical
  masters. Validate direct geometry, non-output shapes, declaration contours
  and each layer's coverage. Check every placement edge against its child's
  declared envelope, including padding, all four array extrema and overall
  coverage. This checks the whole generation DAG independently of root order.
  A semantic bbox is never a clipping window. Empty pin shapes are invalid
  even when a label position exists. Only a null shape denotes a point.
  An explicit positive bbox precludes null semantic bounds. PATH comparison
  preserves the presence of WIDTH, PATHTYPE and custom extensions before
  applying geometry defaults. Non-custom paths allow E.3 implicit zero
  extensions when the GDS fields are absent. E.3 has no PLEX field.
* `Rules::from_evidence(ctx, evidence)` decodes E.3 without invoking a language
  evaluator. Missing rules yield `None`. `Rules::decode(ctx, value)` accepts the
  table itself. Absent via masks have the same meaning as null masks.
  Anonymous references are numbered in postorder per operand. Shared nodes
  materialize canonical geometry at forks so repeated unions do not expand
  every path through a diamond.
  `conductor_count()` and `conductor(i)` map declaration ordinals to raw layer
  pairs or named derived layers.
* `extract_scene(ctx, rules, scene)` is the shared lower-level entry for a
  caller with a validated, complete layout already in checking-top coordinates.
  The scene includes chip bounds (empty, finite or unknown), exact and
  possible areas, unbounded sources, declarations and parent-indexed
  occurrences. Do not pass a viewport crop. Use `Rules::default()` to
  represent an absent table. The resulting `missing_rules` forbids a pass.

SREF and AREF occurrences expand iteratively in evidence order, then row
and column order with the column varying fastest. Pitch uses the full GDS
count. Each occurrence records its parent, placement sequence and optional
zero-based (column, row). Resolve names from child to parent. An element map
overrides a common map, followed by a dialect-sensitive implied map. On the
first miss, qualify the remaining local name by the occurrence path using
`logical_name#ordinal[col,row]` segments. A root name has no occurrence prefix.
Explicit map keys are exact. SPICE implied keys use the same Unicode
lowercasing as I-11. In qualified paths an invalid UTF-8 segment is encoded
byte by byte as `\xHH`. Escape literal backslashes and hash signs in UTF-8
names with a backslash. Also escape slashes in the structure segments.
Apply this encoding after map lookup. An unescaped hash introduces an
ordinal only. This keeps a literal name such as `leaf#0/n` independent
of a child net qualified by that path. Each occurrence charges the full generation ID byte count
against the work budget before copying it. I-04 `scratch_bytes` measures
geometry workspace. It excludes the generation IDs retained in the output.
The checker reserves those strings fallibly after the byte charge.

For schematic consumers, `port_bindings(&View)` zips I-11 expanded formal
ports with the bound element's parent nets. Use `Subckt::is_global` for
shadowing, `terminals()` for ordered MOS terminals and `count()` for effective
multiplicity. Extraction uses E.3 placement maps. It never reopens a source
file.

## Self-contained schematic replay

Before checking any selected root, validate the entire E.3 bundle. I-05
checks the source file table, snapshot bytes and file MD5s, root binding
digests, child bindings, `gen_id` references, and the required
`lenient_netlist_rounding` field against `eval_mode`. The checker decodes the grid with
`CheckEvidence::netlist_rounding` and calls I-11 `Opened::replay` on each
`CheckEvidence::netlist_snapshots` entry. Every physical file is identified
by `(root_index, rel_path)`. Replay follows only the recorded `include_map`,
reconstructs all surviving readers, and checks `participating_dialects`,
the expansion and `h_nl_md5`. The readers are shared across selected roots.
No source directory, external `netlist_map` or evaluation report is needed.
An empty snapshot array is valid for a design with no schematic inputs.

The checker validates typed netlist references in root bindings, device
declarations, placement correspondences and assertion selectors, including
nested `by_dialect` variants. Each supplied display path must agree with
`root_subckt` and the ordered `steps`, including bus indices. Both `[i]` and
`<i>` are accepted for an index. Typed steps determine identity. Preflight
covers unselected roots, skipped children and designs with no assertions.

`OfflineRequest::decode` accepts inline bindings and the split binding form.
The split form requires `netlist`, `hnl`, `subckt`, `netmap`, `devmap` and
`view_ref`. Only `device_targets` is optional. Both name maps accept string
maps or arrays of string pairs. Unknown fields and conflicting device
targets are invalid evidence.

The request retains the original MD5 and the bound view for each logical
root alongside the normalized I-05 document. A root bound to `pair/x2`
therefore reads `m1` and a captured `leaf/m1` through `pair/x2/m1` with
the instance's overrides. Use the request's check and cache methods for
split inputs. The canonical document returned by `evidence()` alone has
no field for the bound instance path.

Structural replay does not force lazy parameters. A null rounding field
selects conservative evaluation. A positive exact `sqrt_floor_to` in the
lenient policy instructs I-11 to reproduce the configured rounding.
Missing evidence, unsupported rounding policies and replay mismatches
are `Error::InvalidEvidence` (command exit 4). A resource limit keeps its
own category. Supplying a live binding provider never skips bundle checks.

## Graph and uncertainty

The two endpoints of `Connectivity` use the same graph builder. Block,
component and rule indices are local to their respective vectors. They are
in-memory indices only. Never serialize a machine-sized integer as native
bytes. Treat returned vectors as immutable.

1. Raw lower regions include exact records and P5 outlines. Upper regions add
   finite opaque envelopes including P2, P6 and self-intersections. Empty
   P3/P4 paths, zero-width P2, text, NODE and BOX add no electrical area,
   including on special layers. Physical envelope checks still cover BOX
   and zero-width P2 extents. Undefined outlines give unbounded sources.
   Compose reflections, absolute flags, magnifications and translations
   with exact numbers. Group rotated geometry per layer at the first opaque
   reference. Nonorthogonal points use outward DBU intervals and stay
   possible even at the origin. If rounding is ambiguous, refine trigonometric
   intervals from 36 to 96 decimal places. Reject proven envelope violations.
   If coverage remains undecidable, set `Extraction::envelope_uncertain` and
   keep conservative outer intervals for geometry.
2. Intersection, union and resizing propagate like endpoints. Subtraction
   swaps the subtrahend endpoints. Apply table cuts before taking conductor
   components. Independently intersect each via rule with its own window
   and subtract its own mask before splitting. A via component must overlap
   at least one target by positive area. Only then join all overlapping target
   and joining blocks. `Join` retains the rule ordinal, via area and participating
   block indices. Corner contacts do not conduct.
3. A component has its block indices, bbox and sorted distinct labels.
   Order components by (x0,y0,x1,y1) then first block in canonical conductor
   order. Multiple labels expose a conflict without merging components by name.
   `attachments[i]` belongs to `scene.declarations[i]`. Empty membership means
   dangling at that endpoint. Net declarations use positive sources only.
   Explicit pin maps replace that fallback for pins. Area sites use strict
   intersection. Point sites use closed containment. Possible point envelopes
   retain point, segment or rectangle dimension. No declaration creates edges.
4. `counterpart` requires equal conductor blocks and geometry at both endpoints.
   `certain` also requires an exact declaration and equal mapped memberships.
   Skip an entire rule if its target or any join conductor is unavailable.
   Mark the affected conductors and set `Component::incomplete` on components
   containing them. A declaration accepting an affected conductor or attached
   to an incomplete component remains uncertain.
   `uncertain_sources` lists scene source IDs, including sources that may be
   irrelevant to a given query. Check `skipped_conductors`, `skipped_rules`
   and `missing_rules` before interpreting an empty result. An unavailable chip
   operand or an unbounded result with no finite representation stays unresolved.
   The lower bound may still be useful. Never infer isolation from an incomplete
   optimistic graph. `unresolved()` summarizes the pair, not a violation count.

## Bounded viewer queries

Construct `Search::new(ctx, &connectivity, upper)` once per endpoint and
retain the prepared I-04 layer indexes. Call
`query(ctx, conductor, &window, max_hits)` with a closed seed box, including
a degenerate cursor point. The result contains sorted unique component
indices in the selected endpoint. Follow the component's block indices for
the full highlight, including off-screen detours. A lower miss with a
possible-only upper hit is unresolved. `Status::Unresolved` also marks
missing rules, affected conductors or incomplete or unstable hits.
An unrelated skipped conductor leaves the local answer intact. A hit cap
counts blocks after exact filtering and before deduplication. Charge candidate
reads before access and reserve work for sorting before publishing any result.

Supply a fresh finite `GeomContext` per interactive budget or share a context
for a cumulative limit. Graph construction itself requires a complete scene
and can exhaust the budget before search. Work, vertices, scratch bytes,
exact-number bits, GDS records and bytes, and expanded occurrences use u64
limits. An allocation reservation or work failure returns `Error::Limit`
with a `limit:*` identifier. Do not publish a partial highlight as complete.
A cancelled query can be repeated against the same immutable graph.

## Assertion assessment before waivers (PR2a)

`evaluate_assertions(request, level, bindings) -> Result<Assessment>` accepts
the same GDS bytes, E.3 evidence, logical root and limits as extraction.
It performs the same physical preflight. Its output is an intermediate
assessment for an independent checker. Consumers must wait for waiver
resolution and report completion before publishing a final check verdict.

* `CheckLevel::Full` schedules every logical occurrence. `Depth(k)` and
  `Auto` schedule only the checking top. A child with `check_flatten=true`
  forces expansion from a visible parent without consuming depth. Logical
  ownership, placement identity and child assertion counts remain intact.
  `Depth(0)` therefore still sees forced geometry. A hidden ancestor stops
  expansion even if a deeper child is marked.
* Auto uses a deterministic bottom-up DAG cost. Start at one plus source
  shapes, pins and devices. For each reference add its multiplicity times
  one plus the child's cost. Saturate at 65. Expand if multiplicity times
  child cost is at most 64, or force expansion for a marked child. The
  `decisions` vector records the parent occurrence, sequence, multiplicity,
  cost and action for each visible parent's placement.
* The walk retains interfaces and counts logical array elements even across
  a cut. Hidden internal polygons do not enter the known graph. Project
  conservative layer envelopes at the cut. An incomplete dependency yields
  an unchecked result. Isolation can rely on a hidden pin interface when
  all relevant hidden envelopes are already covered by known material and
  there are no hidden net declarations. The occurrence limit counts roots
  and expanded or forced copies. For depth and auto checks, the interface
  walk has a separate cap of `max(100_000, limits.occurrences)` and shares
  the work budget. Both counts accumulate across roots. A limit failure
  returns an error without a partial passing result.
* Each `Instance` identifies its occurrence and the zero-based assertion
  ordinal within its E.3 generation. Follow parent indices in `occurrences`
  to reconstruct the placement sequence, array indices and optional
  `flatten_copy` ordinal. Zero is a valid copy ordinal. Preserve
  `skipped_subcell_assertions` separately. The three preliminary states are
  satisfied, violation and unchecked. A violation can also have an unchecked
  remainder. `Selected` is exact, a closed integer interval or unknown.
  `Mark` preserves area, segment, point, component or dangling declaration
  geometry, or a positionless expectation or parameter mismatch.
* The ten classes are keepout, width, space, enclosure, symmetric,
  inside_ring, connected, isolated, param_match and count. Selection programs
  run on an explicit stack with exact or possible geometry and object sets.
  A repeated child net map applies from the subject outward. Electrical
  checks use local subjects and whole-top graph membership. A known mixed
  pin target raises E16-2 with its E.3 source position and placement context.
  For I-00 text locations the numeric root is the zero-based index in
  `source_inputs.roots`. An empty span denotes unavailable byte offsets.
  Pass-through assertion paths remain unchecked.
* Hidden projections share their first opaque ancestor's per-layer envelope.
  Device geometry uses the explicit region, otherwise the sealed cell bounds,
  then local terminal declarations. A cancelled rotation does not remove
  uncertainty inherited from an opaque ancestor.
* For B.2 use only genuine edges inside the expanded search window.
  Exclude adjacent edges of the same contour. Intersect or subtract the
  whole projected strip, remove the shadows of blocking components, and
  classify the remaining witnesses against the original window. Normalize
  marks in area, segment and point order. The threshold is strict.
* Direct parameter snapshots need no reader. For device comparisons,
  pass `None` to use the embedded reader and E.3 correspondence. A caller
  may supply a `BindingSource` for an online comparison using the same
  frozen snapshot and rounding policy.
  Occurrence zero carries `logical_root_id: Some(id)` for the current E.3
  root. Descendants carry `None`. Distinct roots can reuse a generation.
  Resolve each incoming edge by parent generation, `placement` (E.3
  `place_seq`) and `flatten_copy`. A string devmap value names a device in
  the parent scope. Continue across explicit mappings, stopping at the
  first unmapped edge. At the root consult `top_netlist_binding.devmap` before
  local declarations. Subcircuit placements provide the scope for relative
  names. A device-valued leaf `inst` is a fallback only when there is no
  explicit mapping or local `netlist_dev`. It never prefixes an explicit
  device reference. Multiple entries require an explicit
  selector, even for repeated references. The selector must identify one
  associated candidate. A missing member leaves the comparison unchecked.

  `Binding::steps` is `Cow<'a, [BindingStep<'a>]>`, where a step is
  `(Cow<'a, str>, Option<Num>)`. Static adapters can borrow the slice.
  Dynamic adapters can own composed steps and names without borrowing
  the caller's transient selector. Prefix a relative path only with
  matching subcircuit views in the same logical netlist, retaining the
  index of each array element. Sections 13.3.4 and 14.2.1 require this
  composition even when the child received a standalone definition.
  The embedded resolver follows per-element mappings before common
  mappings, including indexed instance paths and typed `steps`.

  The provider returns a root and ordered steps on `Readers::Opened` or an explicitly
  single-dialect `Readers::Single`. Use `Opened` for an undeclared dialect.
  Its controlled read compares every surviving interpretation. The caller
  owns the manifests for the assessment lifetime. Missing or ambiguous
  bindings and absent members give unchecked results. Read the exact key
  `"count"` via `View::count()`. All other keys, including `"m"` and
  `"Count"`, go through `View::param(key)`. Read only the selected keys.
  Integer and exact rational values compare by mathematical value in
  device reads, direct snapshots and waiver filters. This also applies to
  nested list elements, tuple keys and dictionary values. Booleans remain
  distinct from integers.

* Absolute angle and scale follow the reading root and W11 composition.
  Opposite rotations can cancel exactly. Interval addition can retain
  uncertainty for cancelling translations under rotation. Keep outward
  bounds when refinement cannot decide a grid crossing. See the
  [recorded reference differences](../crates/laylark-check/ISSUES.md).

## Check termination and totals

The following rules apply to embedded and borrowed readers at every level.

| Event | Result at the command boundary | E.4 behavior |
| --- | --- | --- |
| E16-2 or deferred E14-6, E14-7 or adapter diagnostic | Check abort, exit 1 | Return an `Ok` report with only the affected top incomplete. Continue the other roots. |
| Resource limit | Resource abort, exit 2 | The incomplete-report APIs return a failure and preserve finished roots within the diagnostic budget. |
| Corrupt or unsupported evidence | `invalid_evidence`, exit 4 | Reject before publishing verdicts. Expected and unvisited counts are `unknown`. |

For a deterministic check abort, discard all tentative verdicts and waiver
hits for that top. Keep `expected_instances` and set `unvisited_instances`
to that number. Set `completed_instances` and all four state counts to zero.
Keep the full `by_statement` ledger. Each row retains the execution count,
skipped count and unexecuted flag. Its `instance_count` counts completed
verdicts and is zero, as are all four state counts. Its `unvisited_count`
counts every scheduled occurrence, even those provisionally evaluated
before the failure. The sum equals `summary.unvisited_instances`.
Preserve actual skipped and unexecuted counts. `abort_location` identifies
the triggering assertion. For a deferred read, the diagnostic carries
the original code and kind, `loc` and `laylark_loc` for the assertion, its
placement context, `instance`, `param`, and the netlist root index, file,
line and column in `extra`. The message retains I-11 dependency and dialect
details. The lower-level `evaluate_assertions` returns the original I-00
diagnostic with the assertion as a related location.

Use `state_totals(&report)` to add the four counts from completed tops only.
The text renderer shows these totals for multi-top runs. E.4 keeps the
individual summaries in `tops`. A false overall completion flag requires
inspection of the affected diagnostics even when all totals are zero.

## E.4 reports and waiver audit

* `check_offline(evidence_bytes, gds, root, level, limits) -> CheckResult`
  runs with embedded readers. Pass `None` for all roots or `Some(id)` for one.
  On E.3 decode failure it can attach an incomplete E.4 with null
  `check_top` and `inputs_md5` because the input header cannot be trusted.
  A replay failure after decoding identifies each selected root.
* To reuse a decoded document or select a subset use
  `OfflineRequest::decode(evidence_bytes, gds, root, limits)`. The request
  owns the validated I-05 document and binds the original input bytes,
  including whitespace, to one E.1 MD5. Borrow `evidence()` to prepare
  frozen bindings. Use its `check_with(level, bindings)`, `check_all(level,
  bindings)` and `cache_key(level, config, waivers, bindings_bytes)` methods.
  Both the report's `inputs_md5.check_evidence` and the cache key retain
  that byte identity. The free functions below serve in-memory documents
  emitted by I-05 and use their canonical encoding.

* `check_assertions(request, level)` evaluates one configured logical root.
  `check_with(request, level, bindings)` allows a borrowed I-11 binding source.
  `check_all(request, level, bindings)` ignores the selected root and visits
  every logical root in E.3 order. Work, vertices and occurrence counts are
  cumulative. Assertions and quotas are isolated per root. The checker
  walks all logical occurrences, including hidden children, to build the
  reachable generation set. It counts registrations once per generation
  and scheduled or skipped instances once per occurrence. It first filters
  the top-level `unexecuted_assertions` by reachable `gen_id`, then groups by
  `(cell_source, loc)` and drops sites executed in any reachable generation.
  The generation-local compatibility list never supplies missing records.
* The additive entry points `check_with_incomplete(request, level, bindings)`,
  `check_all_with_incomplete(request, level, bindings)` and
  `check_roots(request, ids: &[&str], level, bindings)` return
  `CheckResult = Result<CheckReport, CheckFailure>` using the standard
  two-parameter result type. Each has an `OfflineRequest` method with the
  same arguments after omitting `request`. These methods preserve the raw
  E.3 digest. Existing entry points retain their original error behavior.
* `check_roots` ignores the configured single root. It validates a nonempty
  set of distinct logical root IDs before reading bindings, rejects unknown
  IDs and visits the selected roots in E.3 order with `config_selected`.
  It reserves 16 logical scratch bytes per borrowed ID. Validation work
  is bounded by the input scratch allowance. All selected roots share the
  same cumulative evaluator budgets as `check_all`.
* `CheckFailure { error: Error, report: Option<CheckReport> }` preserves
  the original error. On `Error::Limit` during evaluation, W13 can emit the
  attached incomplete E.4 document and return exit code 2. Completed roots
  retain their results. The interrupted root and any remaining selected
  roots receive `resource_abort` without provisional instances or waiver
  hits. Before enumeration completes, expected and unvisited counts are
  `unknown`. After enumeration they reflect the scheduled count. Auto
  summaries retain the actual visited generations and depth, plus placement
  decisions made before the limit (including a denied expansion). The
  policy aggregates these with earlier roots exactly once. An interrupted
  non-full enumeration leaves the skipped child count unknown. No abort
  enters the v7 cache.
* After the evaluator stops, a separate metadata budget charges one unit
  per 256 available scratch bytes. It reserves 64 units for the document
  and 256 per aborted root before construction. Variable metadata, including
  input digests and source positions, consumes additional units through the
  report value accounting pass before copying. No check or binding read is
  retried. I-05 also caps the full canonical encoding, including earlier
  roots and the final LF, at the smaller of its default byte limit and the
  scratch allowance remaining after root selection.
  If the diagnostic cannot be constructed or validated within the
  allowance, the report is `None`. Invalid selections and provider failures carry no report.
* The result is an I-05 `CheckReport`. Use `write_json` or `encode` for the
  complete canonical UTF-8 document. `completed` describes the traversal at
  the requested level. To determine the verdict, inspect each top's state
  counts, individual unchecked scopes and diagnostics. A mixed-net E16-2
  abort includes the primary position, top and path. No tentative units are
  published because future instances can change waiver attribution.
  Invalid evidence, invalid rules, host errors and exhausted budgets return
  errors. A caller must never substitute an empty successful report.
  E.3 `connectivity_md5: null` maps to E.4 `not_provided`.
  Malformed target syntax raises E16-4. Missing or unexpected
  `resolved_target` data is rejected by I-05.
  [Issue 4](../crates/laylark-check/ISSUES.md) tracks the frozen reference's
  empty source lists for some missing dependencies.
* Geometry intervals retain finite exclusions from an unbounded upper set.
  A finite coincident pair discards irrelevant issue provenance. An upper
  bound can disprove enclosure independently of the unknown remainder.
  Evaluation retains the exact affected area, including symmetry images,
  entire unstable inner components and distance-expanded measurement zones.
  The report and quota competition use this same extent and the affected
  segments and points, including window contacts of zero area. Independent
  boundary contacts survive even when another component overlaps the window
  in area. See [issue 5](../crates/laylark-check/ISSUES.md).
* E.3 validation covers class keys and placement handles. The checker also
  validates the waiver region, comparable filters, scope and array index,
  attaching E16-4 to invalid declarations that reach this boundary.
  Bare `name` matches only within the declaring occurrence. A descendant
  with the same name cannot be waived by it or make it ambiguous.
  Only `Cell:name` and `root:Cell:name` require ambiguity checks over the
  full descendant index before path filtering, including unscheduled
  assertions. Multiple matching definition triples make the waiver unused.
  `conflicting_sources` lists the distinct triples in root, file, cell order.
  `Cell` may be `DefClass.Method`. Match `root/path.lyk:Cell:name` directly.
  For `./path.lyk:Cell:name`, `resolved_target` must preserve the lexical
  root of the waiver, canonical file, defining cell and assertion name.
  For `@slot/path.lyk:Cell:name`, a registration override can change the
  root, file and top-level symbol or defining class. The assertion name,
  cell kind and any method suffix must remain unchanged. Inconsistent
  resolutions are `invalid_evidence`. Match the validated quadruple without
  reopening the mount graph. The audit retains both spellings.
  Class waivers use `cls` with optional comparable `params` and require a
  path or region. Parameters use effective coordinates and mapped net names.
  Regions and segments need positive-length contact or area overlap. An
  isolated point must be strictly inside the waiver window.
* Each waiver instance sorts hits independently by exact bounds, contours
  including holes, segments and points, then path (root, file, line, column,
  placement sequence, element and optional copy ordinal), statement, execution,
  subtype and the complete unit key. The quota applies to this order even
  when another waiver already covers a hit. Unresolved rivals can leave
  an in-quota hit pending. Only guaranteed suppressions enter `waived_by`
  and the complete suppressed geometry. A remaining confirmed violation
  takes priority over unchecked, followed by waived and satisfied.
* The audit distinguishes ambiguous targets, zero quotas, expired targets
  with no remaining declaration, unmatched paths or geometry, and matches
  with no violations. A possible pending hit prevents a false unused flag.
  E.3 has no wall-clock expiry field. The checker never consults time.
* `report(&doc)` renders deterministic text. `render(&doc, DisplayLimits)`
  sets per-instance and global detail limits plus a work budget. Defaults
  are 100 units per instance, 1,000 overall and 100,000,000 work units.
  Omitted counts appear per instance and in total. Display quotas cannot
  truncate the E.4 data or alter waiver accounting. W13 owns output sinks.

## Whole-root cache

`cache_key(&request, level, config, waivers, bindings)` hashes a versioned,
length-framed sequence using I-05 MD5. The selected root, level, geometry
and input limits, actual GDS bytes and E.3 digest participate. The offline
method uses the exact input digest described above. Version 7 invalidates
earlier verdicts that could omit a bound instance override or accept
contradictory schematic paths.
The evidence includes the rules, embedded waivers and netlist snapshots.
Pass stable configuration bytes and all additional waiver and binding
identities, including each participating reader manifest and correspondence
override. Use empty slices for absent inputs. These bytes partition the
cache. They do not register new assertions or load external files.

Use `CacheKey::digest()` to address caller-owned storage. The key borrows
the immutable inputs. On a miss use `key.evaluate(bindings)` to evaluate
once under its limits and receive the report plus optional entry bytes.
Incomplete reports have no entry. For a detached report, E.4 alone cannot
prove which limits applied. `store_report(&key, &doc)` therefore reproduces
the check with the key's original inputs and limits and compares the entire
document before admission. This compatibility path has no binding provider
and rejects every key with nonempty binding identity bytes.

When the caller needs a diagnostic report on a cache miss, call
`CacheKey::evaluate_with_incomplete(bindings)` directly. It returns
`std::result::Result<(CheckReport, Option<Vec<u8>>), CheckFailure>`.
It checks the single configured root once under the keyed limits and
preserves the exact E.3 digest. It never retries the check or binding
reads. A completed eligible check returns the same v7 entry as `evaluate`.
An ineligible report such as an E16-2 abort returns `Ok((report, None))`.

A check-time limit or invalid evidence can carry an incomplete report
within the diagnostic budget. Binding mismatches and failures in `eligible`
or `encode` preserve the original error with `report: None`. No error
returns an entry.

For either method, external bindings require nonempty identity bytes
and `Some(provider)`. Embedded replay uses empty binding bytes and `None`. A mismatch fails before evaluation or provider access. The host
must associate the supplied identity bytes with the correct provider.

The payload contains the key, a digest over the version, key and payload,
then canonical E.4 bytes. `restore_report(&key, bytes)` returns a miss on
truncation, corruption, a stale key or failed validation. Encoding and
restoration each require the payload byte count to fit the keyed work
limit. A matching header with insufficient work returns `Error::Limit`
before hashing or decoding its payload. Admission checks
the root, selection mode, level, evidence and GDS bindings, completion,
diagnostics and visited counts. A restored report retains all four states.
Never infer success from a cache hit. Use trusted storage for this local
optimization. E.1 digests detect accidental corruption and do not authenticate
an adversarial writer. Multi-root calls compute their per-root audits afresh.

## Diagnostic and command boundary

* Invalid physical evidence or a failed geometry preflight is an incomplete
  check (exit 4). Keep resource aborts distinct. Direct invalid rule inputs
  report E15-1 or E15-2. E15-3 belongs to the evaluation phase.
* `visible_connector` tests one directed edge pair using strict distance,
  ordered closest points and I-04 segment coverage. Inner visibility requires
  containment. Outer visibility excludes intervening interior. Adjacency
  exclusions and testing the full parallel strip belong to the assertion caller.
* W13 owns argument parsing, input acquisition and output sinks. Reserve
  `assert` for E.3 plus final GDS and `report` for an I-05 `CheckReport`.
  W13 registers commands separately. Keep output and exit-code policy at
  the command boundary. The report always carries the design-intent disclaimer.

## Verification and review

The fixture generators use `tests/v02.py` to project the frozen single-root
prototype onto schema 0.2. The projection recalculates identities and hashes
while preserving geometry and verdicts. For E16-2 the prototype omits
statement rows, so the projection reconstructs them independently from E.3. Rust integration cases in
`tests/assertions/v02.rs` exercise the new semantics directly, including
multi-root replay and ordinary, aborted, mixed and invalid report decoding.

Run `python -I -B tests/oracle.py --klayout` in the crate for a read-only
comparison. Without KLayout omit the flag. The Rust test replays both
endpoints from the checked-in file with no Python dependency. Its comparison
covers ordered component boxes, conductor multiplicities and effective
labels. It excludes assertion outcomes and report fields. Run
`python -I -B tests/assertions.py --schema` for the separate assessment
fixture. It validates the reference E.4 reports against I-05 Draft 2020-12
and projects pre-waiver outcomes at full, zero, one and auto. Rust compares
the root, skipped count, instance path, declaration site, class, selected
cardinality, preliminary state, mark count, boxes, areas, dangling counts
and mixed unchecked remainders, or the abort code and source location.

`python -I -B tests/reports.py --schema --rust <reports.jsonl>` compares
all E.4 bytes with the projected reference for every root and level. Generate
the Rust JSON lines with the native `complete_reports` test and a fresh
`LAYLARK_EQ_DIR`, under `laylark-check/reports.jsonl`. The one depth-zero
opaque envelope difference in [issue 3](../crates/laylark-check/ISSUES.md)
requires the full-walk scope with the requested depth. The test also
checks that the reference still exhibits the documented failure.
Add `--incomplete <LAYLARK_EQ_DIR>/laylark-check` after running the
assertion tests to compare the full-level occurrence abort in both
selection modes byte for byte and validate each document. The script requires either `--rust` for differential verification or
`--reference-only` for a labelled reference self-check.
Run `python -I -B tests/assertions.py --scope` for the separate window,
hidden-layer and ring-source probes. `python -I -B tests/waiver_identifiers.py`
verifies the cell and method identifier table against CPython 3.11
`str.isidentifier()` with Unicode 14.0.0. The Rust checker needs no Python
runtime or additional dependency.
The equality records include complete E.4 bytes, a cache entry and rendered
text in addition to the pre-waiver assessment and connectivity records.

- [ ] W17 and W20 confirm shared query lifetimes, budgets and incomplete states.
- [ ] W13 confirms the command and diagnostic boundary.
- [x] W21 supplies the E.4 report, waiver audit, rendering and cache boundary.
