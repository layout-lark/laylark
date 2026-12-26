# I-10 Load without evaluating an entry

| | |
| --- | --- |
| Status | Laylark 0.2 |
| Provider | W15, `laylark-eval` |
| Consumers | W19 LSP, W24 import, W10 viewer, W17 WebAssembly |
| Related | [I-10a](I-10a-evaluation.md), [toolchain §7.3](../../docs/design/toolchain.md), [GDS import §5.3](../../docs/design/import-gds.md) |

## 1. Phase boundary

`load(host: &dyn Host, config: &Config) -> Result<Project, EvalError>` uses the
I-10a snapshot, module loader, budget, diagnostics and assembly preflight. Initialize
module bodies, including top-level calls, imports, defaults, decorator operands
and class finalization. Never select or invoke an entry, generate a cell,
assemble GDS or open a declared netlist. An entry may be absent or ambiguous.
A top-level error still fails the operation. For syntax-only work on invalid or
untrusted text use I-09 directly. Hosts determine the visible roots.

Use the [I-10a mounted roots](I-10a-evaluation.md#mounted-roots) and
`Config::entry_root` plus `Config::entry_file`. `Config::new(path)` mounts the
parent directory as `workspace`. The loader checks every root, mount and
redirect, including unused rows. It reads only reachable files. A load runs
in statement order. For each requested symbol the file-specific override
wins over the root-wide one. A match skips the original mount and file.
All distinct targets load in first-use order before export lookup.
A module cycle gives `E4-5`. Loading alone produces no E.4 report or I-06 record.

## 2. Project and source identity

`Project::sources()` lists canonicalized modules once in dependency completion
order, excluding the embedded prelude. `entry()` identifies the requested
module. Keep an index with its owning project. Each `LoadedSource` exposes
`path()`, `ast()`, `cst()`, `resolution()` and sorted `exports()`. Resolve syntax
IDs against the same source. `Project::export(index, name)` follows finalized
exports. `evaluation()` retains local root bindings, diagnostics, events,
and usage. All borrowed views expire with the project.

Use `(LoadedSource::root(), LoadedSource::file())` for logical identity.
`path()` is the host VPath used for navigation. Two names mounting the same
directory can share that path and still have independent classes.
`Value::same_class(other)` tests identity within a project. The method returns
false for non-class values and for classes from different evaluations.

## 3. Symbols and call signatures

`Project` is an immutable, shareable result. Keep it alive while browsing a
snapshot. The module index returned by `entry()` identifies the requested
file even if another file defines an entry function. Read its local names
through `project.evaluation().module.members()`. For a dependency, iterate
`sources()[i].exports()` and use `project.export(i, name)`. An unknown index
or name yields `None`. Only local public definitions and assignments are
exported. Imported names and private names stay local. Use the canonical source path for navigation and I-09 spans
for UTF-8 offsets. Recompute the project for a new host snapshot.

`Value::signature()` applies to user functions, saved methods, cells and
entries. `Signature` exposes the declaration name, `FunctionKind`, source
path, byte span and optional return annotation. Iterate `parameters()` in
declaration order. Each `ParameterView` includes the name, `ParameterKind`,
optional effective annotation spelling and borrowed evaluated default.
An absent default differs from a default whose value is Laylark `None`.
A saved bound method omits its receiver. Inspect the same source AST for
original type syntax and default expressions. Looking up a signature or
a default never invokes the function.

## 4. Classes, layer names and styles

Use `Value::class_name`, `class_location`, `is_abstract` and `attributes()`.
Walk the C3 order, visiting direct members in name order, hiding shadowed
declarations. An abstract slot retains its name and site with no value.
Use `members()` for concrete members only. Read styles through ordinary
value views. `as_layer()` preserves exact logical
numbers (`number() -> &Num`) and signed datatypes (`datatype() -> i32`). `as_layer_map()` distinguishes explicit drops
from missing source pairs.

`implementation.interface_layers(interface)` joins names against interface
members, including abstract slots. The two values may come from separate
projects. The result keeps all aliases. Use `Layer::physical()` for GDS pairs,
group by pair and let the layer-name table choose a spelling. A missing name,
non-layer or nonphysical layer cannot supply a physical alias. No private
implementation data is serialized by this API.
