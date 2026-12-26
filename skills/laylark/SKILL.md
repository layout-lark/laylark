---
name: laylark
description: Write, review and debug Laylark 0.2 .lyk analog and mixed-signal layouts and eval-config.json workspaces. Use for process interfaces, cell generators, GDSII output, OpenPDK delivery manifests (laylark deliver), headless PNG/SVG rendering (laylark render), design-intent assertions, connectivity and waivers, for laylark check, build, deliver, assert, render, fmt, diag, compare, import, view and serve, and for interactive inspection with Desktop Laylark Viewer (Connect to Agent / --agent-exec) or an agent browser panel.
compatibility: Reading and writing need no tools. Verification and headless rendering need the Rust laylark CLI reporting language 0.2. Interactive inspection uses the native laylark-viewer desktop app (including its opt-in Connect to Agent loopback bridge via --agent-exec) or Viewer UI assets in a browser/Wasm panel.
---

# Laylark 0.2

Laylark describes how to generate analog and mixed-signal layout. Its interpreter
evaluates a Python-like Starlark dialect deterministically, using exact rational
coordinates and declared inputs. You supply the placement, routing and design
intent. There is no automatic router or constraint solver. Use official DRC and
LVS tools for signoff, even when all Laylark assertions pass.

## A first layout

Save this complete file as `main.lyk`. The strip and its terminal use a
fictional process. Dimensions are in micrometres.

```python
from __future__ import laylark_0_2


class Demo(BaseTech):
    dbu = 1 * nm
    grid = 5 * nm
    metal = layer(1, 0)


@cell(tech=Demo, name="strip")
def strip() -> Structure:
    m = tech().metal
    body = box((0, 0), (4, 1))
    place(body, layer=m)
    place(pin("A", layer=m, shape=box((0, 0), (1, 1))))
    set_bbox(body)
    assert_width(m, 1, name="strip_width", expect=1)


@entry(tech=Demo, dbu=Demo.dbu, grid=Demo.grid)
def main():
    place(strip())
```

`strip()` generates a named structure. The entry submits that structure as
a GDS root. The width check expects one connected piece of metal.

## How to work

1. Read [the language guide](references/language.md) before writing code.
   Check `laylark --version` for the language version. In a matching checkout
   consult `docs/spec/laylark_builtins.pyi` for signatures and `docs/spec/` for
   semantics. The stub is for reading only.
2. Write the `.lyk` files. Start with the project's process interface, device
   pins and bounds. Use [layout patterns](references/good-layouts.md) for
   matching, routing and hierarchy. Name [assertions](references/assertions.md)
   after the intent they check.
3. Run `laylark check main.lyk` to load the module graph, then
   `laylark check --deep main.lyk` to exercise the entry without writing files.
   For multiple roots replace `main.lyk` with `--config eval-config.json`.
   Look up a diagnostic with `laylark diag explain E8-1`.
4. Run `laylark build main.lyk --check --out-dir out` in a fresh output
   directory (or `laylark deliver --config eval-config.json --check --out-dir out`
   when producing public/private SHA-256 delivery manifests; add `--production`
   on `check`, `build` or `deliver` to reject `"maturity": "placeholder"` roots).
   Keep the GDS, manifest, evidence and reports from one run together.
   Bound heavy assertion checks with `--max-occurrences N` or `--max-check-work N`
   (valid on `build --check`, `deliver --check` and `assert`, or in
   `eval-config.json` `resource_limits`; not accepted on `laylark check`).
5. Replay `laylark assert out/layout.gds out/check-evidence.json --check-level full`.
   Check completion and report satisfied, violation, unchecked and waived
   separately. The default build check can skip child assertions.
6. Run `laylark fmt --check main.lyk`. Use `laylark fmt --write main.lyk` to
   apply edits, inspect the diff and rerun the checks on the final source.
7. Visually inspect headlessly with `laylark render main.lyk --annotate -o out.png`
   (or `.svg`, `--theme light`, `--bbox X0,Y0,X1,Y1`, `--layers ...`, and
   `laylark --json render ...` for exact plot coordinates and layer colors).
   For interactive browsing—especially on medium-to-large `.lyk` designs or large
   GDS files—**prefer the native desktop `laylark-viewer` with `File → Connect to Agent…`
   (`文件 → 连接 Agent…`) enabled**, driving views, render modes, DBU layer picking
   and screenshots via `laylark-viewer --agent-exec` rather than pushing large
   layouts into a resource-constrained embedded sidebar Web/Wasm panel (remind the
   user to close the `"Connect to Agent"` dialog after copying the port/key so
   control commands are not blocked as `busy`). You can also launch
   `laylark view main.lyk`, `laylark serve main.lyk`, or use `--panel-push` for
   small source previews — see
   [Viewer and panel mode](references/tools.md#viewer-and-panel-mode).

## Rules that save time

- Put `from __future__ import laylark_0_2` in **every** module. Resolve imports
  with `load`. An `@cells/` slot needs a mount on the **calling root**.
- Use `int` for counts and layer numbers and `num` for distances. Even `2.0`
  is a `num`. Snap final coordinates and array steps with `round(x, GRID)`
  or a direction that preserves the required clearance.
- Top-level cells need `tech=`. Methods of a process class take `self` and omit
  `tech=`. Supply a structure name by template or at the call site (`E5-3`).
- Give every annotated binding a value. Use `ABSTRACT` for interface fields.
  Replace legacy `REQUIRED`, `gds` and `BOUNDARY` with `ABSTRACT`,
  `layer(L, D)` and `set_bbox(b)` respectively.
- `pin()` constructs a pin. `place(pin(...))` registers and renders it; use
  `place(pin(...), render_pin=False)` when wrapping external GDS macros that
  already contain physical pin metal and labels. An entry can submit structures only.
- Keep `flatten=True` inside PDK device pcells. Place by reference above them.
  Use `check_flatten=True` for inexpensive check expansion through a helper.

## Files

| File | Use it for |
| --- | --- |
| [Language](references/language.md) | Modules, numbers, cells, geometry, diagnostics |
| [Assertions](references/assertions.md) | Selection, connectivity, waivers and offline replay |
| [Tools](references/tools.md) | CLI, workspace schema, Viewer, panel and Agent API |
| [Good layouts](references/good-layouts.md) | Portable generators, grids, matching and review |
| [01_hello_resistor.lyk](examples/01_hello_resistor.lyk) | Two terminals and a centre anchor |
| [02_portable_diffpair.lyk](examples/02_portable_diffpair.lyk) | Mirrored devices, source strap, ring and scoped waiver |
| [03_multi_root/eval-config.json](examples/03_multi_root/eval-config.json) | Assembly of two roots |
| [03_multi_root/cells/via.lyk](examples/03_multi_root/cells/via.lyk) | Reusable via and enclosure checks |
| [03_multi_root/top/main.lyk](examples/03_multi_root/top/main.lyk) | Slot import and a 3 by 2 array |
