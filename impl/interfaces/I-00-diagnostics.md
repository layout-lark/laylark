# I-00 Diagnostics, source positions, logical paths

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W01, crate `laylark-diag` (layer L0: depends on nothing) |
| Users | every package |
| Machine-readable part | `crates/laylark-diag/src/lib.rs` and its modules; the code registry `crates/laylark-diag/codes.tsv` |
| Design sources | toolchain.md 2.3 (logical paths) and 4 (diagnostics); spec 3.6.3, 20.2, 20.3; appendix E.1 (exact numbers) |
| Stub | none needed: everything below is implemented and tested |

## 1. Logical paths

`VPath` is a root (`RootId`, a `u32` the host numbers in the order of the evaluation
configuration) and a relative POSIX path in it. It is the only kind of path the core sees.

- `VPath::new(root, rel)` accepts `""` (the root) or plain segments separated by `/`. It refuses
  absolute paths, drive prefixes, `\`, NUL, empty segments, `.` and `..` (`PathErrorKind`).
- `VPath::resolve(dir, written)` turns a path written in a source file (`load`, `gds_file`)
  into a `VPath`. It applies `.` and `..` lexically and refuses to climb above the root
  (spec 4.3.2, 12.2.2). The loader checks the written path for any `.git` segment before
  resolution can remove it. It checks the result with `touches_git` and supplies the
  applicable language error code.
- Order: by root, then by the UTF-8 bytes of the relative path (spec 4.2.3). Cloning shares the
  text (`Arc<str>`).
- Real paths on disk, symbolic links and `.git` refusal at the host are I-01.

## 2. Source positions

- `Span { start, end }`: byte offsets into the file, `u32`. A source file over 4 GiB cannot be
  addressed; that is a limit of the toolchain, not of the language.
- `LineCol { line, col }`, both counted from 1. **The column is counted in Unicode scalar values
  (code points), not bytes or UTF-16 units**, so it matches the prototype's `source.char_col`.
  Every text location carries the byte span alongside, so an editor can convert to its own unit.
  The language server converts to UTF-16 from the span. Recorded in
  `crates/laylark-diag/ISSUES.md`, item 1.
- `LineIndex::new(text)` finds line starts once per file. A line ends at `\n`, `\r\n` or a lone
  `\r`. `line_col` is a binary search followed by a count of the characters in the line.
- `Loc` is one of the following (spec 20.2.2 item 2):
  - `Text(TextLoc { path, span, start, end })`;
  - `Binary { path, offset: u64 }`, a zero-based absolute byte offset in the original file,
    including when the reader is scanning a subrange of a GDS library;
  - `File(VPath)`, a file as a whole;
  - `Config { item }`, an item of the evaluation configuration.

For invalid UTF-8, store the first malformed byte range in the original source snapshot.
A truncated UTF-8 sequence spans the remaining bytes through EOF. Compute its line and
column at the end of the valid UTF-8 prefix and use that anchor for both endpoints in
`TextLoc::new`. The byte span supplies the range for editor highlighting.

When the parser needs the prototype's EOF compatibility line one past the last physical line,
use `TextLoc::new` with the reported line and column and the empty byte span `len..len`.
`LineIndex` reports the physical position of the byte anchor.

A truncated binary record points at its original record start. When the expected record
is wholly absent at EOF, use its expected absolute start, which is the end of the input.

## 3. Codes

- `ErrorCode` is a two-byte handle into the registry, which is built at compile time from
  `codes.tsv`. For each code the registry holds:
  - the id `E<chapter>-<seq>`;
  - whether it is retired;
  - the spec sections;
  - a title.

  `codes::E8_1` and so on exist only for active codes, so code that raises a retired code does
  not compile. `ErrorCode::lookup("E8-1")` and `ErrorCode::all()` serve `diag explain`.
- The registry is the spec 20.3.2 table: 130 codes, 110 active and 20 retired. Tests compare it
  with the spec table, with the 0.1 prototype plus its explicit 0.2 delta, and with every
  `E<n>-<n>` spelled in the sources of the other crates. A test that requires a trigger in the
  sources and a counterexample in the conformance suite for every active code is written. It is
  ignored until the interpreter (W15) exists.
- Laylark 0.2 uses `from __future__ import laylark_0_2`. The five package and
  lock codes E4-3, E4-4 and E4-6 through E4-8 remain retired in the table.
  Use E4-9 for an unmounted local slot and E4-10 for invalid external assembly.
- Persist code strings only. Inserting a row can change the private table index.
- For `E3-13` use module-load context. Point to the effective binding (including the
  last assignment) and relate the conflicting ancestor binding. For an inherited
  conflict, point to the class header and relate both ancestor bindings.
- `OtherCode` is a non-language identifier `namespace:name` over `[a-z0-9_.-]`. Its form can
  never clash with a language code (spec 20.2.1 item 4). Namespaces used so far:
  - `spice:`, `spectre:`, ... for netlist adapter diagnostics (`spice:unclosed-subckt`);
  - `limit:` for resource aborts;
  - `run:cancelled`;
  - `warning:` for non-blocking warnings, including `warning:label-deleted`,
    `warning:pin-render-cut`, `warning:int-from-num` and `warning:bbox-redefined`.

  New namespaces are added in this document.
- `Code` is either `Error(ErrorCode)` or `Other(OtherCode)`.

## 4. The diagnostic

`Diagnostic` has these fields (toolchain.md 4):

| Field | Type | Notes |
| --- | --- | --- |
| `kind` | `Kind` | `error`, `resource_abort`, `warning`, `hint`, `adapter`, `cancelled` |
| `code` | `Code` | constructors tie kind and code: `Diagnostic::error(ErrorCode, msg)`, `resource_abort(OtherCode, msg)`, `warning`, `hint`, `adapter`, `cancelled()` |
| `message` | `String` | one line, no trailing period required |
| `loc` | `Option<Loc>` | |
| `context` | `Option<Context>` | `ConfigPreflight { stage, json_pointer }`, `ModuleLoad(Vec<Frame>)`, `EntryCall(Vec<Frame>)`, `Generation(Vec<Frame>)`, `Placement { root, path: Vec<PlacementStep> }` (spec 3.6.3); the first four render "placement path: not applicable" |
| `extra` | `Vec<(String, Value)>` | the fields each code must report (spec 20.2.2 item 4), in the order added |
| `suggestion` | `Option<String>` | required for `E1-5`, `E2-8` |
| `related` | `Vec<Related { loc, note }>` | for example the two sources of `E11-1` |

- `Value` is `Null`, `Bool`, `Int(i64)`, `Str`, `Exact`, `Path(VPath)`, `List` or `Map`.
  `Exact { num, den, text }` is the E.1 form. It carries decimal integer strings and
  canonical text. I-02 provides `From<&Num> for Value`.
- Resource aborts use `Kind::ResourceAbort` and a `limit:` code. Language errors use
  `Kind::Error` and an `ErrorCode`. The two remain distinct in text and JSON.
- Building one: `Diagnostic::error(codes::E8_1, "...").at(loc).with_context(ctx)
  .with_extra("off_grid_count", 2)`.
- `sort(&mut [Diagnostic])` orders by (path, line, column, code) (toolchain.md 4, "deterministic
  order"). Diagnostics without a path come first. A binary location sorts by its offset. Codes
  sort in registry order (chapter, then number), then other codes by text. The sort is stable.

## 5. Renderings

Both renderings are pure functions of the diagnostic and a `Sources` (how a path is shown, and
its text for the snippet). Neither depends on the platform, the locale or the clock.
`TextLoc::root()` and `Loc::root()` expose the existing numeric handle. Supply
`Sources::root_id` to emit the logical string `root` and root-relative `file` in JSON.
This bypasses the terminal display name. E.3 and E.4 use these fields with one-based
`line` and `col` for lexical locations, including locations in helpers.

For preflight use `PreflightStage::Assembly` (step 1, including single-cell setup)
or `PreflightStage::NetlistMap` (step 6). The context kind is `config_precheck`.
Use `SchemaError::json_pointer()` for the RFC 6901 location from configuration
decoding and validation. The empty pointer identifies the entire document.
Pass `render::redacted(&diagnostic)`
to either renderer before reporting preflight failures. This retains the registered
reason, code, stage and pointer and discards free-form values and locations.
Never copy a supplied directory into the pointer or invent a source line.

`Sources::line_index(path)` can lend an index for the same snapshot as `Sources::text(path)`.
Rendering builds the index on demand when the source provider omits it.

- `render::to_text` gives rustc-style text:
  - `error[E8-1]: message`;
  - ` --> file:line:col`;
  - the source line with carets, tabs shown as four spaces;
  - extras, `help:` for the suggestion, `note:` for each related location, and the context
    stack.
- `render::to_json` gives one JSON object with a fixed key order:
  `kind, code, message, loc, context, extra, suggestion, related`. Absent values are `null`
  (or `[]`/`{}`). The numeric fallback carries `type`, `file`, `root`, `rel`, `line`, `col`,
  `end_line`, `end_col`, `start_byte` and `end_byte`. The `kind` strings for resource
  aborts and language errors are `resource_abort` and `error`, respectively.
  Fixed integer fields, including `u64` offsets and placement sequences, are emitted as
  full decimal JSON integer tokens. Consumers requiring all 64 bits must read them
  with an exact integer decoder because a binary64 parser can round values above
  `2^53 - 1`. Use `Value::Int` for signed integer extras. For a count above `i64::MAX`
  or a count that must travel losslessly through a binary64 JSON reader, use
  `Value::Exact` with denominator `"1"` and the decimal count as both numerator and text.
  For example, `{"num":"18446744073709551615","den":"1","text":"18446744073709551615"}`
  represents `u64::MAX`.

Example from `tests/render.rs`.

```json
{"kind":"error","code":"E8-1","message":"coordinate off grid at placement",
 "loc":{"type":"text","file":"top.lyk","root":0,"rel":"top.lyk","line":5,"col":2,"end_line":5,"end_col":36,"start_byte":74,"end_byte":108},
 "context":{"kind":"generation","stack":[{"name":"entry main","loc":null},{"name":"top","loc":{...}}],"placement_path":"not_applicable"},
 "extra":{"off_grid_count":2,"smallest":[{"num":"1","den":"2","text":"1/2"},"xmin",0]},
 "suggestion":null,"related":[]}
```

- Only terminal language errors, adapter errors and resource aborts belong in
  `eval-report.json` `diagnostics[]`. This object is the proposed element shape
  pending its definition in appendix E (`ISSUES.md`, item 3).
- Out of scope here: the LSP `Diagnostic` (W19 maps from this model); SARIF (toolchain.md 13);
  `diag explain` text (W13, from `ErrorCode::title` and `sections`).

### Runtime warnings

Use `Diagnostic::warning` with the following allocation-free `OtherCode` constants.
These identifiers do not consume language error numbers.

- `INT_FROM_NUM` points to the start of the explicit conversion. Suggest `floor`,
  `ceil` or `round`. The caller can carry the integer as an E.1 `Exact` in
  `extra.value`. Only successful conversions from the runtime type `num` warn.
- `BBOX_REDEFINED` points to each subsequent valid `set_bbox` in the same active
  cell generation. Relate the immediately preceding valid declaration. Calls
  A, B, C produce A to B and B to C warnings. The last valid declaration wins.

Both warnings are enabled by default. The caller keeps one stream in dynamic order,
including repeated calls. Emit to stderr in that order before any later terminal
diagnostic. Cache the ordered stream for the entire dynamic cell subtree, including
interleaved child events. Replay it once only when a hit skips the body (17.2.7).
Do not replay its children again. Neither location sorting nor deduplication applies.

The report writer projects events into the corresponding `warnings` categories,
never into `diagnostics[]`. Retain each category's relative order and all earlier
events on `error` or `resource_abort`, preserving the distinct statuses (E.4.1).

- `int_from_num.items[]` contains `loc`, `phase` (`module_load`, `entry` or `cell`),
  `gen_id`, `strname` and the E.1 exact integer `value`.
- `bbox_redefined.items[]` contains `loc`, `previous_loc`, `gen_id`, `strname`,
  `previous_bbox` and `new_bbox`. Each box is the original unrounded argument,
  encoded as `[[xmin, ymin], [xmax, ymax]]` with four E.1 exact numbers.
- Locations identify call starts by file, line and column. Use the logical
  generation ID and structure name after naming and sealing. Both are null
  outside a generation or if it failed to seal.
- Each enabled category with no events has `enabled: true` and `items: []`.
  A disabled category has `enabled: false`. A missing category in an older
  report means uncollected. Readers accepting unknown keys can read the extension.
  Report bytes change even for an empty list.

### Flattened placement paths (draft mapping)

For a diagnostic that must distinguish references copied by a single flattened
placement (16.1.3), keep the frozen `PlacementStep` fields. A producer can attach
`extra.flatten_copy` as a list parallel to the placement path, with a copy ordinal
for a copied step and null otherwise. This proposal does not change the evidence
path format, where the ordinal belongs to the relevant step.

## 6. Memory and parallelism

- A diagnostic is a few small owned values. A code is 2 bytes. A path shares its text.
- There is no global state; every type is `Send + Sync`. Parallel generations build their
  diagnostics independently. The caller uses `sort` for location-based views only.
- `LineIndex` holds 4 bytes per line. A source provider can reuse the index for each snapshot.

## 7. Open before freezing

1. Comments from the users on the field set and the JSON shape, above all W15 (evaluation),
   W13 (command line) and W19 (language server).
2. Whether `extra` keys get a per-code schema in the registry (`codes.tsv` could carry the
   required keys from spec 20.2.2 item 4). This is proposed as a backward-compatible addition
   after v1.
