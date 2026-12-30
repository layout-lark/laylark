# Laylark 0.2 tools

Run `laylark --version` and check the **language** version. The executable
can have a different package version. `laylark --help` lists commands and
`laylark COMMAND --help` shows options. Use the installed binary's help for
limits and flags when versions differ.

## Rust CLI

Use `laylark --json check --deep main.lyk` for machine-readable evaluation.
Parse JSON Lines on stdout, keep stderr for diagnostics and inspect exit status.
The language server uses its own stdio protocol. The calls below omit the
leading `laylark`. Uppercase words denote inputs to supply.

| Command | Purpose and useful options |
| --- | --- |
| `check FILE` | Load only. Add `--deep` to evaluate without publishing outputs, and `--production` to reject `"maturity": "placeholder"` roots across the load closure. Does not run the assertion checker (`--max-check-work` is rejected here; use `build --check`, `deliver --check` or `assert`). |
| `build FILE --out-dir DIR --check` | Generate GDS, manifest, evidence and reports. `-o FILE` or `--out FILE` selects a GDS path. Use fresh destinations (`--force` replaces). Accepts `--production` and `--spill-dir DIR` / `--no-spill` (automatic disk spill under `--max-memory`, default `256 MiB`). With `--check`, accepts `--check-level`, `--top`, `--fail-on`, `--max-occurrences N` and `--max-check-work N`. |
| `deliver [FILE] --out-dir DIR` | Build all standard outputs plus `delivery-manifest.public.json` and `delivery-manifest.private.json` with SHA-256 digests and OpenPDK public/private boundary checks. Accepts `--config FILE`, `--production`, repeatable `--public-root ID` and `--private-root ID`, `--spill-dir DIR` / `--no-spill`, and the `build` output/check flags (`--check`, `--check-level`, `--top`, `--fail-on`, `--max-occurrences N`, `--max-check-work N`, `--cache`, `--force`). |
| `assert GDS EVIDENCE --check-level full` | Offline replay. `--top root:0` selects one logical root; `--out FILE` saves the report (`--force` or `--overwrite` replaces an existing file); `--max-occurrences N` and `--max-check-work N` cap checker traversal and geometry work. |
| `render INPUT -o FILE` | Headless PNG or SVG export (overwrites directly). Accepts `.lyk`, `eval-config.json`, Workspace JSON, Route 1 (`--cell`/`--tech`) or `.gds` (`--cell NAME`). Supports `--width`/`--height`/`--scale`, `--bbox`, `--styles`, `--preset stipple\|translucent`, `--theme dark\|light\|print`, `--layers`/`--hide-layers`, `--depth`, `--compression`, `--precision exact\|fine\|hd\|light\|minimal` (PNG only, default `exact`), and `--legend`/`--labels`/`--scale-bar`/`--grid`/`--axes`/`--annotate`. |
| `view FILE` | Launch local inspector and open a browser (`--no-open` prints URL only). Standalone `.gds`/`.gdsii`/`.gds2` also accepts `--workers N` and `--cache-dir DIR [--cache-max-mb N]`. |
| `serve FILE` | Same inspector without browser launch. Both accept `--port N` and `--ui-dir DIR`. |
| `import gds INPUT.gds --out DIR --level L1 --verify` | Generate and verify a private source package. Levels L0, L1 (default), L2. `--no-raw-layers` rejects unbound layers. |
| `import layer-names --workspace-root DIR --interface ./iface.lyk:Interface --impl ./tech.lyk:Demo --out FILE` | Probe a private layer mapping. Use `./` or `@slot/` module paths. Keep mappings and imported dimensions private. |
| `compare A.gds B.gds --mode record` | Compare records by structure (default), hierarchical geometry by layer/datatype (`geometry`) or expanded unique tops (`flat`). Exit 5 for different or uncompared. |
| `report show FILE` and `report diff A B` | Inspect a report or compare two. Differences return 5. Compare like check levels. |
| `fmt --check FILE` | Files default to check, exit 5 for pending edits. `--write` or `--in-place` rewrites. `--stdin` defaults to formatted output. |
| `diag list` and `diag explain CODE` | Find registered codes, status, sections and suggested action. Include `explain` before the code. |
| `gds dump FILE` | Inspect record order, offsets, lengths and hex payloads. Limit with `--max-records N` or `--max-memory BYTES`. |
| `conformance run SUITE --role full` | Suite directory or JSON manifest. Roles are `interpreter`, `checker` or `full`. Check unsupported counts too. |
| `lsp --workspace ABSOLUTE_DIR` | JSON-RPC over stdio. Workspace is optional. Extend it with repeated `--allow-root ABSOLUTE_DIR`. |

`netlist` is listed as a reserved CLI subcommand and is not yet implemented. The language
[netlist view](language.md#netlists-and-libraries) works independently.
See [build and replay](assertions.md#build-and-replay) for exit codes,
`--check-level`, `--fail-on` and the files to retain.

## Workspace configuration

For check, build, deliver, render, view and serve, substitute `--config eval-config.json`
for the input file. In [03_multi_root](../examples/03_multi_root/eval-config.json)
the label in `@cells/` is a caller-local slot. Its target is the root ID
`library`. That root points at the physical directory `cells`.

```json
{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "design": {"path": "top", "mounts": {"cells": "library"}},
    "library": {"path": "cells"}
  },
  "entry_root": "design",
  "entry_file": "main.lyk",
  "entry_name": "main"
}
```

From the directory containing this file run

```sh
laylark check --deep --config eval-config.json
laylark build --config eval-config.json --check --out-dir out
laylark assert out/layout.gds out/check-evidence.json --check-level full
```

- Use the E.5 schema and version strings above. Every root requires a `path`
  to a directory. Relative paths start beside the config. Root IDs and slot
  names match `[A-Za-z0-9_][A-Za-z0-9_-]*`. No duplicate keys.
- Each root also accepts a display `label`, `mounts` mapping slots to declared
  root IDs, ordered `gds_names` rows with `pattern` and `template` for
  module-level cell default names, and OpenPDK role/boundary fields:
  - `"kind"`: `"module"` (default) or `"data"` (pure-data `.lyk` guard allowing
    exact constants, arithmetic and containers while rejecting `def`/`@cell`/`@entry`,
    `class`, `while`, `lambda`, non-data exports, imports from non-data roots,
    selecting the root as `entry_root`/`single_cell`/`tech`, or redirecting its
    imports to module roots via `load_overrides`, all with `E4-10`).
  - `"maturity"`: `"release"` (default) or `"placeholder"` (recorded in
    `source_inputs.roots` and delivery manifests; rejected across the transitive
    load closure with `E4-10` and the dependency chain when top-level
    `"production": true` or CLI `--production` is set).
  - `"visibility"`: `"public"` (default) or `"private"` (default partition for
    `laylark deliver`, overridable per run with `--public-root ID` and
    `--private-root ID`).
  - `"allow_overrides"`: `"all"` (default), `"slots"` (allows `load_overrides`
    on this `caller_root` only for declared `@slot/...` paths) or `"none"`
    (forbids all `load_overrides` on this `caller_root`), enforced at preflight
    (`E4-10`). Under `laylark deliver`, every effective public root also
    enforces `@slot`-only overrides unless `"allow_overrides": "all"` is
    explicitly set in `eval-config.json`.
  Exact `gds_names` matches precede wildcards. Mounts are local and
  non-transitive. Omitted mounts mean no slots.
- Select `entry_root` and a canonical `entry_file` relative to it. Use
  `entry_name` to disambiguate entries. The source entry binds the process.
  Alternatively use `single_cell` alone with `root`, `file`, `cell`, a `tech`
  object containing `root`, `file`, `class`, plus `dbu` and `grid`. Optional
  `pos_args` is an array and `args` an object.
- Optional `load_overrides` rows redirect one symbol one hop. Use `caller_root`,
  optional `caller_file`, `from_path`, `from_symbol`, `to_root`, `to_path` and
  `to_symbol`. File rules win over root rules.
- `netlist_map` replaces a declared logical input as a whole. Each value needs
  `path` and can specify `format`, `section`, `roots` and `md5`. Other options
  include `production` (`bool`, default `false`), `gds_search_paths`,
  `check_tops`, `check_level`, `mode` (default `conservative`), `lenient` and
  `resource_limits` (`steps`, `depth`, `max_vertices`, `rational_bits`,
  `memory_bytes`, `max_occurrences` and `max_check_work`).
- `laylark deliver --config eval-config.json --out-dir DIR` writes two
  SHA-256 manifests alongside the build outputs:
  `delivery-manifest.public.json` (`schema: "laylark.delivery_manifest.public"`,
  listing `public_roots`, `public_files`, `outputs` digests and a leak-free
  `private_boundary_summary` with counts plus `private_closure_sha256` rolled up
  over private files and normalized overrides) and
  `delivery-manifest.private.json` (`schema: "laylark.delivery_manifest.private"`,
  listing `private_roots`, `private_files` including `gds_search:N` /
  `netlist_search:N`, and `load_overrides` with `target_sha256` and `active`
  bound to real resolved import edges, redacting any host absolute paths).
- CLI path grants start at the working directory. For a quick assembly try
  `laylark check --deep top/main.lyk --mount cells=cells`. Other evaluation
  options include `--workspace-root DIR`, `--entry NAME`, `--gds-path DIR`,
  `--map-netlist NAME=FILE`, `--production`, `--max-steps N`, `--max-depth N`,
  `--max-vertices N`, `--max-number-bits N`, `--max-memory BYTES` (default `256 MiB` with automatic spill during `build`/`deliver`), `--spill-dir DIR` and `--no-spill`.
  Checker budgets `--max-occurrences N` (default `1000000`) and
  `--max-check-work N` (default `500000000`) override `resource_limits` on
  `laylark build --check`, `laylark deliver --check` and `laylark assert` only
  (passing `--max-check-work` to `laylark check` or to `build`/`deliver` without
  `--check` exits `4`).
  For a single generator run this from the directory containing
  [the resistor](../examples/01_hello_resistor.lyk) with a fresh destination.

```sh
laylark build --cell 01_hello_resistor.lyk:resistor --tech 01_hello_resistor.lyk:Demo --dbu 1nm --grid 5nm --args '[6]' --out-dir single
```

For `E4-10` inspect the config pointer, roots and mount targets before editing
source. For `E4-9` inspect the caller's slot. For `E4-1` check paths and for
`E4-2` check export and privacy.

## Headless rendering (`laylark render`)

Use `laylark render` for an automated **edit → check/build → render → visual inspect → fix** loop without a browser, Node or Python runtime.

```sh
laylark --json render main.lyk --annotate -o overview.png
laylark render eval-config.json --layers m1,via1,m2 --theme light -o wiring.svg
laylark render layout.gds --cell TOP --bbox -2,0,14,10 --scale 100 --annotate -o detail.png
```

- **Format & overwrite**: inferred from `.png`/`.svg` or forced with `--format png|svg`. Overwrites `-o FILE` atomically by default. PNG compression takes `--compression none|fast|default|best|0..9` (default `default`).
- **Styles**: follows Viewer discovery (`--styles FILE` → workspace `laylark.styles.json` → bound PDK `tool_config["viewer"]` → built-in `--preset stipple|translucent`, default `stipple` on `--theme dark|light|print`).
- **Framing & filtering**: default width `1600` with `5%` `--pad`. Narrow views with `--bbox X0,Y0,X1,Y1` (µm) or `--bbox-dbu`, `--layers` / `--hide-layers`, and `--depth N|all` (`0` draws local shapes and child cell frames).
- **Overlays & JSON metadata**: `--legend`, `--labels`, `--scale-bar`, `--grid`, `--axes` are off by default (`--annotate` enables all except `--grid`). Pass `--json` before `render` to receive `width`, `plot_width`, `height`, `bbox_um`, `bbox_dbu`, `scale_px_per_um` and visible layer colors for exact follow-up `--bbox` crops.
- **Large GDS**: PNG uses the parallel V2 RGBA rasterizer (`--workers N`, `--max-pixels` default 67,108,864) with strict exact pixel coverage by default (`--precision exact`). For multi-gigabyte full-chip previews, opt into `--precision fine|hd|light|minimal` (matching Viewer precision tiers; PNG without `--depth` only). `--annotate` and `--labels` use bounded viewport text queries on V2 PNG so chip-scale exports never trip the SVG shape cap. SVG preserves `<defs>`/`<use>` hierarchy with `--max-shapes` default 250,000; pass `--bbox`, `--depth` or use PNG for very dense chips.

## Viewer and panel mode

**Choose the right interactive surface.** For medium-to-large `.lyk` workspaces
or large GDS files, **prefer the native desktop `laylark-viewer` paired with
its `Connect to Agent` local bridge (`laylark-viewer --agent-exec`)** instead
of pushing heavy layouts into a resource-constrained embedded sidebar Web/Wasm
panel. Desktop `laylark-viewer` provides streaming multi-engine rendering
(`auto`, `vectors` and exact RGBA `coverage`), 4K HiDPI single-canvas
compositing, disk index caching, interactive **Pick Layers** (`Shift+Right-click`
or `View → Pick Layers`) and direct GDS loading. Reserve `--panel-push` browser
panels for small `.lyk` previews when the desktop app is unavailable.

**Desktop launch & `Connect to Agent` (`--agent-exec`, recommended).** Check
`laylark-viewer --version`. Open a `.lyk` source, GDS, folder, `eval-config.json`
or workspace envelope (`laylark-viewer --minimal --entry main main.lyk` opens
minimal chrome; omit `--entry` for raw GDS). The local Agent bridge is **off by
default** (zero listening ports) until enabled by the user:

1. In `laylark-viewer`, open **`File → Connect to Agent…`** (`文件 → 连接 Agent…`,
   or click the **`Agent`** status-bar pill) and click **`Start Bridge`**
   (`开启桥接`). It binds IPv4 loopback `127.0.0.1:<PORT>` with a random key
   (`8..128` ASCII letters, digits, `_` or `-`; rotatable or stoppable anytime).
2. **Close the `"Connect to Agent"` modal dialog after copying the port/key**
   (or `Copy Instructions for Agent`). While any modal dialog is open, `state`
   and `commands` still work, but control commands fail with
   `{"ok":false,"reason":"busy","error":"Viewer is busy"}`.
3. Drive the live desktop session from the CLI (pass `--key K` or set
   `LAYLARK_AGENT_KEY`; `--timeout SEC` accepts `1..120`, default `30`; `--out FILE`
   is accepted **only** with `export-png`):

```text
laylark-viewer --agent-exec --port P [--key K] [--out FILE] [--timeout SEC] COMMAND [--arg KEY=VALUE] [--json KEY=JSON]
```

```sh
export LAYLARK_AGENT_KEY='<KEY>'
laylark-viewer --agent-exec --port P health
laylark-viewer --agent-exec --port P state
laylark-viewer --agent-exec --port P list-layers
laylark-viewer --agent-exec --port P fit
laylark-viewer --agent-exec --port P set-view --json bounds='[0,0,20000,12000]' --json padding=0.08
laylark-viewer --agent-exec --port P set-view --json center='[10000,6000]' --json factor=2
laylark-viewer --agent-exec --port P focus --arg cell=TOP --json padding=0.1
laylark-viewer --agent-exec --port P set-render-mode --arg mode=coverage
laylark-viewer --agent-exec --port P pick-layers --json x=10000 --json y=6000
laylark-viewer --agent-exec --port P set-layer --arg layer=1/0 --json solo=true
laylark-viewer --agent-exec --port P all-layers-on
laylark-viewer --agent-exec --port P export-png --out view.png
```

Read `view.dbuUm` and `view.bounds` from `state` first: all Agent API coordinates
and boxes are in **DBU** (Y up). Use `--arg` for strings (`mode=coverage`,
`cell=TOP`, `layer=1/0`) and `--json` for numbers, booleans, arrays or `null`.
Raw loopback HTTP is also available with header `Authorization: Bearer <KEY>` on
`GET /agent/health` and `POST /agent/exec` (`{"command":"state","args":{}}`).

**Loopback inspector.** `laylark serve main.lyk` prints a private loopback URL.
Keep the process running. `laylark view main.lyk` also opens the browser.
Use `--config eval-config.json` for multiple roots. If the executable lacks
adjacent UI assets, pass `--ui-dir viewer/ui` from a matching checkout. Source
workspaces support offline checks. Opening a standalone `.gds`, `.gdsii` or
`.gds2` is read-only and accepts `--workers N` and `--cache-dir DIR [--cache-max-mb N]`.

**Ephemeral panel (small source designs).** Each invocation binds IPv4 loopback
for one job in a Wasm-capable browser panel. Push accepts local `.lyk` source,
a workspace directory, `eval-config.json` or local envelope (for standalone GDS
or large designs, use Desktop `laylark-viewer` or `laylark view`/`serve`).

```text
laylark-viewer --panel-push [--port P] [--key K] [--no-browser] [--allow DIR] [--entry NAME] [--cell NAME] INPUT
laylark-viewer --panel-exec --port P [--key K] [--out FILE] COMMAND [--arg KEY=VALUE] [--json KEY=JSON]
laylark-viewer --panel-pull --port P [--key K] [--out FILE] [--force] [--keep]
```

1. Push with `--no-browser` and open the printed URL immediately in the
   intended panel. Repeat `--allow DIR` for required external roots. The push
   waits up to 60 seconds for presentation and offline storage. Keep the tab
   open after the process exits. Keep its URL and key private.
2. Reuse the port. Exec and pull accept `LAYLARK_PANEL_KEY` in place of
   `--key`. They wait 15 seconds by default. Set `--timeout SEC` if needed.
   Start with `state` and `commands`. Use `--arg` for strings and `--json`
   for typed values, for example `set-view --json factor=1.25`.
   For a PNG put `--out shot.png` before `export-png`.
3. Pull retrieves pending comment files when available. `--keep` retains
   pending status. An empty queue can succeed without creating a file.

## Frozen v1 Agent API

Where exposed, `window.laylarkViewer` is frozen. Check `version === 1`.
`capabilities()` returns `version`, `shell`, `minimalLocked`, `comments`
and `exports` (PNG). `commands()` returns rows with `id`, `label`, `args`,
`keys`, `agent`, `check`, `checked` and `enabled`. Discover extensions live.
Await `run(id, args)` in order. Results are `{ok:true,result}` or
`{ok:false,reason,message}`. Check for dialogs or a busy viewer before retrying.
`on("changed", fn)` returns an unsubscribe function. Notifications coalesce
and carry no payload. Reread `state()` for a fresh JSON snapshot.

- Top level includes `version`, `shell`, `minimal`, `busy`, `dialog`, `comments`,
  `problems`, `assertions`, `settings`, `layers`, `pickMode` and `render`
  (backend, requested mode, actual mode and `approximate`).
- `design` has `loaded`, `entryFile`, `entryName`, `entries`, `evalConfig`,
  `revision`, `readonly`. `hierarchy` has `roots`, `root`, `rootName`, `path`,
  `inPlace`, `maxDepth`. `view` includes bounds, dimensions, `dpr`, `dbuUm`
  and `gridUm`. `selected` is null or has `kind`, `node`, `cell`, `ordinal`,
  `root`, `path`, `box`, `layers`. Preserve string counters such as revision
  and ordinal. Coordinates below are DBU, boxes are `[x0,y0,x1,y1]`.

| Task | Command IDs and arguments |
| --- | --- |
| Read and check | `list-cells` (`query?`, `limit?` `1..10000`), `find` (`text`, `limit?`), `list-layers`, `list-styles`, `run-assertions` (`root?`, `level?` `0\|<k>\|"auto"\|"full"`) |
| View | `fit`, `zoom-in`, `zoom-out`, `set-view` (`center` xor `bounds`, `zoom` xor `factor`; `padding` `0..<0.5` requires `bounds`), `focus` (`cell` xor `box`, optional `padding`, `zoom` xor `factor`) |
| Navigate | `go-cell` (`name`, `inPlace?`), `descend` (`inPlace?`), `ascend` (`depth?`), `set-depth` (`depth` integer or `null`) |
| Pick and select | `pick` (`x`, `y`, `mode?` `"through"\|"level"`, `select?`), `pick-layers` (`x`, `y` — lists visible layers covering DBU point across vector and coverage modes), `select` (`box` xor `cell` xor `clear=true`), `clear-selection`, `set-pick-mode` (`mode` `"through"\|"level"`), `toggle-layer-pick` (toggles interactive Pick Layers tool; check key `layerPick`) |
| Layers | `set-layer` (`entryIndex` xor `layer` `"L/D"`/`[L,D]`, plus `visible` xor `solo`), `all-layers-on`, `all-layers-off`, `set-style` (`name`) |
| Display | `set-render-mode` (`mode` `"auto"\|"vectors"\|"coverage"`), `set-setting` (`name`, `value`), `toggle-grid`, `toggle-ruler`, `toggle-minimal` unless locked |
| Export | `export-png` (`crop?` `[x0,y0,x1,y1]` with `x0<x1, y0<y1` intersecting current viewport, `comments?`). Wait for RGBA center completion in `coverage` mode; `maxDepth > 0` requires `vectors` for visible layers. |

`open-file`, `save-file` and `export-gds` require a person. A command listed
in the catalog can still be disabled for the current shell or design.

## Layer styles

Import `*.styles.json` through Layers to change display only. In a checkout,
`viewer/styles/convert/virtuoso.py` takes `--drf FILE` (repeat in load order),
optional `--tech FILE` for .tf and `--layermap FILE` for .layermap, and
`-o FILE` for output. `viewer/styles/convert/lyp.py` takes a KLayout .lyp
and `-o FILE`. Use `--to-lyp` for reverse conversion. Keep process-specific
styles, source maps and reports within their permitted workspace.
