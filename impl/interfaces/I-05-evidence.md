# I-05 Appendix E delivery and encoding helpers

| | |
| --- | --- |
| Status | frozen v1 (E.1 helpers) |
| Provider | W05, `laylark-evidence` (L2) |
| Users | W06 comparison, W07 conformance, W15 evaluation, W21 checking, W24 import, W25 evaluation record |
| Machine-readable part | [`laylark-evidence` exports](../crates/laylark-evidence/src/lib.rs) |
| Design sources | [Appendix E.1](../../docs/spec/appendix-e-delivery.md#e1-通用-json-编码约定), [spec 10.4.3](../../docs/spec/10-gds-output.md#104-格式上限编码未知记录与缺省值等价), spec 12.3.3, [I-02](I-02-numbers.md), [I-06](I-06-eval-record.md) |
| Implementation | E.1 helpers are frozen. E.2–E.5 document APIs and schemas are proposed for consumer review. |

Sections 1–4 describe the standalone scalar API. Callers using these helpers directly
own JSON parsing and member checks. Section 5 adds document readers and writers for
[Appendix E](../../docs/spec/appendix-e-delivery.md), with the semantic requirements
of chapters 11, 16, 17 and 19. The schema version and interface freeze are independent.

## 1. Exact numbers

`write_exact(out, &Num)` writes one compact JSON object with keys `num`, `den`, `text`
in that order, using I-02 `Num::to_exact()`. For example, `-3/2` is
`{"num":"-3","den":"2","text":"-1.5"}`. The decimal integer strings stay exact
regardless of the JSON consumer's numeric precision.

`decode_exact(ExactFields { num, den, text }, ExactLimits)` returns an I-02 `Num`.
The numerator is canonical signed decimal, with no plus sign, leading zeroes, or
negative zero. The denominator is positive canonical decimal. The fraction is reduced
and its `text` must be the same spelling I-02 emits, including for zero and integers.
Check the byte limit of each input string before parsing. The inclusive bit limit
applies to the supplied numerator and denominator. I-02 rejects terms whose digit
count proves they are too large before allocating a big integer, and checks the exact
bit length before returning the term.

## 2. Logical GDS bytes

`write_logical_bytes(out, bytes)` writes exactly one member. This implementation's
canonical choice is `{"utf8":"…"}` for bytes that form valid UTF-8 and contain no NUL.
All other inputs use `{"bytes_hex":"…"}`, with two lowercase hex digits per byte.

| Logical bytes | Canonical output |
| --- | --- |
| `41` | `{"utf8":"A"}` |
| Empty | `{"utf8":""}` |
| `41 00 00` | `{"bytes_hex":"410000"}` |
| `ff 80` | `{"bytes_hex":"ff80"}` |

`decode_logical_bytes(ByteField, max_bytes)` accepts both E.1 forms, including
`{"bytes_hex":"41"}`. `ByteField::Utf8` rejects NUL and can return borrowed bytes.
`ByteField::BytesHex` requires pairs of lowercase hex digits and returns owned bytes.
The inclusive limit counts decoded bytes and is checked before allocating. I-03 owns
the GDS wire padding and record-level representability checks. Language values may
retain the original `string` or `bytes` kind in memory. The E.1 object carries their
logical byte sequence.

JSON field writers escape quotation marks, backslashes and U+0000 through U+001F.
They use the JSON short escapes for backspace, tab, LF, form feed and CR, and
lowercase `\u00xx` for the remaining controls. Other characters remain UTF-8. Field
writers emit compact JSON without a BOM, trailing whitespace or a line terminator.

## 3. MD5 digests

`Md5State::new()`, `update(chunk)` and `finish()` hash the bytes in stream order.
Empty input is supported. Changing the chunk boundaries leaves the digest unchanged.
The state is opaque and uses bounded memory independent of input length. A finished
state is consumed. The application owns byte limits when hashing input streams.

`Md5Digest` converts to and from `[u8; 16]` and `write_hex(out)` emits 32 lowercase
hex digits without JSON quotes. Callers use a field name identifying `md5`.
`from_hex(text)` checks the canonical E.1 spelling. `from_config_hex(text)` is the
case-insensitive adapter for an input `md5` in spec 12.3.3. Both require 32 ASCII
hex digits. I-06 accepts the same whole-stream MD5 bytes and defines its separate
BLAKE3 content addresses.

## 4. Errors, memory, and review

Helpers can return an invalid-field error, a deterministic input-limit error, or a
formatting sink error. The caller maps these errors to its own diagnostics. A sink
error can leave a partial field in the sink. The caller stages output when atomic
publication is required.

Exact numbers allocate in proportion to the bounded digit input or canonical output.
The byte encoder can emit hex directly to the sink instead of creating a second
payload-sized buffer. The byte decoder borrows the UTF-8 form and allocates in
proportion to the decoded hex. Digest states and encoding sinks are independent per
job. These helpers use no file, host, clock, or platform text services.

Acceptance covers exact-number and arbitrary-byte round trips, rejected encodings and
limits, standard MD5 vectors, arbitrary stream chunk boundaries, and byte-identical
native and wasm32 output.

## 5. Delivery documents (0.2)

| Type | Schema name | Consumer |
| --- | --- | --- |
| `StructureManifest` | `laylark.structure_manifest` | W15, W24 |
| `CheckEvidence` | `laylark.check_evidence` | W15, W21 |
| `EvalReport` | `laylark.eval_report` | W15, W07 |
| `CheckReport` | `laylark.check_report` | W21, W07 |
| `EvalConfig` | `laylark.eval_config` | W15, W24 |

All five types have the following contract.

- `T::decode(input: &[u8], limits: Limits)` validates UTF-8, an object with the exact
  schema name and string version `"0.2"`, member types, scalar encodings and
  document invariants. Duplicate keys after escape decoding return
  `SchemaError::DuplicateKey`. Map these to E4-10 for configuration and invalid
  evidence for E.3. `SchemaError::At` carries a validation reason and the
  offending field or array index. `SchemaError::json_pointer()` supplies the
  RFC 6901 pointer for both kinds, with `""` for the document root. If every
  `anyOf` branch fails, keep the deepest field location across the alternatives.
  Integer tokens have a separate representation from booleans. Fractions use
  E.1 objects.
- Producers supply an `Object` (an ordered map of strings to `Value`) to
  `T::from_fields(fields, limits)`. It adds the two reserved envelope keys and
  applies the same checks. `fields()` borrows the validated object including its
  envelope. `into_fields()` returns the payload for editing and revalidation.
  `Value::from(&num)` and `Value::logical_bytes(bytes)` construct E.1 values.
  `Value::exact(limits)` and `Value::bytes(max_bytes)` recover their logical values.
- `write_json(&mut sink)`, `encode()` and `md5()` use compact UTF-8, recursively
  sorted keys, array order as supplied, lowercase control escapes and one final LF.
  This matches the Python 0.1 delivery codec, including `den,num,text` inside a
  document. The standalone `write_exact` uses `num,den,text` and no LF. Explicit
  legal hex representations survive round trips, including netlist file bytes.
  A digest of an incoming file always binds its original bytes. Use `md5()`
  for a document emitted by this writer.
- `T::SCHEMA.json_schema()` returns a Draft 2020-12 entry point. Resolve
  `appendix-e.json` locally to `DEFINITIONS`. The [schema files](../crates/laylark-evidence/schemas/)
  and Rust validators share the shape definitions. The Rust layer also checks
  reduced exact numbers, digest bindings, identifiers, graph structure, indexes,
  unit ratios, stage sentinels and report accounting. The versioned objects are
  closed except for data maps, implementation-defined values and the extension
  points for E.4.1 warning categories and E.5 tool configuration. Only declared
  structural slots interpret tags such as `num`, `layer` or `region`. A terminal
  or rename key with the same spelling remains an ordinary name.

### Consumer boundaries

A master's `merge_count` counts all its logical generations. The document's
`total_merge_count` counts additional generations beyond the first per master.
E.2 uses `effective_gds_names`. Source identities use `{root,file,cell}` and
lexical locations use `{root,file,line,col}`. Technology bindings use
`{root,file,file_md5,class,source}`. Evidence and evaluation inputs carry
`roots` metadata without host paths and per-file `sources`. Unexecuted statements
belong to a `gen_id` and carry the definition source separately from their lexical
location. Waivers require `resolved_target`, a canonical root, file, cell and
assertion name for local or slot paths and null for other forms. In E.3 the
waiver root must appear in `source_inputs.roots` and its file must be a
canonical root-relative `.lyk` path.

E.3 requires `netlist_snapshots` (empty when undeclared) and
`lenient_netlist_rounding` (null in conservative mode). Each snapshot contains
a main file identity, dialect, section, digest, file bytes and an include index.
E.3 validation matches every bound logical root by `netlist_name` and
`h_nl_md5` against its snapshot and source inventory. File identities must
be unique. The main file and both endpoints of every include must exist.
Validation checks decoded UTF-8 or base64 content against raw MD5s, plus
dialect and any recorded section, main root index and digest.
`CheckEvidence::netlist_snapshots` also carries `participating_dialects`
from the source inventory into I-11. Replay independently checks this set.
The snapshot includes the bytes and mappings needed to repeat every open
attempt, including attempts excluded by adapter diagnostics.

Child references with an explicit netlist name must match its recorded
fingerprint, including references nested under `by_dialect`. Relative
placement, array element and device bindings require a valid top binding on
every logical root that reaches the generation. Disconnected trial generations
with netlist bindings still require declared netlist evidence.

`NetlistSnapshot::to_value` constructs an E.3 row with computed file MD5s.
`CheckEvidence::netlist_rounding` decodes the optional positive E.1 grid in
`{"sqrt_floor_to": ...}`. An empty settings object enables no rounding.
I-11 verifies the expansion digest on replay. The connectivity
digest covers the canonical rules object including LF. Local expression indexes
restart for every top-level operand. W15 should retain each generated identity
and the physical MD5 even when several identities share one STRNAME.

W21 calls `CheckEvidence::verify_gds` with the digest computed over the actual
GDS bytes. Before any check level runs, W21 must match physical masters, reference
records and opaque shapes against I-03 and verify transformed child envelopes
and direct geometry bottom-up (17.5.1). W05 checks document-local layer bounds,
the overall envelope, graph edges and scalar metadata. Region topology, canonical
geometry construction and physical coverage need the geometry and GDS inputs.
Invalid evidence maps to exit 4 with incomplete reports. `SchemaError::Limit`
and `SchemaError::Sink` are distinct from malformed data. Check levels are
nonnegative integers, `auto` or `full`. Keep skipped, unfinished and unexecuted
counts separate. An absent legacy warning group means collection was disabled.
The check disclaimer accepts the E.4.2 Chinese string and the equivalent English
sentence emitted by the frozen reference. The port disclaimer follows E.4.2.
W05 checks contour winding, minimal starts, vertex simplification and component
ordering. Its running doubled-area numerator and denominator are each capped at
four times the configured exact-number bit limit.

### E.5 assembly and E.4 reporting

Use `PendingConfig::decode` for step 1 and `finish()` for step 6. Duplicate
keys anywhere fail in step 1. `EvalConfig::decode` checks the complete document.

Supply a nonempty `roots` map and either `entry_root` with `entry_file` or a
`single_cell` with root, file, cell, technology locator, DBU and grid.
The E.5 nullable allowlist applies to root labels, mounts, ordered GDS rules,
entry name, single cell, caller file, netlist binding and its two maps, plus
format, section and MD5 for either kind of netlist and roots for overrides only.
Null mounts and GDS rules mean empty collections. Preserve GDS rule order.
Check rule shapes and duplicate patterns across roots before template syntax.
Symbol checks share the pinned identifier tables of the syntax lexer.
The evaluator resolves physical paths relative to the configuration directory.

`load_overrides` uses canonical caller and source keys. Preserve the leading
`./` on local source paths to distinguish them from slot imports. Only local
`from_path` permits `..` steps within the caller root. Report
nonempty overrides sorted by caller root, caller file or empty string, canonical
source path and symbol. A file-specific entry takes precedence over a root rule.
`netlist_map` replaces entire declared entries. Validate all overrides, including
unused ones. Only report logical search locations. Omit both empty tables.
The 0.1 package and lock documents have no 0.2 representation.

### W15 argument fidelity and report handoff

Pass `EvalConfig` directly to the evaluator and return validated `EvalReport`
and, when requested, `CheckReport`. W15 retains the typed arguments alongside
these wire documents. Keep the numeric category (`int` or `num`) even when the
denominator is one. Preserve the tuple, list, set or dictionary kind, element
and key/value type tags (including empty containers), and each retained
representative key with its original type. Dictionary entries are key/value
pairs. A JSON object would coerce keys to strings and lose that identity.

For E.5 input, a bare JSON integer can carry an integer and an E.1 rational
can carry a number. The frozen E.4 projection can encode both with the same
exact triple. Its arrays, `list`, `set`, `entries` and `ancestor_ref` tags
preserve structural content but omit runtime type parameters. Do not infer a
numeric category from `text`, reconstruct a typed cache key from this projection,
or use report MD5 as a substitute for argument identity. A lossless cross-process
type annotation would need a separately agreed tool extension.

Computed MD5 values use lowercase. Expected MD5 inputs accept either case.
Preflight contexts pair `assembly` with step 1 and `netlist_map` with step 6.
Use a valid RFC 6901 pointer without a fictional source location.

E.4 checks the technology root against the mounted roots. When its source
was read, `bound_tech_impl.file_md5` must match that source's MD5.
File digests must agree for each source `(root, file)` and each netlist file
`(logical_name, root_index, rel_path)`. Search root indices are local to the
logical netlist.
Placement and readback rounding require exact `original` and `rounded` values.
For `netlist_rounding` use the I-11 event's `file`, `line`, `instance_path`,
`param` and `rounded` with the caller's `loc`. Omit `original` for an irrational
result.

### Resource model and verification

The reader retains one owned document, bounded by input and canonical byte size,
node count, logical byte limits and exact-number limits. Depth is bounded at 96
except for structure manifests (640 JSON levels to accommodate the reference
300-deep nested list arguments). A work list checks structural containers. The
immutable schema tree is parsed once per process. Per-call graph indexes are
linear in definitions and edges. The writer can stream directly to a formatting
sink or MD5 state. No global mutable job state, filesystem or host service is used.

Run `python -I -B crates/laylark-evidence/tests/oracle.py` from the workspace to
check the 0.2 projection of the frozen prototype vectors. The Rust delivery tests reconstruct these
documents and record the emitted bytes on native and WASI.
