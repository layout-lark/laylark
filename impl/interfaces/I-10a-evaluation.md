# I-10a In-process evaluation

| | |
| --- | --- |
| Status | Laylark 0.2 |
| Provider | W15, `laylark-eval` (L4) |
| Consumers | W13 CLI, W17 WebAssembly, W19 LSP, W20 local service, W24 import verification, W07 conformance, W16 queries |
| Machine-readable part | [Public API](../crates/laylark-eval/src/lib.rs) and [borrowed values](../crates/laylark-eval/src/value.rs) |
| References | Spec §§1–18, 20, appendices A, E, I. Design [toolchain](../../docs/design/toolchain.md) §§2–4 and [evaluation record](../../docs/design/eval-record.md) §§2–5 |

## 1. Available now

```rust
fn evaluate(host: &dyn Host, config: &Config) -> Result<Evaluation, EvalError>;
fn evaluate_with_budget(host: &dyn Host, config: &Config,
    accept: &mut dyn FnMut(Usage) -> bool) -> Result<Evaluation, EvalError>;
fn evaluate_with_events(host: &dyn Host, config: &Config,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic])) -> Result<Evaluation, EvalError>;
```

These synchronous functions load modules and finalize all classes in a fresh run. `evaluate` accepts
every reservation within the local ceiling. All three return a read-only root `Module`, `Usage`,
`warnings` and ordered `events`. `Print(String)` holds one complete
print record without a line terminator. `Warning(usize)` indexes the accompanying
warnings. The synchronous observer sees the same events and the warnings so far, including
effects before an error. The observer cannot influence the result. `Module::get` includes file-local bindings for inspection.
Borrowed `Value` views cannot mutate the graph. `member` observes finalized class members.
Class lookup follows C3 and omits abstract placeholders. `function_name` and `default_value`
inspect the effective function of a saved method, including inherited default promotions. `type_name` distinguishes `int` from `num` even when `as_number` returns an integral
[I-02](I-02-numbers.md) rational. Dictionary `entry` follows insertion order and preserves
the original representative key. A module result cannot be submitted as a layout.

### Mounted roots

Use a stable [I-01](I-01-host.md) snapshot for each call. `Config::new(path)`
mounts the parent directory of a host `VPath` as `workspace`. For an explicit
assembly, fill `Config::roots`, `entry_root`, `entry_file` and optional
`entry_name`. `Config::entry_path()` joins the entry locator to its host root.
The [Rust types](../crates/laylark-eval/src/assembly.rs) separate logical
identities from host capabilities.

| Field | Meaning |
| --- | --- |
| `roots` | A `BTreeMap<String, MountedRoot>` keyed by logical root ID. Start each value with `MountedRoot::new(host_root)`. |
| `label` | Optional display string. |
| `mounts` | Local slot to target root ID. Cycles in this table are allowed. |
| `gds_names` | Ordered `Vec<GdsName>` with unique nonempty patterns and templates supporting `{name}`, `{{` and `}}`. |
| `load_overrides` | `Vec<LoadOverride>` with caller root, optional caller file, source path and symbol, and target root, path and symbol. |
| `netlist_map` | Logical name to `NetlistOverride`. Optional authorized search roots are host `VPath` directories. |

The generation pipeline follows §18.5.1.

1. Check the entire assembly and both physical entry locators when applicable.
   Check binding shape and physical containment first, then all single-cell
   declarations. A declaration error reports the field pointer before any
   prelude execution. Omission and explicit `None` differ for source entry
   keywords `libname`, `units`, `gds_header` and `netlists` (`E5-4`).
2. Verify and execute the embedded appendix I.2 prelude (UTF-8 LF, 1,191 bytes,
   MD5 `7095291bba5ab78d7a3f0021c7bbeb1b`). Its sole export is `BaseTech`.
   Load reachable modules depth first, freezing each once per logical identity.
   Only `laylark_0_2` is supported. Other markers give `E1-1`.
3. Finish all classes in definition order across the graph, including unused imports.
   Check completeness, types and overrides, run concrete initializers in C3 order,
   then freeze attributes.
4. Select the requested entry or resolve the single-cell target and technology.
5. Reject abstract implementations, check all purely abstract cell dependencies,
   then validate standard members. A concrete cell dependency is checked when
   called. Interfaces use nominal class identity.
6. Validate every external netlist override, even when no netlists are declared.
7. Pre-read every declared logical netlist and capture the transitive snapshots.
   Only then may the selected entry or synthesized call execute.

Each `load` executes at its statement. Normalize local paths relative to the
calling file with a leading `./` in the lookup key. Cross-root paths retain
`@slot/`. Override source paths are relative to the caller root. Match
`(caller_root, caller_file, from_path, from_symbol)` before trying the same
key with `caller_file = None`. A hit selects `(to_root, to_path, to_symbol)`
in one hop. Otherwise a cross-root request checks the local mount and then
private path segments. Resolve all items before visiting distinct modules in
first-appearance order. Check physical containment and cycles before reusing
a frozen module. Preserve the original lookup path for host reads after
checking the resolved target and its metadata in the selected overlay layer.
Bind exports left to right after all targets finish.
See [chapter 4](../../docs/spec/04-modules.md) for privacy and path syntax.

For the entry-free domain loader see [I-10](I-10-load.md). Both surfaces
support `Module::members()` for all local names and `Value::members()` for
effective concrete class members. `attributes()` also
exposes abstract slots. `as_layer()` borrows the I-08 layer with the exact
`number()`, signed `datatype()` and optional `physical()` pair. Use
`signature()` for effective formals, defaults and source spans.

### Language slice

- Ordinary functions and lambdas capture lexical slots. A call evaluates the callee and
  arguments in source order, including expansions. It binds the signature before applying
  type checks. Defaults execute once at definition. Calls into loaded modules use the
  defining program and environment. Frozen closures, saved methods and defaults keep the
  same mutation rules as other module exports.
- Blocks support return, conditional branches, for/while, break, continue and unpacking.
  Comprehensions have a separate scope and evaluate the first iterable outside it. Active
  iteration protects mutable inputs, including during key callbacks.
- Values include ordered sets, exact ranges and element views. The evaluator supports
  slicing, repetition, augmented assignments, core operators, formatting, A.2 builtins,
  core container methods and A.3 numeric conversions and rounding. Unicode indexing
  counts scalar values. `isdigit` accepts decimal and digit characters, excluding numeric
  fractions. Whitespace splitting, stripping and `isspace` include U+001C–U+001F.
  Other character properties and mappings use the pinned Rust toolchain. Full Unicode
  15.1 parity, including Greek extended titlecase (Lt), and non-identifier field names
  in `str.format` remain open.
- Primitive, union, optional, fixed/variadic tuple and generic list, dict and set contracts
  check writes through aliases. Direct literals and comprehensions retain source edges
  for contextual labels. Expansion carries existing labels only. Explicit typed
  constructors make shallow copies. A subscripted constructor is a first-class value
  of kind `type`. Both `str` and `repr` produce e.g. `<type list[Box]>` per §2.3.4.
  The frozen prototype accepts the subscript only in a direct call and rejects a saved
  constructor with `E2-2`. The differential driver checks this distinction explicitly.
- Ordinary classes have identity, C3 linearization and no instantiation. A class body
  reads previously assigned local members unbound, then module or predeclared names.
  Methods resolve free names outside the class. Reading a function through a class
  binds the receiving class even for inherited functions. Previously bound methods
  retain their original receiver. Static annotations follow the I-09 type reference,
  including lexical shadowing of `BaseTech`, self types and qualified names.
- Each receiver has separate effective member values and signatures. Check all defining
  ancestors. Parameter types are contravariant and return types covariant. For `*args: T`
  and `**kwargs: T`, widening the element annotation from `int` to `num` is valid
  under §3.7.5. The frozen prototype compares packed container types and reports
  `E3-13` for this case. Check inherited
  defaults against the stored value and its original literal site without evaluating
  the expression again. Overrides retain the last effective binding location and related
  ancestor locations. A saved method picks up its receiver's contract only while its raw
  function is still selected. The prelude's own initializer checks DBU and grid. Its
  empty `layer_map({})` is available as a read-only value.
- `Config::new` leaves `extra_builtins` false. The frozen A.2 registry omits `sum` and
  `isinstance`. Opting in adds `sum(iterable[, start], /)` and `isinstance(x, type, /)`
  for core type names and classes. The latter checks runtime kinds and C3 ancestry without promoting `int`.

### Naming and identity

`gds_names` applies to a module-level cell in its defining root after the default
name template expands. Exact matches precede the first matching wildcard rule.
Explicit call names and class methods bypass renaming. Re-exports and callbacks
retain the original cell identity. H2 `arg_hash()` uses the canonical file and
definition name with bound arguments. Class identities in that text also omit
root IDs and labels. See [§11.1](../../docs/spec/11-structure-names.md).

### Generation and verification

Use `generate` for a full entry or single-cell call. The three existing `evaluate*`
functions retain the cold module contract, including W07's unsupported-decorator result.

```rust
fn deliver(host: &dyn Host, config: &Config, options: &GenerateOptions)
    -> Result<Delivery, EvalError>;
fn deliver_with_events(host: &dyn Host, config: &Config, options: &GenerateOptions,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic])) -> Result<Delivery, EvalError>;
fn generate(host: &dyn Host, config: &Config, options: &GenerateOptions)
    -> Result<Generated, EvalError>;
fn generate_with_events(host: &dyn Host, config: &Config, options: &GenerateOptions,
    accept: &mut dyn FnMut(Usage) -> bool,
    observe: &mut dyn FnMut(&Event, &[Diagnostic])) -> Result<Generated, EvalError>;
```

- `GenerateOptions::default()` selects the sole entry in the requested file.
  Set `Config::entry_name` to choose among several. For a single-cell run,
  start with `Config::default()`, populate its roots and leave the ordinary
  entry fields unset (empty strings and `None`). Set `GenerateOptions::single_cell`
  to a `SingleCell` with `root`, `file`, `cell`, `tech: Tech { root, file, class }`,
  exact `dbu` and `grid`, ordered `args` and `kwargs`, optional `name` and
  `netlist_binding`, and optional `ArgumentValue` fields for `libname`, `units`, `netlists`
  and `gds_header`. Load the cell graph before the technology graph.
  `ArgumentValue` keeps integer and rational kinds separate, including inside tuples,
  lists and ordered dictionaries. Supply sets with `Set`, exact layer pairs with
  `Layer`, element or key/value labels with `Tagged` and configured netlist views
  with `Netlist`. A view starts at a declared logical name and follows ordered
  `ViewStep` fields, keys and indices through the same I-11 accessors as source code.
  Check single-cell grid consistency before loading.
  Default its library name to the generated structure name. A supplied
  `NetlistBinding { netlist, subckt, netmap, devmap }` is committed by the
  synthesized placement after the cell returns. A body error takes precedence
  over a missing logical name, subcircuit or mapping target (`E14-4`).
- Process original ordered decorator operands. A repeated or unknown keyword and
  `**` fail before evaluating that operand. Capture headers and tech at definition,
  finish classes globally, then bind the implementation and invoke the selected target.
  Class writes now fail with `E2-6`. Restrict `tech()` to declared interfaces in cells.
  `DBU` and `GRID` require an entry context. Argument snapshots preserve cycles,
  aliases, insertion order, representative keys and type labels. Resolve templates
  with their I-09 field trees. The selected target must submit at least one root.
- `Generated` owns `evaluation`, assembled `gds` bytes, `roots` in submission order,
  representative `structures` in assembly order, `placements` grouped in that order
  and `cache_hits`. Preserve names as bytes. Placement identities contain the source
  sequence, optional flatten copy and array member. They are local to generation.
  Staged bytes and builders are private. A failure publishes no partial GDS.
- `gds_search_paths` follows the defining module directory. Require logical and
  canonical paths under the appropriate boundary. Cache immutable source bytes by
  canonical path. Validate declared MD5 and bind root, prefix, rename, layer map
  and source DBU before mounting. Read pages and oversized elements by hash.
- `cache` defaults to false. Reuse is confined to one evaluation of one immutable
  host snapshot with fixed prelude, implementation, grid and policy. Keys include
  definition, flatten flag, effective name, explicit name presence, typed argument
  graph and ordered I-11 relative keys. Each key shares an immutable snapshot
  of loaded file bytes and logical identities, version, resolved symbol edges,
  ordered naming rules, routing tables and netlist fingerprints. This covers
  the transitive closure conservatively. Display labels are excluded.
  When netlist rounding is enabled, include each view's logical input,
  subcircuit and indexed instance path, including views in nested containers.
  Equal rounded values can have different event histories.
  Recheck the resolved waiver targets of the entire generated subtree on
  a hit. Calls from defaults and template expressions bypass reuse.
  Publish a cache entry only after allocating its structure value. Object identity
  may conservatively reduce reuse. Mount keys
  include canonical source, digest and options. A hit produces a fresh occurrence,
  accounts for language steps and geometry work and re-emits warnings with the
  current call prefix. Body prints occur only on execution (§5.4.2).
- `measurement_default` is an optional grid and rounding pair. Omission selects
  exact measurement. Explicit paired arguments take priority. A rounding direction
  alone overrides the configured direction and requires a configured grid. A grid
  alone always fails with `E3-8`. Invalid measures give `E6-5` and unrepresentable
  exact roots give `E6-7`. Preserve
  `None` versus a zero `num`. Convert area receivers for `grid_sites`, promote scalar
  size and pitch, default origin to (0,0) and label even empty results `list[Box]`.
  `contours`, `edges` and `texts` produce ordinary lists without type labels.

### Evidence and diagnostics

Use `deliver` to request the three typed [I-05](I-05-evidence.md) products. On
success `outcome` holds the generated library. `manifest` (E.2) and `evidence`
(E.3) are present and bind its exact GDS digest. `report` (E.4) binds those two
canonical UTF-8 encodings, including the final LF. A language failure or resource
abort during evaluation keeps the diagnostic in `outcome` and publishes only the
failure report. The outer error covers infrastructure and encoding failures.

`deliver_config(host, json, resolve)` accepts an E.5 UTF-8 byte slice and a
borrowed `Fn(&str) -> Option<VPath>`. Resolve directory strings against the
configuration directory or CLI working directory using authorized host
capabilities. Return `None` for a denied path. I-05 `PendingConfig` checks
duplicate keys and assembly shape up front and defers the external override
table to step 6. In JSON, `pos_args` maps to Rust `args` and `args` maps to
`kwargs`. Use the typed API for tagged containers and netlist view recipes.

E.4 records `config_precheck` with the stage, step, RFC 6901 pointer and
`placement_path = "not_applicable"`. Assembly errors include `E4-10`, template
syntax `E11-5` and invalid single-cell declarations `E5-4`. Step 6 errors use
`E14-1`. Missing technology and output digests use `not_applicable` and
`not_generated`, respectively.

Use `deliver_with_events` when a caller needs output before an error. It takes
the same reservation and observation callbacks as `generate_with_events`.
The observer sees prints and warning indexes in execution order, including
effects that precede a failing `outcome`. The supplied diagnostic slice
already contains the indexed warning. On success the same events are also
available in `outcome` through `Generated::evaluation`. Consume one stream
to avoid displaying events twice. `deliver` uses the same path with a
permissive reservation callback and a silent observer.

E.4 diagnostics preserve the ordered text locations from I-00 `related`
when present. Each has a file and one-based line and column. Notes and
file-only related sites stay on the original diagnostic because the E.4
related-location schema requires text coordinates.

The generation path supports `sel`, chapter 16 assertions and waivers. It
evaluates argument expressions under a read-only guard using the allocation
boundary at the call. Existing mutable containers give `E16-1`, frozen containers
retain `E2-6`, declarations and placement give `E3-6`. Readback and mutation of
new temporary containers are allowed. Capture executed sites, skipped sites
(including a literal empty name), parameters, scope, direct placement paths
and connectivity declarations. W21 independently interprets these records.
No check verdict is implied by a successful delivery.

Mark an assertion as attempted before evaluating its arguments. Resolve aliases
in statement order and inspect a lambda body only when entered. Only an
authorized leaf device or nonempty string can designate a netlist target.
Resolve named layer references against earlier definitions and combine
nonempty blocker lists in source order with balanced unions. Derived layer
expressions support `grow(dx, dy=None)` and `shrink(dx, dy=None)` using
the same validation and deferred operations as `layer_grow` and `layer_shrink`.
A run interns derived layers by exact ordered structure. Named definitions
can be keys in typed dictionaries and sets. Anonymous expressions remain
unhashable. Each E.3 top-level expression numbers completed anonymous
operations from zero in left-to-right postorder. Repeated equivalent nodes
use local `expr_ref` references. The evaluation budget covers stored nodes,
traversal and the resulting evidence.

Assign reachable generation identifiers in ordered root DFS. Preserve separate
logical occurrences of a cached subtree even when physical master names merge.
Assembly diagnostics retain the placement chain from the submitted root.
Sealing errors use the original positive placement or flatten call site when
I-08 supplies a placement sequence. Record external layer use per definition
and element kind, including explicit drops. Combine GDS observations by
resolved root, canonical file and effective mappings. A hit replays the
individual call sites. All three products use schema version `0.2`.
E.4 lists mounted roots, loaded source digests and the bound implementation
file and class. Normalized overrides sort by caller root, file, path and symbol.
The external netlist table sorts by logical name, with opaque directory labels.
Empty tables are omitted. E.3 records lexical locations with root IDs, the
owning `cell_source`, generation-specific unexecuted assertions and resolved
targets for `./` and `@slot/` waivers. A waiver may refer to an unloaded file.
E.4 groups unexecuted statements by their lexical `loc.root`, including
helpers whose owning cell belongs to another root.

Only declared netlist names are available to `netlist(name)` in the entry body.
An override replaces the whole declaration. I-11 captures every effective
netlist with file identities `(root_index, rel_path)`, original bytes, MD5,
include map and `h_nl_md5`. `GenerateOptions::netlist_rounding` supplies the
positive `sqrt_floor_to` grid. E.3 stores this policy in
`lenient_netlist_rounding` (an empty object for other lenient runs, null in
conservative mode). E.4 records actual parameter and count rounding in order,
including observations before a deferred error. Cache probes stay silent.
Netlist diagnostic paths use the grant label `netlist_<index>` and a relative
file name. Failed reads retain the available file digests and identify the
failed lookup with `read_failed` and its diagnostic.

### I-06 recording and verified replay

```rust
fn record(host: &dyn Host, config: &Config, options: &GenerateOptions)
    -> Result<Recording, EvalError>;
fn replay(host: &dyn Host, config: &Config, options: &GenerateOptions,
    previous: &Recording) -> Result<Recording, ReplayError>;
fn replay_interval(host: &dyn Host, config: &Config, options: &GenerateOptions,
    previous: &Recording, request: TraceRequest)
    -> Result<laylark_record::prov::CompleteProvenance, ReplayError>;
```

`Recording` owns `generated`, `manifest`, `evidence`, `report` and
`sidecar` (LLRC, `laylark-record/1`). Only a successful run publishes the
bundle. Call `deliver` when the failure report is the requested product.
Pass `&recording.sidecar.as_slice()` to I-06 `Sidecar::open` with an explicit
metadata budget. Check the GDS length and MD5 before using GDS ranges. The
content index addresses immutable segments, pages, raw blobs, source text,
arguments and annotations. It retains GDS backing for matching nonempty
output segments. Trials are packed too. All reference pages use companions.
Use the resident graph and the kind 10 identity map for occurrence queries.
Generation numbers follow reachable DFS and trial numbers follow the seal
sequence of all language calls. Entry owns cold 0. Imported structures
have no synthetic cold call. Kind 11 routes join argument placements and
flattened references to the actual producer, including cached donors.

Use logical file paths and zero-based statement start bytes for resident
statement IDs. Source positions include one-based line and column. Helper
frames are local to the generating call. Exact language bounds and raw
declarations are independent of the segment page bounds. Reference
coverage stays conservative (`Unknown`) where no transformed bound is
supplied. Never use the declaration to cull geometry.

W15 encodes version 1 payloads in I-05 JSON with a final LF. Argument
snapshots identify formal names and a breadth-first sequence of typed
values, container lengths, tags and back references. Mapping keys precede
values. Structure leaves index an occurrence-specific slot vector. Keep
the display projection separate from typed data. Node annotations include
the signed special-layer and opaque shapes, envelopes, pins, assertions,
waivers, devices and logical identities of empty copies. Empty copies have
no donor physical ordinal. `empty_events` records the insertion offset, placement and copy
indices, position and stack IDs, signed layer, contributing cuts and any flatten
transform. Imported arguments keep their slot and refer to the original mount
site. The header extension `w15_events_v1` names a
packed BLAKE3 blob containing bindings, technology, netlist snapshots and
the expanded ordered warning stream with cold owners. Template evaluation belongs
to the named call. Diagnostic paths use logical root ordinals in first-use
order across warnings. Debug prints remain
in the ordinary evaluation log and are excluded from equivalence (§19.4).
Version-specific evaluator representations are private to W15. Independent
checking uses the separate E.3 document.

A portable call digest includes the source and technology context, definition
position, explicit naming, name bytes, typed arguments, segment and ordered
child digests. Calls with occurrence-bound arguments or imported descendants retain separate nodes, as do their ancestors. Identical
pages still share storage. Source dependencies conservatively include the
loaded project. The session evaluator uses its own exact cache keys.

`replay` executes again against the supplied host and settings. It accepts
either cache policy and verifies the complete sidecar, GDS and E.2–E.4
before returning. Preserve every Config field. The policy digest includes
the entry, mount topology, ordered name rules, external netlist overrides,
limits, extra builtins and the complete load override table. Changing even an unused mapping gives
`ReplayError::Mismatch` in both replay APIs. Paths use root roles and relative paths so a host can remount
a snapshot with different numeric IDs. The public root, structure and placement
lists must match. The original module and local observations (including usage,
debug events and cache counters) are checked against their original run. Their
values may differ between cache policies.
`ReplayError::Evaluation` carries an ordinary execution error.
`ReplayError::Mismatch` rejects changed products or an invalid query.
For `replay_interval` supply the graph node, cold occurrence, half-open
physical element range and I-06 `RerunIdentity` (segment address and
BLAKE3 of the default provenance bytes). The implementation replays the
entry cold. The recording retains the compressed default origin runs in memory.
Query them before copying arguments and loop bindings, including contributing
negative placements. `for`, `while` and comprehension iterations are zero-based.
A filtered comprehension preserves the source index. A `while` has no loop
target. The evaluator captures only contributing placements in the requested occurrence and
checks both addresses and the full bundle before releasing the trace.
Keep the evaluation, occurrence and interval with any cached answer.
A session must retain its immutable host inputs and the prior bundle
throughout the query. This API does not execute from sidecar bytes alone.

### Verification

Run `cargo test -p laylark-layout -p laylark-eval` from `impl/`. The
[assembly cases](../crates/laylark-eval/tests/assembly.rs) exercise mounted
roots, single-cell mode, staged errors, strict E.2–E.4 decoding, H2 vectors
and cache behavior on native and WASI. The opt-in `python -I -B tests/differential.py`
compares the common language subset with the frozen prototype. It checks
the older and current outcomes separately where the specification changed.
Run `python -I -B tests/schema.py` from the same crate directory for
independent JSON Schema, digest, snapshot and location checks.

## 2. Resource contract

All counters are deterministic, inclusive and independent of pointer width. `Limits::effective`
is the configuration after applying implementation ceilings. Applications can lower any limit.

| Field | Default | Rule for the module slice |
| --- | ---: | --- |
| `steps` | 1,000,000 | Statements, calls, iteration, range materialization, sorting, formatting, recursive equality, tuple key visits, C3 merges and class contract traversal |
| `depth` | 50 | Shared nesting ceiling of 50 for modules, blocks, expressions, targets, comprehensions, type checks and recursive value traversals |
| `number_bits` | 333 | Maximum reduced numerator/denominator width per I-02, capped at 1,048,576 |
| `memory_bytes` | 256 MiB | Cumulative logical reservations, capped at 1 GiB in this slice |

`Usage` exposes steps, logical bytes and completed user modules. Before a source read,
reserve 1,024 bytes plus 64 per source byte for input and syntax. Charge directory entries,
module inputs, arena objects (160 bytes plus scalar payload), lexical frames, container
storage, expanded arguments, class tables, MROs, effective signatures, output and warnings
as they grow. Charge every load override and external netlist override,
including unused rows, at 64 bytes per row plus 32 bytes per field and the
UTF-8 payload. Charge the retained E.4 tables separately by their actual
JSON values and keys. The E.5 memory limit accepts `memory_bytes` or `memory`
with `memory_bytes` taking precedence. Repetition checks the product in `u64` before allocating. Sequence repetition,
concatenation and materialized iteration reserve buffers fallibly with `limit:memory` on
overflow or allocation failure. Ranges store exact endpoints and length. Iterating a range
materializes its elements within the budget. Call depth consumes the shared nesting budget
through the call expression and body. Lexical frames remain resident for the run. The local check precedes `accept(proposed_total_usage)`. A false return
aborts with `limit:memory` without committing the proposed increment. The hook must be
deterministic, synchronous and non-reentrant. No OS memory query, timer or allocator-size
probe participates. These are logical charges for a first arena implementation. They
exclude fixed prelude source and syntax, host-owned buffers and transient library scratch.
Prelude execution consumes steps and arena reservations but adds no user module. This is not
a bound on process RSS. Current limits locate the rejected operation or input. Per-site
peak attribution, live release accounting and replay charges remain open before freeze.

Generation shares the logical byte ceiling with I-04 and I-08. Geometry charges
32 bytes per vertex, index build bytes and peak scratch. Its work ceiling is
1,000 times the step limit with saturating multiplication. The builder charges
placements, copies, element payloads and sealing through its synchronous hook.
Charge loaded external sources, netlist manifest bytes, generated pages, placement
identities and the output sink. Reserve snapshot queue and copied edge storage,
key lengths and payloads, and each retained property value before copying.
The session `accept` callback sees evaluator
reservations including earlier geometry and layout increments. Direct provider
charges use the common local ceiling. Host buffers, parser internals, temporary
allocations and in-memory blob store overhead are outside live accounting.
Depth guards cover cell calls and single-cell argument conversion. Input teardown
and cell argument copying traverse containers iteratively. Starlark-Go
`function-01-n03` reaches depth 50 (including expression and block frames).
Depth 49 aborts. Exercise both on a 1 MiB native test stack. Charge logical
generation records, assertion values, external record scans and replayed
occurrences. I-05 additionally enforces its own product size and nesting limits.

W17 and W20 must use the **same Rust execution, accounting and degradation code**. Their
hosts and configured budgets can differ. Pass the evaluator its share of the session
budget and consult the same coordinator from geometry, record storage, W16 and W26.
In the target live model prioritize the resident skeleton K and the sequential active
chain E. Reclaim cache C, reduce the display working set W and switch to raster when
needed. Reject only if essential K + minimum E cannot fit. Reduce speculative concurrency
first. A browser never falls back to a local service. W16/W26 own display policy.
Recording charges for source copies, graph and event rows, snapshots, pages,
payload encoding and the final byte buffer before publication. Logical work
includes visits to argument values and physical elements. A cache hit charges
cold subtree work, including GDS layer scans. Complete-tier capture consumes
additional steps and storage without changing graph work counters. The
caller's prior recording remains separately resident throughout verification.

## 3. Failure and publication

- `EvalError::Diagnostic` carries the original boxed I-00 diagnostic. Preserve kind, code,
  byte span, scalar line/column, suggestions and related locations. Module failures have
  an ordered `ModuleLoad` stack. Later phases use `EntryCall`, `Generation` or `Placement`
  per §3.6.3. Basic errors and `limit:*` resource aborts terminate the run without valid GDS.
- An invalid load path gives `E4-1`, private access gives `E4-2` and a missing slot gives `E4-9`.
  `Host` carries infrastructure failures such as I/O errors. `Internal` signals an invariant
  failure. `NotImplemented` is a development failure (CLI exit 3). Neither tooling nor
  conformance may translate it into an expected language rejection.
- Return warnings separately from the primary failure in the full run report. Use the event
  observer to retain warnings across failures. The caller owns I-00 rendering. Future interactive
  cancellation uses `run:cancelled` and drops staged outputs. Tolerant viewer data must
  be marked incomplete and must never be published as a valid delivery.

A cell that aborts can still contribute previously issued warnings and
attempted sites to E.4. At a very low memory limit, the remaining budget
can also reject construction of that failure report. In that case the outer
result is an error (for example `limit:memory`). Callers must handle an
absent report and never publish partial documents.

## 4. Remaining work before freeze

In-process generation reuse is local to one immutable input snapshot.
Complete-tier reruns currently rebuild the entry. Isolated node scheduling
and persistence of live cache entries across edits remain session work.
Propagate I-08 §6.2 limits on unresolved nonorthogonal readback. W17/W20 and W16
need a session retaining replay sources and storage leases beyond the call.

## 5. Producer questions before freeze

- **I-09**. Use `LoadPath` during statement execution and `LoadSymbol::local_name`
  against the owning resolution. Keep spans in the defining source.
- **[I-06](I-06-eval-record.md)**. §§3–5 cover the W15 handoff. Retain call
  ordinals and cold occurrences independently of shared nodes. W15 supplies versioned
  frozen slots and ordered warnings, accounts for cold work on replay, and transfers
  staged bytes and leases per §4.3. Missing companions cannot imply empty provenance.
- **[I-04 v1](I-04-geom.md)**. W15 binds and promotes arguments before `Measure::from_args`,
  supplies policy defaults, preserves `None` versus runtime `num`, and tags `grid_sites`
  as `list[Box]` even when empty. Share the job budget with geometry.
- **[I-05](I-05-evidence.md)**. Incremental MD5 suffices here. Agree on E.4/E.5 typed
  reports/configuration and a lossless argument representation preserving numeric category,
  container tags and representative keys. Exact mathematical text alone loses this information.
- **[I-08](I-08-layout.md)**. W15 consumes builder transactions, exact declared
  bounds, occurrence IDs, transformed readback, external mount, assembly and
  staged writing. Render a pin inside the pending builder transaction with the
  same geometry context. Preserve placement identities even across flattening.
  W15 still owns I-06 source joins and the versioned metadata encoding for replay.
- **[I-11](I-11-netlist.md)**. One `Snapshots` serves the selected entry. Preserve
  `OpenError::Host` versus diagnostics. Resolve observations through `Opened::read`.
  Numeric parameters are `num`, counts and indices are `int`. Reject the root and its
  collections recursively with `E5-1`. Strip parent binding authority on entry to
  a cell. Key relative views using ordered dialect and typed `cache_keys`, retaining
  controlled parameter states until a read requires their value.
