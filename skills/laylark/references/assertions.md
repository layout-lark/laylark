# Checking design intent in Laylark 0.2

Register assertions in active cells. The checker evaluates an instance in the
context of a placed occurrence under a check top. Arguments are snapshots.
Finish drawing first for values computed by readback. Selector expressions
describe what to find at check time. Keep argument evaluation free of placement,
declarations and mutation of existing containers (`E3-6`, `E16-1`).

## Choose what to check

A `Selection` describes geometry, devices, pin access points or nets. Combine
like kinds by union (`|`), intersection (`&`) or difference (`-`). There is no
general cell-name selector. Declare a check in the cell whose placements it
should cover. For one placed instance use its transformed geometry or bound
the query spatially, taking care with overlapping siblings.

| Geometry selector | Contributions |
| --- | --- |
| `sel.own(layer, window=None)` | Only shapes directly owned here after cuts, including flattened copies |
| `sel.self(layer, window=None)` | This occurrence and its descendants |
| `sel.final(layer, window=None)` | Whole final layout, including parent, siblings and external geometry |
| `sel.region(geom)` | Snapshot of a local Box, Polygon or Region |
| `sel.net(name, layer=None, window=None)` | Geometry of electrical components carrying the mapped net in the final layout |

Windows on selectors are local `Box` or `Region` values. A geometry difference
cannot recover who drew overlapping material. Use a keepout scope for that.

- `sel.self_devices(cls=None, body=None, net=None)` filters subtree `device`
  annotations by class, body net and terminal net. Drawing a box alone
  creates no device.
- `sel.self_pins(name=None, layer=None, direction=None, use=None, own_only=False)`
  filters placed pin accesses. The name is the local pin name. `own_only=True`
  excludes child pins.
- `sel.self_nets(name=None)` returns distinct effective nets from area
  declarations in the subtree. Point-only pins contribute no area declaration.
- `sel.devices_in(geom_sel, mode="intersects")` and
  `sel.pins_in(geom_sel, mode="intersects")` select subtree objects by
  intersection or `mode="inside"` for containment. Point pins use point inclusion.
- `sel.region_of(obj_sel, layer=None)` converts device, pin or net selections
  to geometry. Omit the layer for devices. Pure-point pins contribute no area.
  `sel.fill_holes(geom_sel)` fills enclosed holes in geometry.

## Eleven assertions

The lines below are signatures, including overloads. The star starts
keyword-only arguments. A descriptive `name` identifies the statement for
reports and waivers. `expect` checks selection cardinality, independent of
violation count. Use it to catch an accidentally empty selection.

```text
assert_keepout(layer, region, scope, *, name=None)
assert_width(target, d, *, name=None, expect=None)
assert_width(layer, d, window=None, *, name=None, expect=None)
assert_space(target, d, *, name=None, expect=None)
assert_space(target_a, target_b, d, *, name=None, expect=None)
assert_space(layer, d, window=None, *, name=None, expect=None)
assert_enclosure(outer, inner, d, *, name=None, expect=None)
assert_area(target, min_area=None, max_area=None, *, window=None, name=None, expect=None)
assert_symmetric(target, axis, *, name=None, expect=None)
assert_inside_ring(devices, ring, *, name=None, expect=None)
assert_isolated(nets=None, *, name=None, expect=None)
assert_connected(target, *, name=None, expect=None)
assert_param_match(param_name, actual, expected, *, name=None, expect=None)
assert_param_match(device_name, param_name=None, *, target_netlist_dev=None, name=None, expect=None)
assert_count(selection, expect, *, name=None)
```

1. **Keepout** forbids material on a layer in a Box, Polygon or Region.
   Choose `"own"` for direct shapes, `"self"` for the subtree, `"outside"`
   for contributions from outside it or `"global"` for everything. At the
   root `"outside"` is empty. A violation requires positive-area overlap.
2. **Width** checks a geometry selection against positive `d`. A layer alone
   uses `sel.self`. With a window the layer shorthand examines final geometry
   without treating artificial clipping edges as real edges.
3. **Space** checks gaps and notches in one geometry selection or spacing
   between two geometry selections. Same layer shorthand as width. Use
   positive `d`. The two-selection form counts components on both sides.
4. **Enclosure** requires outer geometry around inner geometry with margin
   `d >= 0`. Either argument accepts a layer or geometry selection. A bare
   inner layer uses the subtree, a bare outer layer uses final geometry in
   the relevant neighbourhood. Count inner components.
5. **Area** checks hole-deducted connected-component area in µm² against
   `min_area` (`int` or `num >= 0`, default `None`) and/or `max_area` (`int` or
   `num > 0`, default `None`). Because Laylark has no IEEE-754 `float` or `inf`,
   `None` denotes an unbounded side; giving neither bound or `min_area > max_area`
   fails at registration (`E16-2`; `min_area=0, max_area=10` is also valid).
   When `target` is a bare `Layer` and `window=None`, it checks every complete
   connected component on `sel.final(layer)` intersecting `sel.self(layer)`—so a
   small subcell pad merged into parent routing is judged by its merged final
   area without false positives, while isolated small islands still fail and
   distant unrelated chip metal is ignored. With `window=W` on a bare `Layer`,
   it checks complete `sel.final(layer)` components intersecting `W` without
   window clipping. With an explicit geometry `Selection` (`window` forbidden,
   `E16-2`), it checks each connected component of that selection directly.
   Under opaque/unexpanded geometry `(R_lo, R_hi)`, monotone interval bounds
   prove satisfaction, confirm violations or degrade ambiguous components to
   `unchecked`. Count checked components.
6. **Symmetric** compares geometry to its exact reflection about local
   `("x", c)` (vertical) or `("y", c)` (horizontal). A bare layer selects
   the subtree. Count geometric components as for width.
7. **Inside ring** checks selected devices against the filled ring geometry.
   A bare ring layer uses the entire final layout. An explicit selection must
   preserve the complete loop. Count devices.
8. **Isolated** checks for foreign nets sharing electrical components with
   selected nets. Accepts a net name, sequence of names or net selection.
   `None` includes all effective subtree nets, even point attachments.
   Count distinct electrical components touched by the selection.
9. **Connected** takes a nonempty local net name (count attached components)
   or a pin selection (count access points). The selected pins must resolve
   to one effective net. Confirmed mixed nets abort that top with `E16-2`.
   Check `netmap` before moving geometry.
10. **Param match** compares exact values directly or compares a named
    `device` against a bound netlist device. Optionally specify a parameter
    key and a target device name or view. Count compared parameters.
11. **Count** requires an integer `expect`. Count components for geometry
    or members for device, pin and net selections.

## Connectivity

Assign the returned table to the implementation class's `connectivity`
attribute. The constructors do not register rules globally.

```text
connectivity(conductors, derive=None, connect=None, *, stop=None, pin_map=None)
connect(via, joins, to, *, stop=None, within=None)
```

List conductors, optional named derived layers (`derive_layer(name, expr)`)
and a sequence of connection rules. Table `stop` maps conductors to blockers
subtracted before finding islands. `pin_map` maps a pin layer to an eligible
conductor or list. On one layer, interior overlap or a shared edge of positive
length connects shapes. A corner touch alone does not.

For a connection rule, list one or more `joins` conductors and a single `to`
conductor, all declared. Restrict the via to the union of `within` layers,
then subtract the union of `stop` layers. Each resulting via component needs
interior overlap on the `to` side to join the conductors it overlaps.
Area pins attach by interior overlap. Pure points attach on closed boundaries
without bridging separate islands. Identical names alone never draw a wire.

When a `connectivity` table is configured and a cell places `net=` geometry or
a `pin` (rendered or `render_pin=False`) on a layer that is neither a positive
source layer of `conductors` nor mapped in `pin_map`, Laylark emits a
deduplicated non-blocking `warning:unmodeled-connectivity-layer` (pointing to
the earliest `(gen_idx, exec_seq)` declaration and summarizing affected nets
and pins, scoped to `--top` when given). This warning never causes an assertion
failure and never degrades checks to `unchecked`.

## Waivers

`waiver(reason, target=None, cls=None, params=None, region=None, path=None, max_hits=None)`
requires a nonempty reason and exactly one of `target` (named assertion) or
`cls` (class such as `"width"` or `"area"`). A class waiver requires `region` or `path`.
Only a class accepts `params` for comparable arguments (for `"area"`, keys
`target` as a layer, `min_area`, `max_area`, `window`, `expect`), never selectors.
Invalid declarations fail with `E16-4`.

Scope extends downward from the declaring occurrence, including itself.
Use `path` for a direct placement or array element and `region` for a local
area intersecting the violation. An isolated point touch cannot waive an
area or segment. A region cannot waive a location-free finding. Without
either restriction a target covers the whole subtree. Prefer a small
`max_hits` quota. Inspect suppressed, unused and overflow counts.
In [the pair](../examples/02_portable_diffpair.lyk) the local source strap
has one exception to a trunk preference. Its ordinary width check still runs.

## Build and replay

```sh
laylark build main.lyk --check --out-dir out
laylark assert out/layout.gds out/check-evidence.json --check-level full --fail-on violation,unchecked --out full.json
```

E.1 defines JSON encoding. Keep `layout.gds`, `structure-manifest.json`
(E.2, structure identities), `check-evidence.json` (E.3, non-GDS declarations
and replay evidence), `eval-report.json` (E.4.1, evaluation) and
`check-report.json` (E.4.2, checked build) together. Replay consumes the
matching GDS and evidence offline. A separate `--out` preserves the build report.

`--check-level 0` expands top geometry plus zero-cost helper chains. A
nonnegative integer k allows k ordinary child edges per path. `auto` (default)
chooses expansion automatically. All three evaluate top assertions only.
`full` expands all reachable occurrences and checks child statements too.
`check_flatten=True` affects geometry depth cost alone. Select a particular
logical root with `--top root:0`. Bound checker traversal and geometry cost on
`build --check`, `deliver --check` or `assert` with `--max-occurrences N`
(default `1000000`) and `--max-check-work N` (default `100000000`), overriding
`resource_limits` in `eval-config.json`. Exceeding a checker budget exits `2`
with a structured `resource_abort` diagnostic (`limit:geometry-work`,
`limit:geometry-vertices`, `limit:geometry-scratch`, `limit:number-size`,
`limit:occurrences`, `limit:check-memory`, `limit:netlist-*`) and `extra`
attribution (`resource`, `requested`, `limit`, `stage`, `logical_root_id`,
`assertion_class`, `assertion_name`, `instance_path`), retaining evaluation
outputs and writing any attached incomplete report.

Check `completed` and each top's `summary.state_counts`. Report `satisfied`,
`violation`, `unchecked` (insufficient evidence) and `waived` separately.
Also read `skipped_subcell_assertions` in the summary. Skipped statements
are outside the four counts. The pair gives 7 satisfied and 1 waived under
auto, 8 satisfied and 1 waived under full. The via bank goes from 1 to 13
satisfied because six occurrences each contribute two enclosure checks.

Exit 0 means the command completed under the selected policy. By default
findings alone do not fail it. `--fail-on` accepts `violation`, `unchecked`
or both comma-separated and returns 5 on a matching state. Exit 1 indicates
invalid input or a basic check error, 2 a resource abort, 3 unimplemented,
4 usage or host failure (including rejected offline evidence), 130 interruption.
A clean report covers declared intent only. Run official DRC and LVS for signoff.
