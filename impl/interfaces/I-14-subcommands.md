# I-14 Subcommand registration

| | |
| --- | --- |
| Status | Laylark 0.2 |
| Provider | W13, `laylark-cli` (native L6 application) |
| Users | Tool packages, including W04, W06, W07, W12, W15, W18, W19, W20, W21 and W24 |
| Implementation | [registry](../crates/laylark-cli/src/commands.rs), [output](../crates/laylark-cli/src/output.rs), [compare](../crates/laylark-cli/src/compare.rs), [native host](../crates/laylark-host-fs/src/lib.rs) |
| Design | toolchain.md sections 2.3 and 3, work-breakdown.md W13, I-00, I-01, I-03, I-04 and I-05 |

## Registration and ownership

The native executable owns argv, the two output streams and process exit.
`COMMANDS` is an ordered slice of unique `Command { name, help, handler }` entries.
The first help line is the short description. A missing handler reserves the name
and returns development exit 3. The reserved commands are `netlist` and `deliver`.
The prototype `run` and `cell` spellings also exit 3 with migration hints.

A tool exports its typed operations, result writer and error categories. Register
one local adapter as `Handler::Tool(fn(&[String], &mut Sink<'_>) -> Result<Reply, Failure>)`.
The slice excludes the command name and global `--json` switch. Validate arguments
before granting file access. The adapter can stream events before returning
one final reply or a failure. The CLI owns `ExitCode` and maps W06 outcomes
in the comparison adapter. No tool imports the application crate.

`Handler::Raw(Some(fn(&[String]) -> ExitCode))` runs before the CLI locks
stdout or stderr. The service owns stdin, stdout, stderr and protocol framing,
even with `--json`. Command help stays in the regular dispatcher.
`laylark lsp` invokes W19 `run_stdio` directly. Only JSON-RPC frames with
Content-Length headers go to stdout. No JSONL diagnostics or final CLI result
are added. Shutdown followed by exit returns 0, abnormal exit returns 1, and
unsupported arguments (including `--config`) or I/O failures return 4.
For example, `--json --config=x lsp` fails global prefix validation with JSONL
and exit 4, while `lsp --config=x` reaches W19 and exits 4 with silent stdout.
Use `lsp` with no arguments or `lsp --workspace ABSOLUTE_DIR` followed
by zero or more `--allow-root ABSOLUTE_DIR` pairs. Relative paths, inline
values, unknown options, incomplete pairs and inaccessible grants exit 4
silently. EOF before a clean exit returns 1. `view` and `serve` use a raw
W20 launcher.

## Invocation and options

`laylark [--json] COMMAND [OPTIONS]` accepts UTF-8 arguments. `--json` can also
follow the command before `--`. The latter ends option parsing, including for
names starting with a dash. Top-level `--help` / `-h`, `--version` / `-V` and
`COMMAND --help` need no input. Version output distinguishes the Cargo package
version from the Laylark 0.2 language baseline.

### Headless image export

`laylark [--json] render INPUT -o FILE` is a tool handler. It shares the
evaluation reader with `view`, accepts positional E.5 documents and workspace
envelopes, and opens external GDS read-only. A GDS `--cell NAME` selects a
structure. For Route 1, `--grid VALUE` sets the evaluation grid and a separate
bare `--grid` draws a coordinate grid. Image options are local to this command.
The output is replaced atomically. JSON mode writes a single terminal result
with image dimensions, physical coordinates, layers, styles and byte count.
See [laylark-render](../crates/laylark-render/README.md).

### Evaluation configuration

`build`, `check`, `view`, `serve` and `render` take `--config FILE` before or after
the command. Value options accept separate arguments or `--key=value`.
Only `--mount`, `--map-netlist` and `--gds-path` repeat. A second occurrence
of the same CLI slot or logical netlist name is a usage error. CLI paths
start at the current working directory. Relative E.5 grants start at the
configuration directory.

| Scope | Options |
| --- | --- |
| Evaluation configuration | `--config FILE`, `--workspace-root DIR`, `--entry NAME` |
| Mounts and netlists | `--mount SLOT=DIR`, `--map-netlist NAME=FILE` |
| Ordered GDS roots | `--gds-path DIR` |
| Evaluation policy | `--mode conservative\|lenient`, `--lenient-config FILE` |
| Limits | `--max-steps N`, `--max-depth N`, `--max-vertices N`, `--max-number-bits N`, `--max-memory BYTES` |
| Checker policy | `--check-level 0\|<k>\|auto\|full`, `--top root:N`, `--max-occurrences N`, `--max-check-work N`, `--fail-on STATES`, `--cache-dir DIR` |
| Output | Explicit destinations, no overwrite without `--force` |

- Without configuration, a loose entry mounts its parent as `workspace`.
  `--workspace-root` changes this grant and requires the file inside it.
  With configuration, `entry_root` and `entry_file` select a relative module
  in `roots`. A positional replacement must remain inside that entry root.
  `--entry` replaces `entry_name`. `--workspace-root` conflicts with `--config`.
- `--mount` grants a directory as a root with ID `SLOT` and binds the local
  slot of the entry root to it. Slot names follow section 4.1.1, with
  `workspace` reserved. A new grant cannot reuse an existing root ID.
  A CLI slot replaces a same-named local binding. Use E.5 for more complex
  topologies, root labels, ordered `gds_names` or single-hop `load_overrides`.
- `--map-netlist sch=bench/design.sp` replaces the entire `sch` row with
  `{"path":"design.sp","roots":["<resolved bench directory>"]}`. For
  explicit format, section, digest or multiple search roots use E.5.
  W15 validates even unused rows at step 6. A map grants no new logical
  netlist declarations. A nonempty CLI GDS search list replaces the E.5 list.
- CLI limits replace individual `resource_limits` keys. In table order these
  are `steps`, `depth`, `max_vertices`, `rational_bits` and `memory_bytes`
  (which precedes `memory`). CLI integers are unsigned decimal u64, with
  `--max-depth` limited to u32. W15 applies its effective ceilings. The
  checker also accepts `max_occurrences`. Conservative mode clears inherited
  relaxations. `--lenient-config` supplies one E.5 `lenient` object and
  requires lenient mode.
- Native configuration files have a 4 MiB limit each. Use
  [Appendix E.5](../../docs/spec/appendix-e-delivery.md) with schema
  `laylark.eval_config` and string version `0.2`. I-05 checks JSON at up to
  96 open parents and 2,000,000 values. Extensions may carry tool objects.
  Preserve rejected assembly bytes for W15, including duplicate keys, invalid
  number spellings and authored error order. Retain a malformed external
  netlist table verbatim through step 6, even with CLI overrides to the
  earlier stages. A replacement cannot hide an invalid table. Never use a map that collapsed
  duplicate keys or a 64-level sidecar decoder for this input.
  W15 diagnoses the assembly before module loading and checks netlist
  overrides after entry and technology selection. Preserve I-00 codes and
  RFC 6901 pointers, including `E4-10`, `E11-5`, `E5-4` and `E14-1`.
  An evaluation diagnostic exits 1. A resource diagnostic exits 2.
  CLI usage, host I/O and oversized configuration files exit 4.

### Route 1

`build`, `view` and `serve` can select a cell directly.

```text
laylark build --cell src/lib.lyk:Chip --mount fab=tech --tech @fab/t.lyk:Process --dbu 1nm --grid 5nm --out-dir out
```

- Supply `--cell [ROOT:]FILE:CELL` and `--tech [ROOT:]FILE:CLASS`.
  `@ROOT/FILE:SYMBOL` is another spelling of a logical locator.
  Unqualified files use `workspace`. For loose selections, resolve native
  file arguments from the current directory with the cell's parent as the
  default workspace. Explicit logical paths are relative to their root.
  When both selectors use named mounts, the CLI grants only those mounts
  and any other explicit roots. It does not implicitly mount the current
  directory. Sibling destinations for `--out`, `--out-dir` and `--record`
  are allowed. All mounted input trees remain read-only.
  `--dbu` and `--grid` are required positive decimals in um, optionally
  suffixed with `um` or `nm`. `--libname` sets the library name.
- `--args ARRAY` supplies `pos_args`. `--kwargs OBJECT` supplies `args`
  and the optional call-site `name`. Preserve integers and convert decimal
  tokens directly to exact E.1 values. Use E.5 to specify units, GDS header,
  netlist declarations or a top binding.
- These switches form one E.5 `single_cell` object and conflict with a
  positional entry, `--entry` or an existing configuration selection.
  With `--cell` an assembly file omits its entry selectors. An ordinary
  `--config` can already contain the complete `single_cell`. W15 loads
  the cell file then the technology file, validates their exports and calls
  the cell directly. Missing exports report `E4-2` and a non-cell reports
  `E5-5`. There is no generated source file.

## Evaluation and independent checking

`check [FILE] [--deep]` never writes. For ordinary entries the default
uses I-10 `load` and reports module effects without calling the entry.
`--deep` and configured single cells run the complete W15 evaluation.
`build [FILE] [-o FILE | --out FILE] [--out-dir DIR] [--cache] [--check] [--spill-dir DIR | --no-spill]`
uses W15 delivery. `--cache` enables in-run evaluation reuse. Large `build` and
`deliver` runs spill intermediate page/pending data automatically using thresholds
derived proportionally from the effective memory budget (`--max-memory`); `--spill-dir DIR`
chooses the temporary spill directory (disjoint from inputs and outputs, checked with the
same directory safety rules), and `--no-spill` forces purely in-memory evaluation (conflicts
with `--spill-dir`). `check` never writes temporary spill files.
`--record FILE` requests the I-06 sidecar. For caching or recording,
validate through `deliver_config` first and project the successful assembly
onto the typed API using the same captured bytes and grants. Require matching
GDS before publication. A successful recording supplies all artifacts. The
sidecar is a separate explicit target, disjoint from inputs, GDS, output
directory and checker cache. Apply the same preflight, staging, digest and
`--force` rules.

Only explicit destinations authorize writes. An output directory requests
`layout.gds`, `structure-manifest.json`, `check-evidence.json` and
`eval-report.json`. An explicit GDS filename takes precedence over
`layout.gds`. On evaluation failure publish only the evaluation report if
available and requested. On success commit those artifacts before starting
`--check`, which adds `check-report.json` in that directory. A checker
failure leaves the evaluation artifacts intact.

The synchronous native host holds immutable input blobs for this invocation
(up to 256 MiB total per evaluation). Directory listings consume a cumulative
100000-entry budget before sorting. Output name checks inspect at most 100000
entries per directory. Exceeding a budget exits 2. Explicit workspace,
mounted, GDS and netlist roots, config, entry and actual source files must be
disjoint from output targets and output directories in both directions.
This also applies to a failure report under `--force`. Reserve declared
input directories independently of which grants the evaluator reaches.
That includes each CLI netlist file's parent, every external `netlist_map`
root and all mounted roots. The entry root covers `single_cell.netlists`
and its entry-relative search paths. Only W15 authorizes netlist reads at
step 6. An overlapping destination exits 4 without staging any files.
Compare physical paths through the nearest existing ancestor, folding ASCII
case on Windows. Reject nonlocal prefixes before opening files. Require
stable local directories without redirections for publication. Preflight
all named destinations, stage complete siblings and publish atomically per
file. Existing files require `--force`. A group of files has no rollback
guarantee after publication starts.

`assert GDS EVIDENCE [-o FILE | --out FILE] [--force]` reads an immutable pair
(default 256 MiB combined, override with `--max-memory BYTES`). It opens no
source design. Both this command and `build --check` feed exact E.3 bytes
and GDS to I-13 `check_offline` or `OfflineRequest`. W21 replays embedded
netlist snapshots and waivers with no external binding provider. Memory and
vertex options set checker scratch/GDS and vertex limits. `--max-vertices`
requires checking in a build or check invocation. Without a checker this
option exits 3. Viewer limits apply to the `/check` endpoint.

- `--check-level 0|<k>|auto|full` defaults to `auto`. No `--full`,
  `check_mode` or `--draft-assertions` alias is accepted.
- Omit `--top` to check all logical roots in E.3 order with cumulative
  limits. `--top root:N` selects one root and overrides E.5 `check_tops`.
  E.5 `check_tops` selects a nonempty set of distinct logical roots. Visit in
  E.3 order with shared cumulative limits. Empty, duplicate or unknown
  selections and multi-root caching exit 4.
- `--max-occurrences N` and `--max-check-work N` on `assert` and `build --check`
  set the checker occurrence budget (default 1000000) and geometry/check work
  budget (default 100000000), overriding E.5 `resource_limits.max_occurrences`
  and `resource_limits.max_check_work`.
  On resource abort exit 2, even with a report. Publish any attached incomplete
  E.4 to the requested path and render it in the terminal result. Retain successful
  evaluation artifacts. If the metadata reserve runs out, publish no check report.
- `--cache-dir DIR` requires one explicitly selected top. Use a separate
  trusted local directory. The v7 key binds the raw E.3 digest, GDS and
  checker policy. Use empty external binding bytes and `None` on replay.
  Treat corrupt entries as misses and replace only with `--force`. Evaluate
  a cache miss once with `evaluate_with_incomplete`. Never cache an abort.
- A completed traversal exits 0 unless a state selected by `--fail-on`
  occurs (exit 5). Accept `violation`, `unchecked` or both comma-separated.
  Reapply this policy on hits. Skipped child assertions never trigger it.
  Mixed-net `E16-2` and deferred `E14-6`, `E14-7` or adapter diagnostics
  exit 1. Other roots retain their verdicts. Invalid evidence exits 4,
  including decode and replay failures. Resource aborts exit 2.
  Publish any attached incomplete E.4 to the explicit destination.
  For each deterministic abort, send the original code and diagnostic
  to stderr in both output modes. `E16-2` identifies the assertion site.
  Deferred reads retain the netlist location, instance, parameter, dialect
  details and triggering assertion. JSONL also emits each original E.4
  diagnostic as a `diag` event before the result.
- JSON check results contain `type: "result"`, `status` (`ok`, `failed`,
  `invalid_evidence` or `resource_abort`), `exit_code` and `report`.
  If the metadata reserve cannot hold an invalid-evidence report, omit
  `report` and keep `status: "invalid_evidence"` and `exit_code: 4`.
  Usage and host errors keep `status: "error"`.
  E.4 retains each top's completion flag and counts. Human output uses
  W21 rendering including its design-intent disclaimer. Evaluation-only
  results give `steps`. Artifact events carry the digest of the bytes written.

`report show FILE` reads a validated E.4 evaluation or check report.
`report diff A B` requires matching report types and lists differing
top-level fields (0 equal, 5 different). In JSONL, `show` returns `status: "ok"`,
`exit_code: 0` and the `report` object regardless of the recorded outcome.
The `diff` result contains `equal` and `differences` (field names). Compare decoded section 17.2 fields
for evaluation reports. For section 19.5.2 use the same-input convention
including exact input digests. Match roots, instances, violation units and
waivers by identity, compare contour regions by empty exact XOR and ignore
presentation sort keys, disclaimer language and informative ports. A report
alone cannot establish equivalence between different source artifacts.

For `check`, `build`, `view` and `serve`, an out-of-root source `load` (including a
junction escape) is E4-1, exit 1 under section 4.3.2. A rejected CLI path
argument is a host or usage error, exit 4.

## Native viewer session

`view [MAIN.lyk] [--config FILE] [--no-open] [--port N] [--ui-dir DIR]` owns raw stdio. Bind only IPv4
127.0.0.1 on the requested port (0 by default). After W15 load and recording,
write and flush one private URL to stdout. Its fragment contains the one-use
launch credential. Never send the fragment as a request target. Unless
`--no-open` is present, pass that URL to the platform opener.
`--ui-dir DIR` grants a trusted public static directory containing a readable
`index.html`. Invalid, missing and overlapping grants exit 4. Keep the UI
disjoint from all design, GDS and netlist roots. Without this option the
launcher tries `viewer/ui` beside the executable and falls back to the
script-free notice (`script-src 'none'`) if absent, invalid or overlapping.
In that case it prints a one-line `--ui-dir` hint to stderr.
`serve` accepts the same options and always skips the platform opener.
Build outputs, checker switches and `--deep` exit 4 before launch.

A loose file uses `Server::design_with`. A watched `--config` uses
`Server::design_config`. An explicit entry name, nonempty GDS list and
complete CLI evaluation limits override the watched settings on reload.
Changes requiring an assembled document (including `--cell`, additional
mounts, mapped netlists, mode, checker vertex budget or positional
replacement) use `Server::design_document`. In this case the initial E.5
bytes stay in memory and the native design inputs remain watched. No
design grants are exposed as a private HTTP workspace. A Route 1 snapshot
has no editable entry, so `/source` returns 404 and `/save` returns 403.

Use the [W20 loopback contract](../crates/laylark-serve/README.md) for
Host, Origin, Fetch Metadata and framing. Windows uses BCryptGenRandom,
Unix reads /dev/urandom. Entropy failure is fatal. Exchange the launch
bearer once via `POST /exchange`. Use the resulting independent 256-bit
session bearer for all of the following POSTs (empty body unless specified).

| Route | Response or operation |
| --- | --- |
| `/status` | Snapshot generation, current save baseline (`base`), last good entry BLAKE3 (`recorded_base`), sidecar BLAKE3 (`content`) and `stale` flag plus latest `invalidation` or null. Empty GET is also accepted |
| `/load` | Logical roots, relative files, navigation paths and exports in module completion order, plus the active `entry_name` (null for Route 1) |
| `/entry` | Send `{"entry_name":"name"}` to select an exported `@entry` in memory or `{"entry_name":null}` to clear the override. Return the updated `/status` body. Route 1 returns 403 |
| `/manifest`, `/evidence`, `/report` | E.2, E.3 and evaluation E.4 |
| `/check` | I-13 embedded replay using the retained E.3 and GDS. Empty body uses configured tops and level. Optional JSON `root` and `level` override these choices |
| `/source`, `/gds`, `/record` | Original entry, generated GDS and I-06 sidecar bytes of that snapshot |
| `/file` | Exact E.3 source pair `{root,file}` returns frozen `{root,file,text,readonly}`. Only the ordinary entry is editable. Unlisted pairs return 404 and malformed requests return 400 |
| `/control` | I-07 controls including read-only `pick`, `source`, `search`, `exact` ([§6](I-07-session.md#631-retained-recording-json)) and W26 binary publication |
| `/replay` | Verify the recording against its immutable host, config and options |
| `/replay_interval` | JSON fields `node`, `cold`, `start`, `end` as unsigned decimal strings, plus `segment` and `default_provenance` as lowercase BLAKE3 hex. Return encoded complete provenance for [start, end). Mismatch returns 409 |
| `/save` | JSON with exactly `base` and UTF-8 `text`. Only the entry may be replaced. Return the saved digest. A stale base returns 409 |
| `/shutdown` | Acknowledge and stop the session (CLI exit 0) |

The launcher installs `offline_checker!(laylark_check)` for every source.
A check does not advance either counter. Before I-07 open there is no
client revision and `invalidation` stays null. I-07 invalidation accepts logical
`(root,file)` pairs. Its response retains both decimal strings `revision`
and `view`. Display publication keeps LLDB v1 framing.

The 16 KiB request limit includes JSON framing. The owner polls the content
of consumed inputs every 500 ms between requests. It keeps at most 256 MiB
of captured input per snapshot. A change runs a fresh load and recording
with in-run reuse enabled. Only a successful replacement advances generation
and invalidates the engine. A failed reload marks the prior snapshot stale
and leaves its replay bytes intact. Replay uses the frozen path resolutions,
file bytes and directory listings
(100000 entries total). Save validates the client's base against the current
save baseline and disk before staging and again before sibling rename.
Successful replacement advances that baseline immediately, even if the next
load fails. Use the returned digest to correct an invalid edit. This requires
stable directories and cooperative writers during the final replace.

The owner resolves unfiltered pages from all recorded roots in physical
order. W26 handles translations, integral array steps and its normal
vector / bitmap / Reduce ladder. Return Reduce for unsupported reference
transforms or fractional steps, over 256 candidate pages or over 100000
node and page visits. W16 leases cover supplied pages and external blobs.
The engine budget excludes W15 evaluation and the host recording itself.
Only the owner accesses the engine, leases, snapshots and replay state.

## Results and exit status

| Exit | Meaning |
| --- | --- |
| 0 | Success, including an equivalent comparison |
| 1 | Invalid input or language error, including a terminal checker error |
| 2 | Resource limit |
| 3 | Operation not implemented during development |
| 4 | Usage, invalid evidence, configuration file access or host I/O error |
| 5 | Completed verification did not meet its target, including different or uncompared inputs |
| 130 | Interruption (reserved) |

The synchronous sink writes command rows and artifacts to human stdout, and
progress notices and diagnostics to stderr. A silent human reply adds no newline.
Machine rows are `progress` events with an `event` field. A notice instead uses
`message`. An `artifact` carries `path` and a lowercase hexadecimal `md5`.
A stream can end in failure after partial data. Require the terminal result
before treating rows as a complete dump or listing.

In JSON mode stdout contains only JSON Lines. There is one final `{"type":"result",...}` if stdout
remains writable. Help and version use status `ok` and a `help` or `version`
string. A failure emits a `diag` record with either an I-00 or E.4 `diagnostic` object
or a tool `kind` and `message`, then a result with `status` and `exit_code`.
An invalid GDS record retains its error code and absolute byte offset when
available. Output failure returns 4. After the first stdout write error the
sink never writes or flushes stdout again, including the terminal result.
A failed stderr diagnostic also changes a later successful reply to error 4.
A writable stdout still receives the terminal error result. A checker error must preserve successful evaluation
artifacts and a verification failure must preserve completed outputs.

## Read-only tools

- `gds dump FILE [--max-memory BYTES] [--max-records N]` streams a strict
  I-03 library read from the same immutable snapshot path as compare.
  Both value options accept a separate value or `=`. Defaults are 268435456
  snapshot bytes and 10000000 records. Neither caps process RSS. A `record`
  row includes absolute `offset`, `kind`, full `length`, `data_type` and
  `payload_hex` (wire bytes after the four-byte header). A `padding` row gives
  the offset and length of a validated zero chunk. The final `records` count
  excludes padding. Invalid data exits 1 and either budget exits 2.
- `diag list` streams one `code` row per I-00 entry in registry order, with
  `code`, `status` (active or retired), `title` and `sections`. `diag explain CODE`
  selects one entry and adds a CLI `suggestion`. The final `codes` count includes
  retired entries. Unknown identifiers exit 4.

## Conformance

`conformance run SUITE --role interpreter|checker|full [--json]` requires one
suite and one role. `--role=X` is equivalent. Put `--` before a dash-prefixed
suite name after specifying the role. Validate arguments before host access.
Grant only the explicit suite directory or a JSON manifest's parent as the
workspace root. A manifest selects E.5 relative to itself, retaining raw
bytes. Case observations describe evaluation, including exit 0 when an expected
checker abort passes. W07 `run_suite` owns discovery, ordering and verdicts.

A `progress` row with `event: "case"` carries `id`, `verdict` (`pass`, `fail`,
`unsupported` or `not_applicable`) and any `observation` and `reason`. Human
rows carry the same data. One final result includes `suite_version` (null if
absent), `features`, `passed`, `failed`, `unsupported` and `not_applicable`.
A nonzero failure count gives `failed` and exit 5. Otherwise `completed` gives
exit 0 even with unsupported cases. Completion makes no claim of full coverage.
Host, manifest, emission and internal errors stop the stream with exit 4 and
no suite summary. A writable stdout still receives the regular error result.

## Formatting

`fmt FILE... [--check | --write | --in-place] [--width N] [--json]` uses W18
with a soft width in Unicode scalars (u32). Unlike the original implicit
rewrite proposal in toolchain section 3.2, this draft defaults to `--check`.
It reports each file without changing it. Already formatted inputs exit 0,
any required change exits 5. `--write` and `--in-place` explicitly request
replacement of changed files only. All sources must format before publication.
The JSON result contains `changed` and `status` (`ok` or `needs_formatting`).
Check rows include `event: "format"`, `path` and a `changed` boolean.

`fmt --stdin` accepts no files or write options. It returns formatted UTF-8
on stdout (the `source` string of the JSON result) or checks it with `--check`.
Use `--` for dash-prefixed file names. Each file is a single FsHost snapshot
with its parent as root. Stdin is read up to the cap plus one probe byte.
I-09 limits each input and formatted output to 16 MiB, with the W18 token
and syntax limits. Syntax errors exit 1 and resource aborts exit 2 with I-00
diagnostics. Usage and host errors exit 4.

## GDS import

`import gds INPUT.gds --out DIR [--level L0|L1|L2] [--json]` accepts `-o` as
an alias. Unsupported levels including L3 exit 4. W24 defaults to L1 and `--reference-threshold 20000`. The switches
`--reference-fractional-arrays` and `--no-raw-layers` select external
preservation and strict layer policy. There is no CLI technology binding yet,
so strict mode rejects any unbound layers (plain import exits 1, W24
verification classifies this as a usage error). `--max-memory BYTES`
(default 268435456) independently bounds the immutable GDS snapshot and
generated UTF-8 including the manifest and any report. For verification it
also sets W24's aggregate job snapshot and W06 model caps. It is not an RSS
limit. Invalid GDS exits 1 and resource limits exit 2.

`--verify` calls W24 `import_verified` entirely in memory with the original
GDS and optional `--workspace-root DIR` and repeated `--mount SLOT=DIR`. W15 evaluates the staged package.
W06 compares whole-library records for L0/L1 and hierarchical geometry for L2.
KLayout stays `not_run`. The CLI preserves W24's exit and report even when
verification fails. Only equivalence exits 0. A completed difference exits 5,
evaluation errors exit 1, limits exit 2 and usage or host errors exit 4.
Preflight `import-report.json` alongside all generated targets before staging.
Publish it last. Translation failure can yield only the report. Both human and
JSONL results include status and report MD5. Verification needs no working
files. Only final publication uses the local staging policy below.
`import virtuoso` remains reserved (3).

Keep the original snapshot as `source.gds` in the package when W24 emits
references. Preserve W24 warnings, including legacy library headers and
off-grid pitches. Print confidentiality notices with raw layer count and
files before and after publication. JSON mode uses progress messages.
Each published file produces an artifact with path and lowercase MD5.
The result contains an `artifacts` count. Verification adds `exit_code` and
`report_md5` and uses the W24 verdict as `status`. Plain translation uses `ok`.

## Private layer-name drafts

`import layer-names --interface MODULE:CLASS --impl MODULE:CLASS`
takes `--workspace-root DIR` or repeated `--mount SLOT=DIR` (or both).
Use `./file.lyk:Class` or `@slot/file.lyk:Class`. W24 `draft_layer_names`
takes two `TechClass { module, symbol }` selectors, binds the classes in
one probe and discovers inherited interface layers. `--max-candidates N`
and `--max-probe-runs N` default independently to 256. Exhaustion exits
2 without publishing a partial draft.

Without `--out FILE`, stdout contains the private `laylark-layer-names/2`
document, schema version `0.2`. The JSONL result carries `status: "ok"`,
`unresolved` (count) and `draft` (object, or null with file output).
With a file emit its artifact and digest. `--force` requires `--out`.
Unexpected positional arguments exit 4 without echoing their values.
Report the confidentiality warning and unresolved pairs on stderr or as
JSONL progress. Aliases have null names and require human review.

Both import adapters snapshot explicitly named local directories through
FsHost. Workspace files enter `Environment.files`. Each additional slot
has a distinct `RootSnapshot` mounted on the workspace. Validate options
before opening inputs. Reject links, junctions, Git metadata, ASCII case
collisions and non-local Windows paths. Charge up to 100000 directory
entries across all roots, including repeated directories. The default
staged byte cap is 256 MiB. Reject equal or nested input/output paths in
either direction before reading snapshots, including ASCII case aliases
on Windows. There are no implicit search roots or subprocesses.

## Local publication

Assume stable parent directories during access as for the host below.
Windows format paths and import destinations accept only local disk prefixes.
Reject Git metadata, symlinks and reparse points in output paths. Import
accepts only distinct, simple sibling names from W24 and checks every target
before staging. Reject ASCII case aliases and file/directory prefix conflicts.
Existing targets fail with exit 4 unless `--force` explicitly
permits replacing regular files. Never replace the input GDS. Import does
not prune unrelated or obsolete files. Use a fresh directory for a fresh package.

Stage with exclusive sibling files. Replace by rename for explicit rewrites.
Without replacement authority, publish by hard link to prevent overwriting a
newly appeared destination. Filesystems without hard links return a host error.
Publication is atomic per file. A late I/O failure can leave already published
files in place. Unpublished temporary files are removed on normal error paths.

## Compare

`laylark compare A.gds B.gds --mode record|geometry|flat [--json]` compares two
explicit local inputs. Mode defaults to `record`. Both `--mode=X` and `--mode X`
work. Duplicate value options and unknown options are usage errors. Import
`--rename-map` is reserved until the mapping manifest is available.

- Record compares libraries. Geometry uses W06 unit identification and I-04.
  Flat selects the unique top in each input. A missing or ambiguous root is
  a usage error. Unsupported transforms produce an uncompared result.
- Completed comparisons forward W06's single `laylark-compare` result verbatim,
  including its own schema version, I-05 values, first difference and any
  uncompared sites. The process code comes from W06. No secondary equality
  decision or report wrapper is added.
- Comparison limits are application defaults. `--max-memory BYTES` (default 268435456)
  separately caps each immutable input snapshot, W06 model bytes and I-04
  scratch bytes. This is not a process RSS limit. A read can temporarily own
  both the byte vector and its shared copy. Other caps are 10000000 records,
  1000000 structures, 65534 bytes per record, 1024 reference edges, 1000000
  expanded children per side, 10000000 geometry vertices and 1000000000 work
  units. Exact numbers follow the I-04 default. JSON output is buffered separately.

## Host boundary

No network requests or implicit search roots. Compare, dump, import and formatting grant each explicitly
named file's parent as a separate trusted root, then use I-01 for the leaf.
Absolute native arguments use only their final component in artifact and
format rows. Keep host directory prefixes out of diagnostics, E.4 reports
and JSONL. The application reads each file once into an immutable snapshot for all I-03
passes. A trailing separator or final dot component is a usage error.
A length change detected during the read is a host error.

`FsHost::add_root` resolves trusted local directories at registration. Relative
link targets start at the containing physical directory. Absolute targets must
start at the canonical root on a component boundary. Resolve every hop before
the next component, rejecting root escapes, Git metadata and more than 40 hops.
All native hosts reserve ASCII case variants of `.git`. Windows reparse points
are links or fail closed. Directory listings expose
links and the .git entry without following them. Import enumeration applies its stricter snapshot rules. Range reads seek and cap the requested
span. Paths and file contents are per call, and the immutable root table can be
shared by concurrent readers.

This standard-library implementation assumes stable directories during access.
It cannot atomically guard against concurrent replacement of path components.
Use an isolated, read-only tree for untrusted concurrent writers. The native
host and command handlers are excluded on wasm32. Embedded clients supply I-01.
