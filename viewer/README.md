# Laylark viewer

## 0.2 workbench

From the repository root run `laylark view MAIN.lyk --ui-dir viewer/ui` or
`laylark view --config eval-config.json --ui-dir viewer/ui`. Keep the UI
directory outside the design grants. The CLI can also discover an installed
`viewer/ui` beside its executable. Open the private launch URL once. The
session lives in that tab, and Shutdown stops the local process. A browser
refresh requires a fresh launch. Only the ordinary entry can be saved.
A stale base leaves the editor intact. For HTTP 409, cancel to keep the draft,
reload to discard it, or overwrite the displayed version. Overwrite requires
an editable entry and a fresh recorded base. A further disk change conflicts
again. HTTP 403 never enables writing.

For the standalone Worker site, publish these static resources on one origin.
No bundler, package installation, CDN or native service is used.

| URL | Content |
| --- | --- |
| / | viewer/ui/index.html |
| /assets/ | viewer/ui/ |
| /packages/runtime/ | the ES modules in packages/runtime/ |
| /assets/laylark_wasm.wasm | the release artifact of impl/bindings/laylark-wasm |

Use JavaScript, JSON and Wasm MIME types. Allow same-origin scripts, module
workers and Wasm compilation. Keep the runtime and Wasm at the same revision.
The artifact is a deployment input and is not checked into this subtree.
Open a single .lyk file, drop a folder, or choose a workspace containing
eval-config.json. Paths in the config must resolve inside the virtual files.
Edits stay in memory. Save downloads the active tab. A 15-second Worker
deadline protects the page. Edit again after a timeout to resubmit inputs.

### Workbench controls

The canvas uses the full height between its toolbar and status bar. Press
1–6 outside text fields to reveal a panel in its current dock. Drag a tab to
the other tab bar or use ⇆ on the active dock. Collapsing a sidebar leaves a
slim vertical expand rail along that outer edge; click it to re-expand or drag
a tab back onto it. Ctrl+B and Ctrl+Shift+B toggle the left and right docks.
Drag a divider, use its arrow keys or double-click to reset it.

| Key | Permanent panel |
| --- | --- |
| 1 | Library groups workspace, mounted roots, technology/display styles and external inputs. Single-clicking selects a file silently; double-click or click its open icon to switch to Source. |
| 2 | Source uses an offline CSP-safe CodeMirror 6 editor with Python/Laylark syntax highlighting, virtualized scrolling, Ctrl+F in-file search, inline Find-in-layout feedback, and a resizable, collapsible Problems list. Ctrl+E toggles editing. Ctrl+S saves or downloads. |
| 3 | Hierarchy contains the instance tree and a searchable cell index. The index opens the first concrete occurrence, including the first member of an array. |
| 4 | Layers provides resolved swatches, visibility, reversible S (solo), all on/off, style import and provenance. |
| 5 | Inspector lists mode-aware hits, structured element/geometry/parameter cards, source jumps, and replay verification. |
| 6 | Assertions runs E.4.2 offline checks with truthful per-state counts and finding navigation. |

The File menu provides Open File (Ctrl+O), Open Folder/Workspace and Built-in
Examples in Worker mode, a CLI-scope launch guide in Native mode, Save, Load
Display Styles, and Run Summary (Manifest / Evidence). The View menu organizes
Render Mode, Grid (Show Grid G and Grid Settings for independent `grid` and
`dbu` Dots/Lines display), Canvas Background (Light/Dark, decoupled from UI
Theme), UI Theme (Light/Dark/System), and Language.

The library reflects the authorized snapshot. Mount aliases, RO flags and
recorded digests come from the workspace. Native netlists and GDS are
metadata only. Change the native entry preset by reopening its config.
Import a local *.styles.json through Layers to change only the display.
The gallery supplies a case palette. No library is fetched automatically.

Left-click a shape. Drag with the left or middle button to pan. The canvas
keeps the default cursor. Right-drag at least four CSS pixels to zoom to a
dashed box. Right-click for up to five overlapping hits and More… for the
full Inspector list. Escape, outside click and scrolling dismiss the menu.
The floating canvas toolbar provides Fit (F), Zoom In/Out, Through/Level
picking (H), Grid toggle (G), Canvas Background toggle, and Findings (△).
Level includes local objects and direct child instances, and fast left
double-click on a cell descends in place. Use the wheel to zoom at the pointer,
X to descend in place, Shift+X to descend directly, and Shift+B to return. Use ?
for shortcuts.
Select one or more lines and choose Find in layout to highlight matched shapes
and placements with inline status feedback. Replay element verifies the
singleton interval when the recording provides a cold occurrence and default
provenance. Interactive connectivity is disabled.

Run check in Assertions to screen the displayed recording against design
intent. Choose a logical top and auto, full or an unsigned decimal depth.
Native default tops follow the service configuration. Worker checks with
an explicit level default to all tops. Skipped assertions, unvisited
instances and unexecuted statements remain separate. Pink contours mark
violations, dashed cyan contours mark waived units. Choose a finding to
focus its region and source. View → Render Mode and the status pill share
Auto, Vectors and Bitmap coverage. Auto and Vectors request vectors subject to
backend admission. Bitmap explicitly requests coverage; orthogonal rotated and
mirrored (D4) SREF/AREF placements are rasterized in both Native and Worker Wasm
modes. In Worker Wasm mode, scaled/non-orthogonal transforms or designs exceeding
coverage/control limits (256 pages or 64 KiB control payload) stay on vectors
with a localized notice whenever the deduplicated vector page plan still fits
within the 256-page / 64 KiB control limit; in Native `laylark serve`, scaled or
non-orthogonal transforms return Reduce for both vectors and bitmap. The status shows the actual
engine and committed output. Reduce indicates a resource limit, including a retry
with a smaller query page. Native coverage only supports submitted tops. Host
select/highlight box commands keep their ordered integer dbu semantics.

For an iframe use `?embed=1&origin=https%3A%2F%2Fhost.example` on the
Worker site. The host passes UTF-8 files through a bounded parent channel.
The canvas starts without sidebars. The triangle opens Offline assertions.
Select a logical top and depth, then Run check. Choose a geometric finding to
focus the region or press Escape to return to the canvas. The desktop triangle
still toggles finding visibility.
See [the host package](../packages/viewer/README.md) for messaging and units.
Deploy the same-origin assets with a restrictive CSP allowing module scripts,
Wasm compilation, workers, local fetch and blob icons. Permit only the
intended framing origin.

### Minimal mode and viewer controls

Press M or use View → Minimal Mode to expand the canvas without changing
dock selections. Start with `?minimal=1` or pass `--minimal` to the desktop
executable. Click an ancestor to return to that level. Quick Layers shares
the Layers panel's visibility settings. S isolates a style entry and a second
press restores the previous set. Escape closes Quick Layers first.

Desktop, native serve and standalone web expose the frozen
`window.laylarkViewer` v1 API. The embedded iframe keeps its host protocol.
Read `capabilities()`, `commands()` and `state()` for detached JSON snapshots.
Use `on('changed', callback)` to schedule a fresh read and call the returned
function to unsubscribe. The catalog marks optional fields with `?` and lists
enumerations as arrays. Commands marked `person` require interaction.

```js
const viewer = window.laylarkViewer;
const move = await viewer.run('set-view', { center: [500, 500], factor: 2 });
if (move.ok) {
  const image = await viewer.run('export-png');
  if (image.ok) console.log(image.result.bytes);
  else console.warn(image.reason, image.message);
}
```

Calls run in FIFO order. A successful view change has a complete display
for all visible layers. Export composites the layout and overlay at the
canvas backing resolution and returns PNG bytes as base64, up to 24 MiB
before base64 encoding. Comments are unavailable in this version.

- Coordinates use DBU with Y up. Boxes, including the optional export
  `crop`, are ordered `[x0, y0, x1, y1]`. Crops intersect the current viewport.
  `zoom` is CSS pixels per DBU. `factor` multiplies the current or fitted
  scale. Use one at a time. `padding` reserves a fraction on each edge
  between 0 inclusive and 0.5 exclusive.
- Use `set-layer` with a `layer` pair, a string like `"1/0"` or a numeric
  `entryIndex`. Specify one of `visible` and `solo`. A physical layer
  selects the first matching style entry, which may control several pairs.
  Use `list-styles` and pass the desired `name` to `set-style`.
- `set-setting` accepts `name` and `value`. Background is `light` or `dark`,
  UI theme also accepts `system`, language accepts `zh` or `en`, grid uses
  a boolean, and dimming accepts a boolean, `darken`, `grayscale` or `both`.
- `pick` with `select: false` leaves the selection unchanged. `find` searches
  the active source file and locates the first match in the layout.
  `run-assertions` takes a logical root ID and an optional level of `auto`,
  `full` or a nonnegative integer depth.

### Verification

Run `node --test viewer/tests/*.test.mjs` on Node 24. For the live integration
test set LAYLARK to the CLI executable and optionally TOA to a read-only
config and LAYLARK_WASM to the runtime artifact, then run
`node viewer/tests/live.mjs`. Only the generated temporary entry is saved.

For headless integration run `node viewer/tests/chrome.mjs` with Chrome,
test-only playwright-core on NODE_PATH, LAYLARK_CLI, LAYLARK_WASM and
optionally TOA. The test starts ephemeral loopback listeners and checks
native cold launches, Worker, overlays, iframe isolation and egress.
Set VIEWER_SITE to the absolute output directory of site/build.py to also
exercise the visible full check in zh/gallery.html. Set VIEWER_SHOTS to an existing external directory
for 1440×900 PNGs. Chrome tests use a test-only Playwright installation.

### Vendored CodeMirror 6 bundle

The offline source editor in `viewer/ui/render/codemirror.js` (with static CSP-safe
styles in `viewer/ui/workbench.css`) is pre-bundled from pinned MIT-licensed
CodeMirror 6 and Lezer packages. Full pinned versions and verbatim upstream
copyright/permission notices live in `viewer/THIRD_PARTY_NOTICES.txt`; the
reproducible build inputs and bundler script live under `viewer/scripts/codemirror/`
(`npm --prefix viewer/scripts/codemirror ci && node viewer/scripts/codemirror/build.mjs`).
