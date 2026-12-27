# W26 device coverage

This is the shared L5 kernel for W17 and W20. Web and embedded sessions
run it in Wasm and never connect to a local core. The native server serves
local CLI sessions. The `engine` module schedules private attempts and
publishes I-07 controls and LLDB frames. W09 performs style composition.
Worker messaging and local server transport belong to their respective hosts.

## Input and output

Use one `Raster` per layer, filter group, plane mask and half-open tile.
Bind the negotiated W16 grid with `Spec::with_grid`. Use `project` for
integer root dbu or `snap` on exact rational device coordinates after the
complete transform. Snap once in the global y-up grid. A projection outside
the checked integer range returns `Reduce`. Clip after snapping and request
the neighboring cells needed for the compositing halo.

* `Rect` represents one intact axis-aligned rectangle. It includes outlines,
  vertices and diagonals. Feed decomposed fills as `Triangle` or `FillRect`,
  and feed only exterior and hole edges as `Edge`. For sealed pages, W16
  retains complete polygon and stroked path contours under its scratch
  lease, including sides hidden by seam removal. For vector-only batches,
  cancel paired triangle sides in local dbu across all frame splits of each
  ordinal. Ear clipping preserves collinear perimeter vertices. Scan the
  projected boundary with even-odd cuts and discard collapsed spans. Only
  surviving directed edges contribute to border and vertex planes. A transformed whole
  rectangle can use a polygon and two explicit `Cross` diagonals. Classify
  whole rectangles over all W16 splits for the ordinal.
* Supply all contours together, before snapping. Use `Polygon` for exact
  integer device coordinates or `SubpixelPolygon` with a common denominator
  for fractional ones. Pair bridges before snapping so a thin protrusion
  keeps its two directed sides even if they snap to the same line. Fill uses even-odd
  parity, including both lobes of a bow tie. This is a display convention.
  Rings close implicitly. Collinear rings contribute nothing. Opposite
  identical segments cancel within that shape, including keyhole bridges.
  Resolve other seams upstream. Direct edges with the interior on the left
  after accounting for reflection. Self-intersecting outlines retain the
  supplied directions.
* `Text` and `Vertex` set the sample containing the snapped point. The
  compositor expands markers. Edge endpoints also contribute vertices.
  Optional cross planes are split by dominant axis, with horizontal ties.
* After `finish`, request `Tile::frame` for each selected plane in tag order.
  Empty planes yield `None`. W25 writes the I-06 header. Full planes have no
  payload, and runs must beat the tightly packed raw byte count. Stage the
  whole replacement privately and discard it on any error. Only the host
  commits a complete I-07 transaction, including a possible zero-frame clear.

## Bounds and reuse

The caller supplies a shared W16 `Budget` and a per-attempt work limit.
Keep inputs charged by the caller for their lifetimes. The tile holds a
scratch lease of `ceil(width * height / 8) * requested_planes` bytes.
The contiguous allocation is limited to the wasm32 signed addressable
length on both targets. Polygon scratch reserves 64 bytes per supplied
point for edges and cuts. W16 polygon fills reserve 96 scratch bytes
per contour or triangle side for grouping, projection and scan conversion.
Each frame owns a transfer lease for header and
payload. Run encoding also reserves a temporary payload. Copies made by
a host need their own leases.

Work covers initialization, primitives, sorts, scan conversion, touched
spans, stamp and preview scans, and encoding. `Raster::admit` tries increasing
integer factors of the supplied grid that preserve its covered box. Each
coarse sample ORs the underlying device coverage. Admission covers the tile
allocation. Later work, scratch or transfer pressure can still return
`Reduce`. Discard the attempt and retry with a smaller tile, a coarser grid
or fewer requested optional planes under the enclosing session budget.
Charge retries to the enclosing request. No partial paint can finish.

For `stamp`, supply an isolated, exact source, a certified conservative
footprint including all markers and strokes, and a translation by whole
device pixels with identical subpixel phase. Repaint if the source clips the
footprint, orientation changes or phase differs. A zoom `preview` requires
the mapped source grid to contain the entire destination. Each occupied
source cell expands to its outward-rounded image. This conserves the old
coverage only. Carry `Quality::Preview` alongside the actual step even when
the step is one. Schedule a fresh draw for the new grid.

## Pixel check

Run from `impl/` after `cargo xtask ci`.

```sh
node crates/laylark-raster/tests/compare.mjs
node crates/laylark-raster/tests/compare.mjs target/equality/wasm32-wasip1/laylark-raster/reference.bin
```

The read-only script paints independent unsplit reference canvases with
`viewer/styles/raster.js`, crops them to each tile, packs every expected bit,
and compares every header and payload byte. The Rust test also decodes and
re-encodes every emitted frame with W25. The JS primitive API supports
convex fills, boxes, strips and segments. The oracle builds a hole and a
keyhole from four boxes, a bow tie from two triangles, and point masks from
unit boxes. These checks cover plane production before styling.

**Diagonal tie.** Style format §8.4 describes exactly `w*k` pixels per
major-axis position. The JS convex test accepts both boundaries when a
center lies exactly on a sloped side. For the inward strip from (1,1) to
(6,6) at width one, column 2 covers both y=2 and y=3. The differential
asserts that observation separately and applies the same inclusive rule
without a tolerance.

At `M = 2^30` the JS floating-point test incorrectly includes pixel (0,0)
in the triangle [(-M,-M-1),(M,M+1),(-M,M)], while Rust keeps the exact result.

## Cooperative session

1. Create an `Engine` with one W16 budget. `open_json` takes W25 JSON values
   for the offer and viewport, a local offer and trusted verification results.
   Bound and parse controls at the transport boundary. Only trusted host code
   may supply usage, snapshot addresses and evidence.
2. Supply the complete visible occurrence list for the selected layer and
   group, including any halo. `Page::from_visit` accepts W16 page visits and
   preserves missing page addresses. A missing segment or companion during
   traversal requires recovery before the list is complete. Never substitute
   a partial list. Bind `Plan::content` to the immutable traversal snapshot,
   provenance, filter definition and display policy. Charge the borrowed list,
   graph, input buffers and source batches while in use.
3. Supply each page address with its root-dbu offset and composed
   `Orientation` (identity for `Page::from_visit`). A signed permutation
   acts on local dbu before translation and the single device snap.
   Normalize opposite rectangle corners after projection. Reflections
   reverse directed edge endpoints to keep material on the left.
   Coverage cache keys distinguish occurrences by matrix and offset.
   Regional vectors still transfer each structure-local page once.
   W16 page batches must contain all four kinds for the requested page and
   use the same grid and stamp. W26 checks ordinal membership and counts
   rectangles across splits. W25 pages with rectangles and text and no
   provenance can stream directly into the bitmap. Other pages use W16
   vector decoding with the same budget. For seams spanning pages, supply
   W16 page batches decoded with the adjoining pages as context. For other
   placement transforms provide resolved device contributions, including
   exact rings before snap. Isolated stamps require matching phase, view,
   footprint and a shared budget. Device and stamp inputs bypass tile reuse.
4. Call `start_json` with a private replacement intent. Set `expected` to
   null to allow fallback. The producer sends only the winning scope.
   `Run::advance` processes a manifest item, a page or device contribution,
   tile setup, tile encoding or commit. Each tick checks the key first.
   Return to the event loop between ticks. Choose a page decode limit, tile
   dimensions (1–512 samples per side) and total work appropriate to the
   host. A W16 page decode is synchronous within a tick. Its allowance is
   charged before entry. External blobs also pay for their byte lengths.
5. On `Missing`, restore the requested segment or page in the same immutable
   inventory and resume with the same key. A missing external blob terminates
   the attempt with `Need::Blob` and requires a fresh key after recovery.
   Between ticks, forward budget, view or cancel controls to the run. Dropping
   a run cancels staging. Drop it before calling `Engine::invalidate` with a
   new evaluation. Invalidation discards the cache and returns the W16
   capability and change notification.
6. Only `Ready` gives the host a `Publication`. Iterate `messages()` and
   stream each JSON envelope with its optional borrowed LLDB buffer. Keep
   the publication charged through transfer. The receiver uses
   `Engine::control` for transaction controls and pinned binary inputs.
   Reports and preview status go to the UI. Install only a complete received
   batch, keeping the old region until commit. Release GPU copies separately.

A regional vector request tries vectors afresh unless admission or negotiation
requires coverage. On pressure the engine drops eligible old-view or
offscreen cache entries, releases private staging, and uses configured
increasing steps that preserve the whole covered box. A page request stays
structure-local. A failed plan returns `Reduce` or the specific unsupported
condition. The previous publication remains caller-owned. The four-slot hot
cache and its four pending slots use fixed descriptors and leased planes.
Pending entries enter the cache only at commit. Reuse checks the exact
stamp, grid, box, mask, layer, group, step and ordered content digest.

For a pan or zoom, pass an explicit `Zoom` on a separate tile request.
The engine checks the scale and translation against both exact viewports.
Each destination tile must fit inside one mapped source tile of the same
revision, layer, group, style metrics and content. Otherwise request a
fresh render. A preview carries `preview: true` on its begin envelope and
requires a fresh request without the map, even at step one.

## Float usage

Core rasterization and coverage remain integer-exact. Floating-point types
(`f32`, `f64`) are used only in display-only helpers shared by Desktop and
Web/Wasm: `planner` (GDS `REAL8` decoding and conservative `TEXT` height
upper bounds) and `viewport_texts` (affine screen-overlay label queries).
