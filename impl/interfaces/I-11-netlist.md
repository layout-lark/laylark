# I-11 Netlist view

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W12, `laylark-netlist` (L4) |
| Consumers | W21 (independent checker), W15 (language projection and placement bindings) |
| Machine-readable part | [crate root](../crates/laylark-netlist/src/lib.rs), [parser](../crates/laylark-netlist/src/parse.rs), [host entry](../crates/laylark-netlist/src/open.rs), [cache identities](../crates/laylark-netlist/src/cache.rs) |
| Inputs | I-00 v1, I-01 v1, I-02 v1, I-05 E.1 MD5 |
| Normative sources | [chapter 14](../../docs/spec/14-netlist.md), [G](../../docs/spec/appendix-g-spice-cdl.md), [H](../../docs/spec/appendix-h-spectre.md), [20](../../docs/spec/20-errors.md) |

## Opening a netlist

Use one `Snapshots::new(&dyn Host)` per evaluation, shared across logical netlists.
W15 supplies `Input::new(&roots, path)` with canonical I-01 directory paths in
configuration order. For the default search list pass the entry root.
`Snapshots::open_declared` validates the authorized directories of every
`netlist_map` entry, then opens each declaration using the entire matching
override if present. Unmatched overrides never introduce new logical names.
Step 6 checks all external directories. Step 7 checks every effective search
directory after replacement, including source directories with no file hit.
Both stages preserve infrastructure errors as described below.
Set `dialect`, `section`, `md5` and `limits` as needed. The caller checks configuration
shape (E5-4) and rejects unsupported format names (E14-1). Omission is `None`.

`Snapshots::open(input)` resolves the main file against the roots. An include
first searches beside the canonical including file. Fallback searches all roots
and requires one physical file, just like main lookup. Compare authorized
hits with `Host::same_file` and retain the first matching root index.
`Host::resolve_entry` supplies the selected target's canonical name and length.
Reads and identity checks keep the original lookup path across overlay layers. A local
hit retains the including file’s root index. Each candidate and its real target
must stay inside its specific grant. Missing, ambiguous and
out-of-bounds files and malformed or mismatched main MD5 values give E14-1.
The MD5 check covers the original main bytes before decoding. Snapshots retain
the first successful read per physical file, including aliases. Reuse the
same host namespace until the evaluation finishes.

The return type of `Snapshots::open` is `Result<Opened, OpenError>` using the
standard two-parameter Result. W15 must preserve this distinction when
mapping to [I-10a](I-10a-evaluation.md).

| Failure | W15 mapping | Effect |
| --- | --- | --- |
| `OpenError::Host(HostError)` | `EvalError::Host` | Infrastructure failure (exit 4). Preserve the host kind, path and detail. |
| `OpenError::Diagnostic(Box<Diagnostic>)` | `EvalError::Diagnostic` | Preserve I-00 language or adapter diagnostics (exit 1) and resource aborts with their own kind. |

I-01 `Io` and `NoSuchRoot` propagate as infrastructure failures at resolution,
stat and read time, even for transitive includes and omitted formats. New
host error kinds default to this treatment. `Git`, `Escapes`, `LinkLoop`,
`NotAFile` and `NotADirectory` become E14-1. Only dialect-specific diagnostics
may exclude a reader. Host failures and resource aborts never enter
`Opened::excluded` and cannot be replaced by E14-7.

Both entries support file-local `simulator lang` changes. An included file starts
in the language of its include statement. Returning restores the parent language.
A switch to an unsupported language skips input until the next supported switch.
The byte-only `parse(path, bytes, dialect)` accepts self-contained main files.
It returns an adapter diagnostic for includes or named libraries requiring
host resolution or section selection. Neither entry consults the OS directly.

## Expansion evidence (14.1.3, 14.2.1)

- `Opened::manifest()` yields the complete logical netlist's ordered
  `Expansion` records. `manifests()` exposes each surviving dialect's sequence.
  Each sequence starts with the main file and follows includes depth-first.
  Repeated files and distinct sections of the same file remain separate.
  A cycle is an active pair of canonical path and normalized section.
- Each record retains the I-01 path, zero-based `root_index`, canonical
  `rel_path` within that grant, selected section, shared raw bytes and E.1 MD5.
  `Snapshots::reads()` enumerates first-read paths and raw MD5s for the
  evaluation, including successful reads by later excluded dialects.
- `Opened::h_nl` is the evidence digest. Feed the declared dialect and configured
  section as NUL-terminated UTF-8 strings, empty for omission. For each record in
  `manifest()`, append NUL-terminated decimal root index, relative path, normalized section (empty
  when absent) and decimal byte length, then exactly that many raw bytes.
  For omitted format, visit surviving readers in SPICE, CDL, Spectre order.
  Within each reader number occurrences of each `(root_index, rel_path, section)`
  from one. Append an occurrence only on its first appearance across readers.
  This preserves repeated includes within a reader and the single-reader encoding.
  All cache keys use the resulting logical digest. Revalidate every transitive
  input and resolution before reusing a result across runs.
- `Limits` defaults to 64 active files, 4096 file expansions and 64 MiB of
  expanded input per dialect attempt. The main file counts once. Repeat
  includes consume budget even on snapshot hits. The respective abort codes
  are `limit:netlist-depth`, `limit:netlist-files` and `limit:netlist-bytes`.

## Offline replay

`Opened::root_file_root_index`, `files()` and `include_map` identify files by
`(usize, String)` across all attempted dialects. The include key pairs the
including file identity with the raw path. `Opened::snapshot(name)` captures
an owned I-05 bundle. Use `Opened::replay(bundle, rounding, limits)` with the
recorded grid to reconstruct views. `NetlistSnapshot::participating_dialects`
comes from the corresponding E.3 `source_inputs.netlists` entry and stays
there on the wire. For omitted format, replay probes all three standard
readers in canonical order. The snapshot includes even files and include
mappings used only by a reader that later failed syntax or structure checks.
This lets replay reproduce exclusions with the same rules and limits as a live
open. Missing files and mappings yield E14-1. Replay compares the independently
derived participants with the recorded set and checks the surviving readers'
expansion digest and the complete file and edge inventory. The checker treats
inconsistent evidence as invalid input. A later view read can still
return E14-6, E14-7 or an adapter diagnostic such as `spice:bad-multiplier`.
Preserve that diagnostic for the affected check top (17.3.1).

## Observable reads (14.1.4)

An explicit dialect has one interpretation. With no declaration, try SPICE,
CDL and Spectre in that order. `Opened::dialects()` lists successful readers
and `excluded` retains startup diagnostics. No successful reader gives E14-7
with all failures attached. Resource aborts propagate immediately.

Use `Opened::single()` only when it returns a netlist. Otherwise call
`Opened::read(what, query)` once per observable value or ordered key sequence.
The pure query returns a source location and an owned, comparable result.
Use the full instance path and attribute or parameter in `what`. Keep reads
separate so a disagreement cannot disappear inside later arithmetic.

```rust
let width = opened.read("top/m1.params[w]", |nl| {
    let m = nl.subckt("top")?.member("m1", None)?;
    Ok((m.parameter("w")?.loc.clone(), m.param("w")?))
})?;
```

A differing result or a mixture of values and errors gives E14-7 with dialects
and source locations. If all readers fail, the first error carries the others
as related diagnostics. Only the requested observation is compared. For
example, SPICE treats a trailing `$W=2u` as a comment and CDL as an assignment.
A disagreement on width does not prevent reading the length.

### Lenient rounding events

For E.4 reporting pass a caller-owned `Vec<RoundingEvent>` to
`View::param_with_events` or `View::count_with_events`. The value-only
`param` and `count` methods discard events. With multiple interpretations use
`Opened::read_with_events` and pass its temporary buffer to each view read.

```rust
let mut events = Vec::new();
let p = opened.read_with_events("t/m1.params[p]", &mut events, |nl, log| {
    let m = nl.subckt("t")?.member("m1", None)?;
    Ok((m.parameter("p")?.loc.clone(), m.param_with_events("p", log)?))
})?;
```

Each rounded square root records its declaring netlist `file` (I-01 path),
one-based physical `line`, `instance_path`, `param` and exact `rounded` value
before unit conversion. The caller attaches the Laylark read site's `loc`.
The irrational result has no exact E.1 `original`. The multi-reader
operation publishes events even if the read subsequently fails, counting
identical occurrences once across readers. For example, `sqrt(2) + gone`
retains its rounding event when the undefined dependency yields E14-6.
Exact roots, short-circuited branches, controlled reads and
cache-key probes produce no events.

## Reading and traversing a view

- Start at `nl.root()` for top-level parameters or `nl.subckt(name)?` for a definition.
  Iterate `nl.subckts` and `Subckt.members` in source order. Filter by `Target::Subckt`
  for instances and `Target::Device` for devices, preserving that order. SPICE folds
  names to lowercase. CDL folds parameter names only. Spectre uses exact spelling.
  Across language switches an exact key wins. A lowercase fallback is valid
  only when the declaration's own language folds that key.
- A scalar has one `Element` with no index. An array has one member under its base
  name. Iterate its `elements` in declaration order. Pass `element.index.as_ref()`
  to `parent.member(&member.name, index)?` to visit it. An index is an exact
  nonnegative integer, independent of its position in the array.
- For W21, `child.binding()` yields the parent member and element. Zip the child's
  expanded `definition().ports` with that element's `port_nets` in order. These
  nets belong to the parent. Within the child, a port shadows a global.
  `nl.globals` includes ground and iterates in UTF-8 order. `Subckt::is_global`
  checks shadowing. Traversal is demand-driven. A definition reference never
  recursively copies a child hierarchy.
- A leaf has no definition. Its target records the device kind and optional
  model. Unresolved masters are black boxes of kind `Other`. `terminals()`
  returns four nets in drain, gate, source, bulk order only for four-node MOS.
- For W15, expose only relative subcircuit data to user code. Retain the binding
  for parent placement and diagnostics. Never expose the parent instance name
  or external connections as attributes of a relative subcircuit. W15 owns the
  language collection wrappers, missing-key behavior of `.get`, runtime type
  checks, and placement-handle stripping at cell entry. Do not use pointer
  identity, instance paths or debug text as cell cache keys.

## Parameters and numbers

`parameters()` enumerates effective declarations without reading values. Top-level
order is first declaration. Subcircuit order is formals, new locals, then extra
instance keys in UTF-8 order. Device keys are sorted. Replacement retains the
original position. `param(name)` resolves the selected expression on demand.
Instance arguments evaluate in the caller. Defaults and locals resolve in the
callee and then at top level. A failed override never falls back to a default.

Every value uses I-02 `Num`. Project parameters to language `num` even when
integral. Project indices and `count()` to `int`. Only known geometry on a
classified leaf is scaled at the read boundary. Lengths use micrometres and
areas square micrometres. Black-box and subcircuit parameters retain source units.

Count is local to one level. Definitions count as one. Multiply positive integral
`m`, `mult`, `multi` for SPICE, also `par` for CDL, and only `m` for Spectre.
Absent factors contribute one without creating a parameter. Never multiply
parent or array cardinality into a member's count.

## Expressions and simulation statements

The [compiler](../crates/laylark-netlist/src/expr.rs) checks G.5.4 syntax
when loading a statement. Its flat program preserves right-associative
powers and conditionals, unary precedence and the short-circuit behavior
of `&&`, `||` and `?:`. Only visited operands resolve dependencies.
Function dispatch follows G.5.5 and H.5.3. Spectre is case-sensitive and
does not accept the SPICE-only aliases `ln` and `pwr`.

The [exact functions](../crates/laylark-netlist/src/math.rs) implement
the conservative mode in 14.4.2. Non-integral powers require a positive
base and exact roots of both reduced components. `pow` requires an integer
exponent and `pwr` disallows negative bases. Each call must itself have
an exact result. Statistical calls without samples, unknown functions,
wrong arity, invalid domains and irrational results yield E14-6 only on
demand. An optional positive `Input::rounding` grid rounds irrational square roots down. Exact results retain their full precision. Other irrational functions remain conservative.

The source pass ignores simulation-only statements including SPICE control
blocks and nested Spectre analysis, statistics and Monte Carlo bodies before
include resolution. Model declarations contribute only names and kinds.
Spectre scale and scalem options are rejected (H.7.3). An open control or
brace block must close before a section boundary, a language directive or
EOF. Diagnostics point to the opening statement.

H.1.2 and H.4.1 overlap for two bare words. A parenthesized node list,
including `()`, always identifies an instance. Additional positional nodes
before a master also identify an instance, even when a node has an analysis
name. For a bare pair such as `X1 tran` or `dc1 dc`, resolve the second word
against visible zero-port subcircuits and models, including forward references.
Without a matching declaration a reserved analysis type denotes an analysis.
Use `X1 () tran` for an undeclared zero-port black box. Block statements
such as sweep, altergroup and Monte Carlo are recognized before expansion.

## Relative cache identity and controlled reads (14.2.5, 14.4.1)

Use the typed `CacheKey` as an immutable ordered key. The normal `param`
and `count` operations report errors. `controlled_param(name)` and
`controlled_count()` return `Controlled::Val(Num)` or
`Controlled::Uneval(Unresolved)` for present but unresolved values. Missing
members still give E14-5. Resource aborts still stop evaluation. The private
failure identity retains the diagnostic code and the visited declarations'
dialects, names and normalized programs in dependency order. It excludes
source coordinates, path strings and rendered error messages.

| Caller operation | API |
| --- | --- |
| Subcircuit or device | `view.cache_key()?` |
| Array under a parent | `parent.group_key(base_name)?` |
| Collection | `owner.collection_key(Collection::Params / Devices / Instances)?` |
| Omitted dialect | `opened.cache_keys(closure)?` after ordinary argument lookup |

For multiple readers, the closure selects a key for each surviving netlist.
Keep the entire ordered vector of dialect/key pairs. A speculative failure
or a difference in an unread parameter must not trigger E14-7. Use
`Opened::read` when the program later asks for that value. Keys compare
by their typed contents. Debug output is not a serialization format.

Reject root views and their collections anywhere in cell arguments (E5-1).
For other views strip parent bindings at cell entry. P lists the effective
parameter name, whether its declaration accepts case-folded lookup, and its
controlled value fingerprint in canonical order. C is the controlled local
count fingerprint. G.5.3 can change a descendant read even when P and C
agree. Keep a sorted set of ancestor declaration names that can conflict
with reachable SPICE/CDL defaults or locals. Skip explicit overrides on
that edge and names already declared at top level or in the current
definition. Ancestor values and instance names do not enter this set.

| View | Ordered identity fields |
| --- | --- |
| Subcircuit | Logical netlist digest, subckt, definition name, conflict names, P, C |
| Device | Logical netlist digest, device, device kind, model, ordered local port nets, terminal roles, P, C |
| Array group | Logical netlist digest, iterated, shared declaration identity, ordered indices and per-element local leaf nets |
| Collection | owner identity, collection name (devices, instances or params) |

Exclude instance names, parent connections of subcircuits, locations and
diagnostic rendering. Use exact reduced rationals in `(val, q)`. A controlled
failure contributes `(uneval, canonical error and expression fingerprint)`.
Include the expression and its dependency context so different unresolved
overrides cannot collide. Preserve resource aborts. Do not publish speculative
value diagnostics or substitute a default. A subsequent ordinary read must
still return its value or original error on either a cache hit or miss.

## Failures and provenance

`Result<T>` carries a boxed I-00 diagnostic. Definition, member and effective
parameter locations are `TextLoc` values covering the first physical line of
the statement in the original bytes. Invalid UTF-8 points to the malformed
range. Structural failures are eager. These include direct and indirect
instantiation cycles (`recursive-subckt` at the closing edge), malformed
expressions and invalid bus syntax even on top-level instance lines. Adapter identifiers start with `spice:`,
`cdl:` or `spectre:`. Missing lookups give E14-5. Undetermined reads give
E14-6. Ambiguous scope and invalid multipliers are lazy adapter errors.
Value errors carry `instance` and `parameter` extras. W15 supplies evaluation context.

Initial implementation limits include 65,536 bits for arithmetic expressions,
64 active parameter resolutions, 64 expression nesting levels, 65,536
elements per range and a budget of
1,000,000 slots per parse shared by expanded formal ports, actual nets and
array bindings. Scalar bindings reuse their actual nets. Each array element
costs at least one binding slot. Exceeding a limit yields a `limit:` resource abort.

Group keys share immutable compiled programs and evaluate the common
declaration, P and C once per array. The variable part retains indices and
ordered leaf connections. Parent connections of subcircuit elements are
excluded. Before materialization, checked u64 accounting charges 64 units
per element and 32 plus UTF-8 byte length per leaf net against a fixed
8,388,608-unit budget per group. This deterministic charge is independent
of pointer width. It bounds the variable part, not total process memory.
An over-budget key or failed reservation gives `limit:netlist-memory`.

Fallible reservations in the input, expansion, expression and binding
buffers give `limit:netlist-memory` on capacity overflow or reservation
failure. Limits are charged on use. Raising a limit does not reserve it.
The adapter cannot recover from a platform abort outside these checks.

## Verification and sign-off before v1

Regenerate [oracle.txt](../crates/laylark-netlist/tests/oracle.txt) with
`python -I -B tests/oracle.py` from the crate. The adapter replay compares
279 cases (446 rows). This includes 12 file/dialect pairs, 17 document
examples and variants from G.12, H.12 and cases 06/07, one omitted-format
scalar projection, 15 conformance entry configurations and 234 expression
evaluations. The conformance projections exercise netlist data. Execution
of the surrounding Laylark programs and runtime tags belongs to W15.
The [difference register](../crates/laylark-netlist/ISSUES.md) tracks five
separate probes. Fixed-seed CI exercises 2,048 input mutations twice and
256 exact-root and short-circuit properties on native and WASI.

The following decisions remain for consumer and owner sign-off. This
document stays draft until the separate status-only freeze PR.

- [ ] W15 confirms error mapping, one snapshot cache per evaluation,
  observable read boundaries, scalar types and E5-1 checks in nested values.
- [ ] W15 confirms parent binding stripping, typed relative keys for all
  four kinds, ordered multi-reader identities and cold/hot error equivalence.
- [ ] W21 confirms the independent traversal, member and terminal ordering,
  global shadowing, multiplier reads and manifest evidence required by checks.
- [ ] W12 and reviewers confirm the five recorded differences, deterministic
  limits, exact-only mode and adapter coverage. Record both independent
  reviews before changing status.
