# I-12 GDS import

Status: draft (Laylark 0.2)

Provider: W24, `laylark-import` (L5 pure). Consumers: W13 and embedded clients.
Review together with I-01, I-03, I-05, [I-09](I-09-syntax.md),
[I-10](I-10-load.md) and [I-10a](I-10a-evaluation.md).

## Snapshot and output contract

`import_gds(input: &[u8], options: &Options, sink: impl FnMut(&str, &str) -> Result)`
returns `Result<Summary>`. The caller owns immutable input bytes and stages the
UTF-8 files supplied synchronously as (relative name, complete contents). The
borrow ends at callback return. Publish only on success. A late syntax limit,
a failed sink or any other error invalidates all staged files. Do not overwrite
the source GDS. When references are present, resolve the original bytes at
`source_path` relative to the generated workspace or through approved GDS search roots.
The default is `source.gds`. Absolute, empty and traversal paths are rejected.
No module, import cache or host capability persists between calls.

Every generated module starts with `from __future__ import laylark_0_2`.
The default uses I-09 `ModuleBuilder::new_v2`. The optional
`import_with_builder` factory must return a fresh empty builder with the
supplied limits. Both builders emit the same marker. The printer receives
only typed nodes. Each `load` occupies a standalone logical line, with bare
symbols before aliases. The importer reparses every complete module with
`parse_v2` before delivery. Integer fields and loop bounds use `int`.
REAL8 and DBU use `num`, including a decimal point for integral values.
Coordinates use canonical exact numbers and parenthesized division where
necessary. W13 displays the confidentiality notice with raw counts and files
before publication and again on completion.

## Levels and files

- Without a technology binding, `tech.lyk` defines RawTech with dbu and grid equal to I-03 mode 3's simplest
  micrometre DBU. The entry also passes both explicitly, plus the raw 16-byte
  UNITS. When required, `layers.lyk` binds each raw layer/type pair with the frozen language
  constructor `layer`. When needed it includes an identity `layer_map` named RAW.
  `layer_names` takes an optional map from unsigned pairs to unique ASCII
  identifier fragments (1 to 128 letters, digits or underscores). Their symbols
  are `Layer_<fragment>`. Other pairs use `L<layer>_<datatype>`. Aliases still
  expose physical codes in this standalone implementation. They do not assert
  PDK binding or authorize publication.
- `main.lyk` places all unreferenced structures once in input order. L0 always
  uses `gds_file` with a source MD5. L1 (default) loads one `cell_N.lyk` for
  each translated root. The zero-based source structure ordinal N gives a safe
  filename and function `Cell_N` even on a case-insensitive host. The decorator
  keeps the original legal name. A parent binds each distinct child once, then
  emits placements in original record order. All modules are siblings.
- Nonportable names, STRCLASS, and counts strictly over `reference_threshold`
  (default 20,000) force external reference. The decision extends to all
  descendants, including shared nodes. A binary child name forces its parent
  external too, since root selection takes a UTF-8 string. A unique binary top
  uses implicit root selection. Multiple tops containing a binary name give
  `UnaddressableRoot`. No name is silently rewritten.
- L1 retains XY order, signed widths, explicit flags and PLEX including zero,
  logical strings and ordered properties. AREF uses widened parent-coordinate
  differences divided by COLROW before scaling. An exact pitch can violate
  frozen section 8's GRID check even with integral endpoints. By default retain
  that expression and report a prominent E8-1 warning. Set
  `reference_fractional_arrays` to reference the owning structure and its
  closure without rounding. No layer or geometry approximation is performed.
- Empty libraries and rootless graphs return `NoRoot` (E5-5). Missing targets,
  cycles in a library with roots, invalid options and unaddressable names are
  separate failures. Preserve I-03 diagnostics and byte offsets. Resource
  failures include `Limit`, I-03 limits and builder limits. W13 owns exit
  mapping, host diagnostics and cleanup.

## Technology and clean source

Set `Options.technology` to a `Technology { module, interface, implementation }`
naming a module and two public class exports. Paths use chapter 4 load
syntax. The importer resolves them lexically from the workspace root and
emits `./path.lyk` for local files or `@slot/path.lyk` for mounted files.
For example, `./@pdk/tech.lyk` stays local. A request for
`@pdk/tech.lyk` uses the slot or a symbol override. The entry loads the
implementation as `ImportImpl` and each translated cell loads the interface
as `ImportInterface`. The loader can redirect the two exports independently.
No private class, layer table or rule data is bundled with the tool. The caller supplies
the private module separately and verifies its exact DBU, layer members and
identity map for any referenced GDS. Plain translation has no host and
does not evaluate the binding. Verification uses the supplied snapshot.

With this binding, `layer_names` supplies actual public member identifiers
(ASCII letter first, then letters, digits or underscores, up to 128 bytes).
Cells declare the interface and use `tech().member`. The entry binds the
implementation. External references use `tech().layer_map`. Missing pairs
use stand-alone `layer(L, D)` declarations, the frozen constructor for the
design's `gds(L, D)` notation. All used pairs and resolved symbols remain in
the private manifest, including on a clean import.

`forbid_raw_layers` rejects missing or raw-looking members with
`Error::RawLayers` and sorted offending pairs before any output. Without
a binding all used pairs are raw, even if they have local aliases. The parsed
source is also checked for raw layer constructors and unaliased `L<number>_<number>`
names. Both numbers must fit the GDS unsigned 16-bit range (0 through 65535), so `L65536_3` is not a raw layer name.
String data, property bytes and coordinates are not layer declarations.
The check applies to generated modules only. A clean package still contains
exact layout data and must retain the source's confidentiality classification.

## L2 rewrites

L2 promises section 19.2.1 geometry equivalence. It retains structure names,
child bindings and the kind of every reference. The L1 fractional pitch and
fallback rules still apply.

- Only unflagged BOUNDARY records with absent PLEX can become boxes. Ignore
  consecutive duplicates and forward collinear subdivisions when counting
  cyclic edge directions. Require one four-turn axis-aligned circuit with
  positive extents and a nonempty I-04 region. Preserve other XY sequences.
- Keep at most two candidate records for adjacent equal-step translations.
  The third confirms the run. Require the same layer, purpose, ordered
  properties, flags and remaining fields, including reference targets and
  poses. Emit a loop over the original placements with exact parent-coordinate
  offsets. One SREF per iteration remains an SREF. AREFs and text stay
  individual. Paths retain their kind, width and extensions.
- Use orientation names for unit scale and angles 0, 90, 180 or 270 degrees,
  with optional reflection and neither absolute flag. Preserve other raw
  angles, including negative or full-turn equivalents, because W06 compares
  the ANGLE field. A TEXT carrying only properties beyond its basic fields
  uses `text_rec` at both L1 and L2.

## Mapping and verification

[Draft 2020-12 schema](../crates/laylark-import/schemas/import-manifest.json).
`import-manifest.json` is the last translation file, compact UTF-8 plus LF.
Schema version `0.2` records the requested `technology` as null for RawTech
or an object with canonical load `module`, `interface` and `implementation`
before any redirects. The module is `./<rel>.lyk` or `@<slot>/<rel>.lyk`.
The slot matches `[A-Za-z0-9_][A-Za-z0-9_-]*`. Canonical relative paths
contain no empty, `.`, `..` or `.git` segments, drive prefixes, backslashes
or NULs. The remaining fields bind the exact input MD5
(including padding), source path, LIBNAME, raw units,
exact DBU, HEADER and optional library records in wire order. Strings carrying
logical bytes and exact values use I-05. Header payload hex includes padding.
Six library-only legacy kinds are preserved in the manifest and warned about.
Entry declarations support version, generations, reflibs, fonts and attrtable.
Structure-level STRCLASS survives through the original referenced GDS.
A NUL followed by nonzero data in any 44-byte REFLIBS or FONTS slot is
unrepresentable in an entry declaration. All levels return
`UnsupportedHeader` (E5-4) before any sink call. LIBNAME and ATTRTABLE
retain embedded NULs under the ordinary single-string padding rules.

Layers sort by numeric pair. Structure rows retain original byte names, absolute
BGNSTR offsets, root flags, element counts, and either a source module/function
or a reference reason. `exact: true` is a confidentiality classification.
`unmapped_layers` lists raw pairs. `raw_layers.count` gives their count and
`raw_layers.files` lists every emitted source file exposing raw constructors
or layer identifiers, in callback order.
Plain translation records `verification: {"status":"not_run"}`. Verified
translation uses `{"status":"see_report","file":"import-report.json"}`.
Neither manifest value establishes equivalence.

## In-process verification

`import_verified(input: Blob, options: &Options, env: &Environment, sink)`
returns `Result<Verification>`. Supply the original immutable I-01 bytes.
The library stages all generated modules and the manifest, installs the source
at `options.source_path`, and invokes W15 `deliver` with a typed `Config` and
default `GenerateOptions` on `workspace` / `main.lyk` in a fresh MemHost.

- `Environment.files` maps workspace-relative names to immutable blobs.
  The same source path may be supplied with identical bytes.
- `Environment.mounts` maps workspace slots to logical root IDs.
  `Environment.roots` maps additional IDs to `RootSnapshot` values. Each
  snapshot installs its `files` in a separate host directory and sets
  `mounts`, optional `label` and ordered `gds_names` on its `MountedRoot`.
  The ID `workspace` is reserved. Use a display name for `label`. The
  importer omits absolute POSIX, drive-rooted and UNC labels before
  evaluation, so the corresponding E.4 label is null.
- `Environment.load_overrides` supplies I-10a `LoadOverride` rows unchanged.
  W15 preflights even unused configuration, prefers a caller-file match
  over a root-wide rule, and skips the original slot and private path
  checks on a match. Only reachable modules execute.

For example, given a `tech_source` blob exporting `WireTech` and `Demo`,
the following binding keeps the technology in a separate root.

```rust
let mut env = Environment::default();
let mut fab = RootSnapshot::default();
fab.files.insert("tech.lyk".into(), tech_source);
env.roots.insert("foundry".into(), fab);
env.mounts.insert("pdk".into(), "foundry".into());
let options = Options {
    technology: Some(Technology {
        module: "@pdk/tech.lyk",
        interface: "WireTech",
        implementation: "Demo",
    }),
    layer_names: [((907, 3), "wire".into())].into(),
    ..Options::default()
};
```

Within one root, snapshot files cannot alias one another or contain one
another after ASCII case folding. The importer reserves the root names
`main.lyk`, `layers.lyk`, `tech.lyk`, `cell_*.lyk`,
`import-manifest.json` and `import-report.json` and their descendants in the workspace.
A source or environment entry in this namespace returns a snapshot failure
in memory without invoking the sink, even if translation would fail.
`verify_package(input, options, env, &files)` checks a caller-edited set of
modules with an optional manifest. Omit previous reports. The supplied options
determine the comparison mode. After successful evaluation,
it parses every submitted module, including any disconnected by edits or
overrides. Syntax failure here gives `syntax_failed` and skips comparison.
This check excludes environment files.

After successful translation, `import_gds` and `import_verified` emit
`tech.lyk` and `layers.lyk` when needed, then translated `cell_N.lyk` files
in source ordinal order, followed by `main.lyk` and `import-manifest.json`.
`import_verified` preserves this order even on a check failure and appends
`import-report.json` last. If translation fails after namespace preflight,
`import_verified` emits only the report. Discard staged output on a returned
error (including sink failure). For an Ok return inspect `Verification.exit` or
`passed()` before publishing any package. Only W06 success on a generated
layout with roots and structures passes. L0/L1 compare whole-library records
and L2 compares hierarchical geometry. Exit codes follow W06, including
resource abort (2) and differences (5). No process or temporary file is used.

`Verification.json` is the LF-terminated UTF-8 `import-report.json`, format
`laylark-import-report/1`, schema_version `0.2`. It carries level, mode, status,
exit_code, lowercase source/output and workspace file MD5s, input element count
when translated, import warnings and diagnostics. The `evaluation` field embeds
the I-05 E.4 report, including logical roots, loaded source identities and
digests, the resolved technology and any normalized load overrides. It is
null when no E.4 report was produced. In both copies of a preflight
diagnostic, the importer replaces an absolute host path used as a JSON
Pointer token with `[redacted]`. Other tokens retain their RFC 6901
escaping. Unavailable output digests
and counts are null. Structure rows use I-05 logical names in byte order and
counts from both streams. After a difference, paired structures remain
`not_individually_verified`. `comparator_a` embeds the W06 result or an explicit
failed/not_run status. `comparator_b` records KLayout as not_run with a reason.
External comparison and publication policy belong to W13.

## Private layer-name drafts

`draft_layer_names(env, api, implementation, required)` accepts two
`TechClass { module, symbol }` selectors and a slice of required GDS pairs.
Each selector must resolve to a single class. A tuple accepted as a cell
dependency gives `Error::InvalidInterface` when selected for a draft.
The selectors can refer to different roots. A typed probe loads both classes
from `workspace` / `main.lyk`, binds an empty cell and checks compatibility
in one W15 delivery using the same environment as verification. The importer
uses I-10 `interface_layers` to join finalized implementation members to
interface declarations, including inherited abstract slots. It retains
physical GDS pairs returned by `Layer::physical` and all eligible aliases.
Names must be public ASCII identifiers of at most 128 bytes. Reserved names
are `dbu`, `grid`, `layer_map`, `connectivity`, `tool_config`, `render_pin` and
`BaseTech`. Negative layers, special layers and implementation-only names
are excluded. Evaluation diagnostics and resource errors propagate.

Keep `LayerDraft.json` private. This LF-terminated `laylark-layer-names/2`
document has schema version `0.2` and includes both requested module and
symbol selectors, a confidentiality warning and
numeric pair-ordered layers. Only unique names enter `LayerDraft.names`.
Aliases appear in name order with a null choice. Missing required pairs
also have null names. Both cases enter `unresolved` for human review.

Environment defaults allow 256 MiB of staged snapshot bytes across all roots, 256 MiB for
the W06 model and two independent discovery budgets. `max_candidates`
defaults to 256 distinct eligible interface layer members before physical
pair filtering. `max_probe_runs` defaults to 256. A single run suffices
regardless of the number of names and zero disables discovery.
Exhausting either budget returns `Error::Limit` without a partial draft.
Each generation uses the supplied W15 limits. Geometry uses the supplied
I-04 limits. These logical budgets do not cap total process memory.

W13 owns command registration, path policy and private snapshot acquisition
for `import gds` and `import layer-names`. L3, side information and
`import virtuoso` remain outside this API.

## Cost and verification

A strict I-03 scan builds a directory, distinct reference edges and layer table.
An iterative topological pass checks depth, roots and cycles and propagates
fallbacks. Preflight renders one candidate at a time before propagating its
reference decision. Oversized cells use the `syntax_limit` reason and a warning.
Final emission rechecks every module against I-09 default byte and token caps,
including changed child bindings. A final overflow or an oversized shared module returns
`Limit` and the caller discards staged output.
Each element is decoded once per pass. Ordered indexes add logarithmic lookup
costs in distinct names or layers. Additional storage consists of the directory,
edges, layer table, header views and the largest live module or manifest.
Plain translation keeps no previous cell bodies. The caller controls staging storage.
`peak_cell_elements` measures the largest translated body in elements, not RSS.
Independent jobs may run concurrently. One job serializes callbacks in fixed
order. Options apply I-03 read and I-09 per-module build and print budgets.

Run `cargo test -p laylark-import` for parsing, metadata and equality vectors.
From the crate, `python -I -B tests/oracle.py` validates the manifest and E.4
schemas with jsonschema. It links a standalone native driver to the workspace
`laylark-fmt` build, formats every emitted module twice, checks idempotence
and repeats W15 delivery and W06 comparison on the formatted sources.
The generated GDS digest must be unchanged. The fractional-pitch negative
case requires E8-1 on both runs. Formatting is a test-time check. The pure
importer retains the exact I-09 printer bytes.
`python -I -B tests/linear.py` times paired L2 native processes
externally. All fixtures use synthetic records and fictitious layer codes.
