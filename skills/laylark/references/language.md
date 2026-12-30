# Writing Laylark 0.2

Use [the strip](../SKILL.md#a-first-layout) for the smallest complete file.
The interpreter owns evaluation. There is no Python runtime, filesystem API,
network access or implicit process library.

## Modules and evaluation

- Each UTF-8 `.lyk` begins with `from __future__ import laylark_0_2`.
  Only comments, blank lines and an optional module docstring can precede it.
- Import explicit names at module level with `load("rel.lyk", "Unit")` or
  `load("@cells/via.lyk", make_via="via")`. Use literal POSIX paths relative
  to the importing file or to a slot on its root. Stay within the granted root.
  See [workspace configuration](tools.md#workspace-configuration).
- Modules execute on demand once per root ID and canonical relative path.
  Avoid cycles. All top-level values freeze recursively after load. Build fresh
  local containers for each call. Do not rebind a module name.
- A module exports the public names it defines or assigns directly. Imported
  bindings stay local. To re-export one, load to a private alias and assign a
  public name. Names starting with a leading underscore (`_helper`, `_CONST`)
  are module-private: they are never exported and cannot be imported via
  cross-file `load()` even within the same root (`E4-2`); any helper or
  constant intended to be shared across files must omit the leading `_`.
  Private path components are accessible within their root only.
- Load time can define constants, classes, functions and layers. Call cells
  and `gds_file` during generation. Never rebind `DBU`, `GRID` or `ABSTRACT`.
  Read `DBU` and `GRID` only during entry or cell evaluation.
- In `eval-config.json`, a root marked `"kind": "data"` enforces a pure-data
  guard: it allows exact constants, arithmetic (`150 * nm`, `num("1/3")`),
  strings, bytes and containers, while rejecting `@cell`/`@entry`/`def`,
  `class`, `while`, `lambda`, non-data exports and imports from non-data roots
  (`E4-10`). A root marked `"maturity": "placeholder"` identifies mock or stub
  cells and is rejected across the transitive load closure under `--production`
  or `"production": true` (`E4-10`, reporting the dependency chain).

## Numbers and runtime types

Distances use micrometres. `um`, `nm` and `mm` are exact `num` constants
worth 1, 1/1000 and 1000 respectively. Multiply units explicitly (`5 * nm`).
Integer literals are `int`. Decimal and exponent literals and division with
`/` give exact rational `num`. Keep `1` distinct from `1.0` in source.
`bool` is separate. The default number limit is 333 bits (`--max-number-bits`).

Only `int` promotes implicitly to `num`. Use `num(x)` for explicit promotion.
An integer slot such as `cols` rejects even `2.0` (`E2-2`). `int(x)` on an
integral `num` emits `warning:int-from-num`, and a fraction fails (`E2-3`).

| Operation on x | Direction |
| --- | --- |
| `floor`, `ceil` | Toward minus or plus infinity |
| `round` | Nearest, ties toward plus infinity, so `round(-1/2)` is 0 |
| `trunc` | Toward zero |
| `sqrt_floor`, `sqrt_ceil` | Lower or upper grid bound on the square root of a nonnegative value |

Each takes `f(x)` for an `int` or `f(x, grid)` for a `num` multiple of a
positive grid, even for `grid=1`. `fixed_num_str(x, digits)` emits 0 to 1000
decimal places with the same tie rule and no negative zero. Use it in labels.

`DBU` is the positive GDS database unit. `GRID` must be a positive integer
multiple of it. Arithmetic can go off grid. Placed coordinates, array origins
and steps must align in conservative mode. Round the final edges as described
in [grid discipline](good-layouts.md#grid-discipline).

Annotations are optional runtime checks. Use `x: T = expr`, typed parameters
and `-> T`. A bare `x: T` fails (`E1-5`). Single values allow unions such as
`Box | None`. Use `list[T]`, `dict[K, V]`, `set[T]` and `tuple[T, ...]` with
no unions in element slots. Mutable typed containers are invariant and check
mutations. Direct list/dict literals and comprehensions inherit tags from an
annotated binding or argument. Convert an existing value with `list[T](raw)`
or `dict[K, V](raw)`. Use `set[T](items)` explicitly.

## Process interfaces and generation

1. Declare an interface with `@abstract` on a `BaseTech` subclass. Put
   `metal: Layer = ABSTRACT` and similar attributes in it. Use `ABSTRACT`
   as the body of a required method. Class bodies allow a docstring, simple
   single-name assignments, methods and `pass`. Define classes at module level.
2. Implement the interface in a concrete subclass with `dbu`, `grid`, layer
   values, device methods and optional `connectivity`. In a process class use
   `@cell` or `@cell(name="...")` on methods taking `self`. Omit `tech=`.
   Keep ancestor parameter names, order, required/optional status and compatible
   types. Only append optional defaults. Incompatible overrides (`E3-13`) and
   interface mismatches (`E18-4`) report the offending parameter name, mismatch
   kind and expected versus actual signatures.
   Do not replace a method with an assignment of a standalone cell.
3. A module-level generator uses `@cell(tech=Interface, name="...")` or
   `tech=BaseTech` for process-independent work. `tech()` exposes the bound
   implementation through the declared interface. Hidden members fail
   (`E18-12`) and implementation-only arguments fail (`E3-8`). An annotation
   alone does not restrict member access.
4. Call a cell to obtain a `Structure`. Its body places and declares elements
   without returning an expression (`E5-2`). Pass data, shapes or structures.
   Functions, methods, placement handles, built-in type objects, selections and
   `sel` anywhere in the arguments fail (`E5-1`). `check_flatten=True` on
   a helper cell lets bounded checks expand it at zero depth cost.
5. Bind a concrete class with `@entry(tech=Demo, dbu=Demo.dbu, grid=Demo.grid)`.
   In the parameterless entry submit output roots with `place(structure)`.
   Do all drawing, transforms and arrays inside cells.

## Structure names

Provide a default name template or supply `name=` at the call (`E5-3`).
That keyword is reserved, so choose another parameter name. Encode a dimension
as `{name_num(length)}` or a layer as `{name_layer(metal)}` in the template.
For multiple arguments use `@cell(tech=BaseTech, name="via_{arg_hash()}")`.
The hash includes definition identity and bound arguments, including numeric
kinds and container tags. It excludes DBU and GRID. Calling `arg_hash()`
outside the decorator template fails (`E11-8`). If two different generated
structures collide (`E11-1`), check what the template leaves out.

## Geometry and placement

Construct `layer(L, D)` with integer layer and datatype. Ordinary values are
0 through 65535. Negative layer numbers are special non-output layers.
`L.neg` for a layer value L cuts that cell's own positive shapes on L.
It cannot trim a referenced child. Check cut vertices for grid alignment.

| Type | Constructor and use |
| --- | --- |
| `Box` | `box((x0, y0), (x1, y1))` exposes `x0`, `y0`, `x1`, `y1`, `center`, `width`, `height` |
| `Polygon` | `polygon(pts)` for a contour |
| `Path` | `path(pts, width, pathtype=0, bgnext=0, endext=0)` for a stroke |
| `Text` | `text(pos, string, *, height=None, angle=None, align=None, reflect=False)` for a GDS label |
| `Region` | `region()` for empty, `region(b)` for area, combine by union, intersection or difference |

`Shape` is the abstract parent of those five types. `RecordShape` is separate.
Domain type names are for annotations. Use lowercase constructors. Read
`Path.points` and `Polygon.points` as immutable tuples. Expect `bbox()` to
return `None` for empty geometry. `grow(dx, dy=None)` and `shrink(dx, dy=None)`
use rectangular offsets. A box stays a box. If it might vanish use
`region(b).shrink(d)` to allow an empty result instead of `E6-8`.

- `text(pos, string, *, height=None, angle=None, align=None, reflect=False)`
  accepts keyword-only styling options. Leaving all four at their defaults keeps
  `repr()` and the emitted GDS `TEXT` record byte-for-byte plain (no
  `PRESENTATION`, `STRANS`, `MAG` or `ANGLE` records). `height` is a positive
  `int` or `num` in µm (`<= 0` fails with `E6-3`; must be REAL8-exact, else
  `E6-6`) written as GDS `MAG`. `angle` is an `int` or `num` in degrees
  normalized modulo `360` (REAL8-exact, else `E6-6`) written as GDS `ANGLE`,
  with `0` normalized back to `None`. `reflect` (`bool`, default `False`) sets
  the GDS `STRANS` reflection bit (`0x8000`). `align` selects one of the nine
  anchor positions (`"tl"`, `"tc"`, `"tr"`, `"ml"`, `"mc"`, `"mr"`, `"bl"`,
  `"bc"`, `"br"`, else `E6-3`), mapped to GDS `PRESENTATION` bits `0x0000`,
  `0x0001`, `0x0002`, `0x0004`, `0x0005`, `0x0006`, `0x0008`, `0x0009`,
  `0x000a` (`(vertical << 2) | horizontal`, Font 0). `moved`, `oriented`,
  `to_local` and cell placements compose dihedral `reflect` and `angle`
  modulo `360` (normalizing `0` to `None`); a non-plain `Text` anchor with
  `height=None` placed under `mag != 1` synthesizes `height = 1 * mag`, while
  plain `Text` stays plain. `flatten=True` still omits child `TEXT` records.
- `place(shape, layer=L, x=0, y=0, orient="R0")` writes geometry. Add
  `net="TAIL"` to declare a net on positive conductor area. `region(L)` reads
  prior placements in this cell including children. Use `p.region(L)` to
  isolate a particular reference. Readback is a snapshot at that point.
- `p = place(unit, x=x, y=y, orient="MY")` returns a placement (SREF).
  Orientations are `R0`, `R90`, `R180`, `R270`, `MX`, `MXR90`, `MY`, `MYR90`.
  Use `p.pins["S"]` (a tuple), `p.anchors` and `p.bbox()` in parent coordinates.
- For AREF give all four keywords `cols`, `rows`, `col_step`, `row_step`.
  Counts are integers from 1 through 32767. Steps are parent-frame vectors.
  Access pins and anchors via an element `arr[col, row]` with zero-based indices.
- Only inside a device pcell, `place(s, x=x, y=y, orient="R0", flatten=True)`
  copies one level and returns `None`. Nested references remain references.
  Copied geometry is subject to local negatives and readback. Pins, labels
  generated for pins, anchors, net declarations and semantic bounds stay
  behind. No array options (`E8-10`) or external GDS (`E9-5`).
- `pin(name, layer=L, shape=b, label_pos=point)` creates an access point.
  Area must be a positive `Box`, `Polygon` or `Region`. Omit `shape` for a
  pure point with `label_pos`. Register via `place(p, *, render_pin=True)`.
  With the default `render_pin=True`, `tech().render_pin(p)` runs (BaseTech
  draws the area and label when supplied). Pass `place(p, render_pin=False)`
  when wrapping an external GDS macro that already carries physical pin metal
  and labels: it skips `tech().render_pin(p)` so no duplicate shapes or labels
  are written, while still registering logical pin metadata (`.pins`,
  `sel.self_pins`, direction/use checks, `netmap`, connectivity assertions, and
  `"rendered": false` in `check-evidence.json`). Passing a non-`bool` fails
  (`E2-2`); passing `render_pin` on a non-pin `place(...)` fails (`E3-8`).
  `anchor(name, target)` records any point or `Shape` without drawing.
- `set_bbox(b)` in a cell sets a positive semantic box rounded outward to
  GRID. Shapes may protrude. Later calls warn (`warning:bbox-redefined`)
  and replace it. Place a physical boundary such as `prBoundary` explicitly.
- `gds_file(path, root=...)` returns an external structure from a granted
  relative GDS path. Select the source structure with `root`, remap with
  `layers`, and disambiguate names with `rename` or `prefix`. Place by reference.

## Netlists and libraries

Declare logical inputs in `@entry(..., netlists=...)`. Call `netlist` only in
entry context (else `E14-4`). For a declared input named sch select
`sub = netlist("sch").subckts["pair"]`. Inspect `sub.ports`, `sub.devices`
and `sub.instances`. Pass a subcircuit or device view to a cell, never the root
view or a collection. Bind a root with `place(s, subckt=sub)`. Use `inst`,
`netmap` and `devmap` for child bindings and `device` for leaf annotations.
See [electrical checks](assertions.md#connectivity).

Standard libraries are separate mounted sources. Check their markers first.
The legacy 0.1 `pkg.lyk` files for both libraries fail 0.2 loading (`E1-1`).
Use a 0.2-compatible distribution including its dependencies before loading
names from `@geometry/pkg.lyk` or `@text/pkg.lyk`. Check these exports by library.

- `stdlib/geometry` — `cut_boxes`, `bbox_of`, `widen`, `legal_pad`, `add`,
  `put`, `shapes`, `moved`, `oriented`, `merged`, `region_of`, `bbox`, `place_rec`.
- `stdlib/text` — `list_fonts`, `glyph_region`, `text_region`, `measure_text`,
  `glyph_cell`, `text_cell`.

## Migration and diagnostics

| Avoid | Use in 0.2 |
| --- | --- |
| General imports, package declarations and versioned use calls | `load` and mounted roots |
| `float`, Python formatting directives | `num`, simple f-strings and `fixed_num_str` |
| `try`, `raise`, Python `assert`, `with`, `yield`, `async`, `global`, `nonlocal`, `del`, `:=`, slice assignment | Explicit control flow, `fail` and intent assertions |
| `gds`, `REQUIRED`, `BOUNDARY` | `layer`, `ABSTRACT`, `set_bbox` |
| Legacy short, open and same-net checks | `assert_isolated`, `assert_connected` with a name or pin selection |

Use `laylark diag list` and `laylark diag explain CODE`. E1 covers syntax,
E2 values and types, E3 evaluation and calls, E4 modules and assembly, E5
cells and entries, E6 geometry, E7 layers, E8 placement, E9 readback, E10 GDS
limits, E11 names, E12 external GDS, E13 nets and pins, E14 netlists, E15
connectivity and E16 assertions and waivers. Chapter 17 defines reports and
has no E17 code family in the registry. E18 covers process binding.
