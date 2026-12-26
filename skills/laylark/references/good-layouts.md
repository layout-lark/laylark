# Analog and mixed-signal layout in Laylark 0.2

Start with the circuit's matching groups, external pins, current paths,
sensitive nodes and isolation requirements. Decide which are geometric
relations, which need electrical checks and which require process verification.
The [pair](../examples/02_portable_diffpair.lyk) uses fictional terminal
geometry. Replace its device implementation and design rules for real silicon.

## Draw the boundary between process and circuit

Expose only what a portable generator needs through an `@abstract` subclass
of `BaseTech`. Typical members include routing layers, pitch and clearance,
device methods, access pins and named anchors. Specify each anchor's meaning
and origin. Keep contact construction, implants, device recognition, connectivity
rules and pin rendering in the PDK. Publish any rules the parent needs for
shared wells or implants.

In the portable `@cell(tech=PairTech, ...)` obtain `t = tech()` and call
`t.finger()`. Place the returned structure and route to transformed pin
shapes or anchors. The pair's `pitch` sets centre separation and its source
anchor identifies the landing point. When changing implementations, check
that each anchor still lands inside the intended pin and that pitch leaves
the required gap. Revisit the example's fixed ring dimensions too.

## Preserve placement information

- Flatten a contact sub-pattern only inside a PDK device pcell when the
  device must own its geometry. Define the device's pins and anchors there.
  A flattened placement has no reference handle.
- Above the device keep SREFs for individual placements, routing helpers and
  top-level blocks. Use AREF for a regular lattice like the
  [via bank](../examples/03_multi_root/top/main.lyk). Use separate references
  when orientations or bindings differ. Index an array before reading pins.
- For a small passive bridge such as a via or guard ring, mark the generator
  `check_flatten=True`. This preserves GDS hierarchy and `sel.own` boundaries
  while letting a bounded check see through the helper at no depth cost.
  Replay at full depth to include its own assertions.
- When wrapping an external GDS macro (`gds_file(...)`) that already includes
  physical pin metal and labels, register wrapper terminals with
  `place(pin(...), render_pin=False)` so connectivity and `.pins` work without
  emitting duplicate shapes or text records.

## Grid discipline

Keep intermediate dimensions exact. Set a common origin before rounding.
For a symmetric pair on the vertical axis, round the half-spacing up once
with `dx = ceil(pitch / 2, GRID)` if pitch is a minimum. Place at `-dx` and
`dx`. Verify the resulting separation `2 * dx` if pitch must be exact.
Round lower edges down and upper edges up for coverage. Reverse those
directions for a shape that must fit inside a window. Use `round(x, GRID)`
only when either direction is acceptable.

A grid-aligned width divided by two can land on half a grid. Snap the edges
or choose an even number of grid steps for a centred route. Check label
positions, path endpoints and both array step vectors as well as origins.

Use `set_bbox` for the intended abutment box. Draw a required physical
`prBoundary` on its actual layer. Since shapes may protrude, check overhang
and clearance from the placed geometry before trusting adjacent boxes.

## Match the devices and their environment

1. Place one unit twice. For reflection about x = 0, mirror the second with
   `orient="MY"` and opposite x offset. Read the transformed `anchors` on
   each handle. Use `assert_symmetric` with `("x", 0)` on each sensitive
   layer. Narrow the selection only when asymmetry is intentional.
2. For common centroid, split equal devices into equal units. An ABBA row
   at equally spaced sites puts the two centroids together. A second BAAB
   row also balances row exposure. Compare the mean x and y of the actual
   unit centres for A and B. Keep dummy surroundings, orientation constraints,
   well edges and access environments consistent with the process.
3. Map each local terminal explicitly. In the pair both S pins map to TAIL,
   while inputs and outputs stay distinct. Route a real strap. Match lengths,
   layers, via counts and proximity to aggressors on the two signal paths.
   Check both selected source pins for connectivity and all nets for isolation.
   Mirror symmetry alone cannot prove these electrical properties.
4. Size the inner ring opening from the placed device envelope plus clearance.
   Preserve the complete loop for `assert_inside_ring`. Count selected devices
   to catch missing annotations. Use `assert_keepout` with `"outside"` in a
   child to protect it against parent routing, excluding deliberate access
   windows. Check ring taps and return routing separately.
5. Inspect at the parent level with [Viewer](tools.md#viewer-and-panel-mode).
   Compare device edges, pin overlap, guard closure and route symmetry one
   layer at a time. Verify actual matching, coupling and substrate behaviour
   with the appropriate extraction and signoff flow.

## Diagnose a surprising result

Run `laylark check --deep main.lyk` and look up the first code with
`laylark diag explain CODE`. For a workspace use `--config eval-config.json`.

| Symptom | First thing to check |
| --- | --- |
| Load works, generation fails | Missing structure name (E5-3), hidden tech member (E18-12) or wrong cell argument (E5-1) |
| Placement fails at a computed centre | Inspect both final edges and origin (E8-1), then post-cut vertices (E8-3) |
| Parent cut leaves child metal intact | A negative only cuts owned geometry. Move the cut to the owner. |
| Pin access missing | Verify `place(pin(...))`, reference placement and AREF indexing (E13-5) |
| Mixed nets (E16-2) | Inspect child pin names, selected accesses and each placement's net mapping |
| A disconnected strap looks right | Check conductor membership, overlap and via windows. Run full replay. |
| `warning:unmodeled-connectivity-layer` | Add the layer to `connectivity` `conductors` or `pin_map`, or omit `net=` on non-conductive marker shapes. |
| Subcell pad fails min-area alone | Use `assert_area(M1, min_area=...)` so parent routing merged on `sel.final(M1)` counts toward the connected component. |
| Duplicate pin metal/label on external GDS | Register wrapper pins with `place(pin(...), render_pin=False)` to skip `tech().render_pin(p)`. |
| Few checks despite many instances | Inspect skipped child statements, selection counts and [waiver hits](assertions.md#waivers). |
