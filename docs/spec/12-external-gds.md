# Chapter 12 External GDS and Layer Maps

This chapter specifies the semantics and capability boundaries of referencing external GDS files in Laylark, path lookup and cache revalidation, override rules between configuration dictionaries and explicit keyword arguments, explicit per-layer mapping and the `layer_map` type, reporting obligations and known risks in the absence of `source_tech`, exact `dbu` scaling, single-file imports and reference integrity validation, and the principle of treating external GDS geometry as true physical masks. Supported GDS record types, fields, and binary encodings follow the support tables of Chapter 10 (Section 10.6) exclusively; this chapter introduces no separate GDS field rules.

## 12.1 External GDS Reference Semantics and Scope of Support

12.1.1 **External GDS References, Call-Phase Restrictions, and Capabilities of Imported Structures**: Source code calls the built-in function

```python
gds_file(path, *, config=None, root=None, rename=None, prefix=None, layers=None, dbu=None, md5=None)
```

with an external GDS file path and configuration to obtain an immutable `structure` value (representing the selected root structure together with its reachable child hierarchy). `path` is an ordinary required parameter passable positionally or by keyword and must be a `string` (passing a list or any other type reports `E2-2`); all remaining parameters follow `*` and are keyword-only. Thus `gds_file("adc.gds", layers=m)` and `gds_file(path="adc.gds", layers=m)` are equivalent, whereas `gds_file("adc.gds", m)` reports `E3-8`. Each call reads a single file (12.6.1). The returned structure can be placed (`place(s, ...)` emitting `SREF`/`AREF`, Chapter 8), queried for its bounding box (Chapter 8, Section 8.5), read back and used in readback-and-place (Chapter 9, 9.4.7, subject to pass-through reference and opaque-shape rules; external structures cannot be flattened via `flatten=True`, 9.4.4), and emitted as an output root via `place(s)` inside an entry (Chapter 5, 5.6.3); however, external GDS structures are immutable and **cannot** be clipped by negative layers of a caller cell (Chapter 8, 8.3.3).

**Calling `gds_file(...)` during module loading is forbidden**: importing external GDS requires the evaluation's output `dbu` (12.5.1)—the system constant `DBU` declared on the selected entry (Chapter 3, 3.1.9; Chapter 10, 10.2.6), which exists only during entry evaluation—and module loading must not depend on reading external files. Accordingly, `gds_file(...)` **may be called only during the entry execution phase** (inside the selected `@entry` body, an active `@cell`, or ordinary helper functions called by them during entry evaluation); calling `gds_file(...)` during the module loading phase (including module top-level statements, helper functions called at load time, and class load finalization) always reports basic error **`E3-7`** (module top-level code may freely construct configuration dictionaries such as `ADC_CFG = {...}` for later calls).

12.1.2 **Dynamically Formatted Paths and Read-Only Evaluation**: The `path` argument to `gds_file(...)` may be dynamically formatted from program parameters (e.g. `f"nmos/{tag}.gds"` when wrapping pre-generated encrypted PCell layouts). Evaluation is strictly read-only: if lookup under Section 12.2 fails to find the computed path, a basic error (`E12-1`) is reported immediately listing the computed path and searched locations, and the interpreter must never invoke an external program on the fly to generate that file.

12.1.3 **Supported GDS Records and Fields (Strict Reference to Chapter 10)**: When reading external GDS, supported GDSII record types, field domains, bitmasks, string byte encodings, normalized `REAL8` constraints, and default-field equivalences **are governed strictly by the support tables of Chapter 10, Section 10.6**—covering all records marked "Supported on both paths" or "Preserved verbatim via external reference only" in 10.6.2 (including the seven legacy records `STRCLASS`, `FORMAT`, `MASK`, `ENDMASKS`, `LIBDIRSIZE`, `SRFNAME`, `LIBSECUR`) together with the extensions of 10.6.3; encountering any record marked unsupported in 10.6.2, any non-default encoding rejected in 10.6.3 (multiple `XY` records per element or library-/structure-level properties), or a corrupted stream reports `E10-4` per Chapter 10, 10.4.4 (with other field overflows reporting `E10-1`–`E10-6` per Chapter 10). This chapter defines no separate GDS record or field rules.

12.1.4 **First-Read Snapshot Consistency Within an Evaluation**: If the same resolved physical external GDS file is referenced multiple times during a single evaluation, its raw file contents must be fixed to **the byte sequence read on its very first access in that evaluation**, with all subsequent references reusing that snapshot unaffected by concurrent external filesystem modifications.

## 12.2 Path Lookup and Cache Revalidation

12.2.1 **Lookup Order**: `path` in `gds_file(path, ...)` is a relative filename resolved in the following order, where the first matching file wins and any same-named files in later locations do not constitute an ambiguity:

1. First, relative to the directory containing **the `.lyk` file where this `gds_file(...)` call expression is written** (determined by the lexical file of the call expression, not the entry file and not where the path string originated);
2. If not found there, sequentially across the ordered GDS search directories supplied to the interpreter (Chapter 0, 0.4.1, item 5). Search paths may be passed directly to the interpreter or read from a path configuration file; CLI syntax and path-file format are defined by the interpreter.

Design and library modules across all mount roots follow this same lookup order; design source code neither needs nor is allowed to declare GDS search roots on `@entry`. For instance, if the entry file is `chip/main.lyk` and the `gds_file("macro.gds", ...)` call is written in `chip/blocks/adc.lyk`, lookup tries `chip/blocks/macro.gds` first. A library mount root can both bundle its own GDS files and reference third-party black-box IPs supplied by the user: when `adc.lyk` references `vendor_adc.gds`, lookup checks `adc.lyk`'s directory first (bounded by its owning mount root) and then searches the interpreter's configured search paths in order, reporting `E12-1` only if all candidates miss.

12.2.2 **Path Form and Containment Boundaries**: `path` must be a non-empty relative POSIX path (`/`-separated, forbidding absolute paths and drive-letter prefixes), and no path segment may be `.git`, otherwise `E12-1` is reported. Every candidate lookup location enforces a containment boundary: in step 1, the boundary is the **owning mount root** of the `.lyk` file containing the call (`roots[caller_root].path`, or the implicit workspace root in single-file execution, Chapter 4, 4.1.1); in step 2, the boundary of each search directory is that search directory itself. Any candidate target path that escapes its lookup boundary after canonicalization (including `..` segments and symlink resolution), or enters or traverses a `.git` segment, does not count as a match. For example, writing `"../common/macro.gds"` inside `blocks/adc.lyk` under mount root `chip/` checks `chip/common/macro.gds` in step 1; in step 2 that same relative path escapes each search directory and therefore cannot match there. If all candidates miss, `E12-1` is reported, listing the computed relative path, searched locations, and any locations skipped due to boundary escape.

12.2.3 **Cache Dependency and `md5`**: Whether an external GDS file is found inside the current mount root in step 1 or along interpreter search paths in step 2, the raw bytes of the actually resolved external GDS file enter the cache key of the cell reading it per Chapter 5, 5.4.2, item 5. To pin external file contents explicitly, supply `md5` at the call site (12.3.3). The evaluation report must record the actual resolved file location and the MD5 digest of its raw bytes for every external GDS reference (Chapter 17).

12.2.4 **Revalidating External GDS Caches Against Full Lookup Order**: Any implementation caching external GDS reads or `@cell` generation results across runs must not merely verify the content digest of a previously hit file—it **must re-evaluate the full lookup order of 12.2.1 on every run to determine which file wins**: for example, if a same-named file is newly added to the caller's directory or an earlier search directory before a second run, the winning file changes and a warm run must resolve the exact same file as a cold run, satisfying the cold-versus-warm equivalence requirement of Chapter 5, 5.4.2–5.4.3.

## 12.3 Configuration Dictionaries, Standalone Config Files, and Configuration Options

12.3.1 **Configuration Dictionaries and Importing Standalone Source Files**: Configuration for external GDS may be passed directly as keyword arguments to `gds_file(...)`, or organized as an ordinary Laylark **dictionary** (`dict`, indexed via `d["k"]`, Chapter 2, 2.4.3) in a standalone `.lyk` source file imported via `load(...)` and passed through `config=cfg`.

12.3.2 **Whole-Option Override of Configuration Dictionaries by Explicit Arguments**: When `gds_file(...)` receives both `config=cfg` and explicit keyword arguments, each option explicitly passed at the call site replaces the same-named entry in `cfg` in its entirety—dictionary-valued options likewise replace the whole table rather than merging—while omitted call-site options fall back to `cfg`, and passing `None` explicitly is identical to omission (since all option defaults in the signature are `None`). The original `config` dictionary is never mutated. For example, if `cfg` contains two `rename` entries and the call site passes `rename={"PAD": "IO_PAD"}`, only `PAD` is renamed in this call; passing `rename={}` clears all rename entries for this call. To extend an existing layer map with extra entries, use the layer-map union operator `|` (12.4.2). If `config` is not a `dict` or contains keys outside those listed in 12.3.3 (including `path` or `config` itself), basic error `E12-9` is reported.

12.3.3 **Complete Option Catalogue and Strict Processing Pipeline Order**: `gds_file(path, ...)` supports the following configuration options (in either `config` or keyword arguments):

| Option | Type and default | Normative semantics |
| --- | --- | --- |
| `root` | `string` (optional) | Selects the root structure by **original `STRNAME`**; when omitted, automatically selects the sole top-level structure (a structure unreferenced by any `SREF`/`AREF` in the file) if exactly `1` exists, reporting `E12-3` if `0` or $\ge 2$ top-level structures exist or if an explicit `root` is absent (verbatim external GDS round-tripping is an implementation conformance test requirement; see 12.5.2 and Chapter 19) |
| `rename` | `dict[string, string]` (optional, default empty) | Explicit map from original structure names to new structure names; reports `E12-9` if any key does not exist among reachable structures; complete new names are checked per Chapter 11, 11.2 (`E11-3`); if `rename` combined with `prefix` causes two reachable structures within the same call to collide in final name without being record-equivalent after layer mapping and `dbu` scaling, reports `E11-1` per Chapter 11, 11.3.2 |
| `prefix` | `string` (optional, default `""`) | Prefix prepended to all reachable structure names of this import (may be dynamically formatted); when non-empty, every reachable structure's complete new name is checked per Chapter 11, 11.2 (`E11-3`) |
| `layers` | `layer_map` value (`layer_map(d)`, `tech().layer_map`, or union `\|` result) or ordinary `dict` (optional, defaults to empty map) | Single explicit per-layer map shared across all element types (Section 12.4); defaults to empty map when omitted; missing entries for actually used source numbers report `E12-4` in conservative mode, while lenient mode implementations may automatically discard unmapped source numbers (0.4.3) |
| `dbu` | Positive exact rational, in μm (optional; non-positive values such as `0` report `E12-9`; non-numeric types report `E2-2`) | Declares the source GDS physical `dbu`: reports `E12-6` if its relative difference from (source `UNITS` second field exact value × $10^6$) exceeds $2^{-50}$, and otherwise sets the source `dbu` per 12.5.1 |
| `md5` | `string` (optional) | Expected MD5 digest: 32 hexadecimal digits (case-insensitive); computes MD5 over the raw bytes (12.1.4 first-read snapshot) of the file resolved by 12.2, reporting `E12-7` on mismatch and `E12-9` on malformed digest string; skipped when omitted |

**Strict pipeline order for external GDS processing and structure naming**: Every `gds_file(...)` call validates its arguments first and then executes the following five steps strictly in order:

0. **Argument validation (prior to file lookup)**: validate `gds_file` arguments and option schemas—option keys and value types/domains (`E12-9`, e.g. `dbu=0`, malformed `md5`, non-string `rename` keys/values), `layers` structure (`E12-5`), and top-level parameter types (`E2-2`, e.g. `dbu="1"` or non-string `path`); only after all pass does file lookup proceed per 12.2 (`E12-1`);
1. **File reading and front-end checks**: locate the file per 12.2 (`E12-1`), pin its first-read byte snapshot per 12.1.4, verify `md5` (`E12-7`), validate GDS stream format (`E10-4`), and check any declared `dbu=` (`E12-6`);
2. **Root selection and reachability**: select `root` by **original `STRNAME`** (`E12-3`) and trace the set of original structures reachable from `root` (reporting `E12-8` on missing target structures or reference cycles, 12.6.2);
3. **Per-structure-definition layer mapping and `dbu` scaling**: process each reachable structure definition once without flattening parent-child references or arrays (e.g. a child structure placed 100 times still has its definition mapped once). Apply layer mapping or discarding per 12.4.5 **exclusively to the five element types carrying source layer numbers (`BOUNDARY`, `PATH`, `TEXT`, `BOX`, `NODE`)** (discarded elements enter discard statistics only and skip subsequent scaling and output; `SREF` and `AREF` carry no source layer number and skip lookup); then perform exact `dbu` scaling per 12.5.1 across all surviving elements (including `SREF`/`AREF` `XY` coordinates, reporting `E10-7` if non-integer and `E10-1` on 32-bit overflow). Even if every shape inside a leaf structure is discarded, the structure is retained as an empty definition still referenced by its parents;
4. **`rename` and `prefix` rewriting**: apply `rename` to reachable original structure names first (reporting `E12-9` for unmatched keys), then prepend `prefix` to all reachable structure names, validate rewritten complete new names per Chapter 11, Section 11.2 (`E11-3`), and synchronously update `SNAME` on all `SREF`/`AREF` inside reachable structures; structures neither in `rename` nor given a non-empty `prefix` retain their original names;
5. **Global output structure-name merging**: merge the processed structures and their final candidate names into the global output namespace, applying same-name merging or conflict detection (`E11-1`/`E11-2`) on the post-mapping, post-renaming records per Chapter 11, 11.3.2.

Applying `prefix` or `rename` to external GDS means vendor-supplied black-box tables and signoff waivers keyed by original structure names will no longer match those original names—an explicit trade-off chosen by the user.

## 12.4 Explicit Per-Layer Mapping, the `layer_map` Type, and Known Risks

12.4.1 **Explicit Per-Layer Mapping (No Implicit Pass-Through)**: The `layers` map maps unsigned `(L, D)` numbers in external GDS (decoded unsigned in `0..65535` per Chapter 7, 7.1.3) either to Laylark layer values or to explicit discarding; omitting `layers` means an empty map. Every source `(L, D)` number actually used in the selected `root` and its reachable descendants must have an entry in the map—either mapping to a target layer or explicitly discarding elements on that number via `None` (e.g. `(99, 0): None`). Unused entries in the map have no effect. When an actually used source number has no entry:

- Conservative mode reports basic error `E12-4`;
- In lenient mode (Chapter 0, 0.4.3), an implementation may automatically discard elements on unmapped source numbers and record the discarded counts per source number in the evaluation report (Chapter 17).

Laylark provides no implicit pass-through of unmapped layers and defines no parameter such as `unmapped=`.

12.4.2 **The `layer_map` Type (Built-in Type Name `LayerMap`) and Union Operator `|`**: Layer maps share a unified read-only type `layer_map` (written `LayerMap` in type annotations, with `type(m)` equal to `"layer_map"`), representing a mapping from unsigned discrete-integer source GDS `(L, D)` pairs (`(int, int)`) to valid targets (12.4.3) or the explicit discard marker `None`. All three sources below produce `layer_map` values:

- **Hand-written maps**: `layer_map(d)` validates dictionary `d` per 12.4.3 and constructs a `layer_map` (reporting `E12-5` on invalid keys or targets);
- **PDK-provided map**: `tech().layer_map` is a standard member on `BaseTech` defaulting to the empty map and overridable by process implementations (Appendix I, I.3), read directly during evaluation (Chapter 7, Section 7.4; Chapter 18);
- **Union results**: `A | B` (below).

Observable semantics of `layer_map` values:

1. `type(m)` returns `"layer_map"`. Values are read-only and support no mutation (item assignment reports `E2-2`);
2. **Lookup**: `m[(L, D)]` returns the target `Layer` or `None` for that source pair, reporting `E2-7` if absent; `(L, D) in m` tests membership; `len(m)` returns the entry count; in Boolean contexts, an empty map is falsy and a non-empty map is truthy (matching `dict`);
3. **Iteration**: `for k in m` yields source `(int, int)` tuples in ascending key order (comparing `L` first, then `D`); `m.keys()`, `m.values()`, and `m.items()` return untagged lists of `(int, int)` keys, targets, and `((L, D), target)` 2-tuples in that same ascending order;
4. **Formatting**: `str(m)` and `repr(m)` are identical, formatted as `layer_map({k1: v1, ...})` with entries in ascending key order, keys as 2-tuples, and targets formatted per Chapter 7, 7.5.1 or as `None`, e.g. `layer_map({(91, 0): layer(91, 0), (99, 0): None})`. Layer values carry no origin attribute name and format solely by number (Chapter 7, 7.5.1). Because both keys and targets in `tech().layer_map` are GDS numbers of the bound process, code inspecting them varies with the bound implementation;
5. **Equality**: `==`/`!=` compare by content, testing equal when both maps have the same key set and equal targets for every key (layers compared by underlying `(L, D)`, Chapter 2, 2.5.3); never equal to values of other types; ordered comparisons report `E2-5`;
6. **Unhashable**: cannot serve as a dictionary key or set element (`E2-5`);
7. May be passed as an argument to `@cell` (Chapter 5, 5.2.2) or stored inside configuration dictionaries.

An ordinary `dict` may also be passed directly to `gds_file(..., layers=d)`, where it is validated per 12.4.3 and consulted by content while `d` itself remains a `dict`.

**Union operator `A | B`**: When at least one of the left or right operands is a `layer_map` and the other is either a `layer_map` or a hand-written `dict` conforming to 12.4.3, `A | B` produces a new `layer_map`, supporting both commutative and chained forms such as `tech().layer_map | {(199, 1): tech().blk_m1}`, `{(199, 1): tech().blk_m1} | tech().layer_map`, or `tech().layer_map | d1 | d2`. Union obeys two rules:

1. **Validity check**: if either operand is a hand-written `dict`, validate all of its keys and targets per 12.4.3 first (reporting `E12-5` on invalid keys, invalid targets, or negative layers);
2. **Same-key deduplication and conflict error**: for every `(L, D)` key present in both `A` and `B`, if both map to the **same target** (both `None`, or both `Layer` values with equal underlying `(L, D)` per Chapter 7, 7.3.3 `==`), merge them into one entry; if they map to **different targets** (two layers with distinct numbers, or one layer and one `None`), report basic error **`E12-5`**.

When both operands are ordinary `dict` values, `|` performs ordinary dictionary union (Chapter 2) yielding a `dict` without conflict checking; construct `layer_map(d)` first when conflict checking is desired.

12.4.3 **Map Keys and Valid Targets (Process-Independent)**: The argument to `layer_map(d)`, an ordinary dictionary passed as `layers`, and any hand-written dictionary participating in `|` all take the form `{(src_L, src_D): target, ...}`, to which `tech().layer_map` entries likewise conform. Every key must be a 2-tuple of discrete `int` values satisfying `0 <= src_L <= 65535` and `0 <= src_D <= 65535` (any `num` component reports `E12-5`), and every value must be one of the following valid targets (otherwise `E12-5`):

- Any Laylark ordinary layer value (a process layer or `layer(L, D)` with `0 <= L, D <= 65535`);
- Any non-output special layer value (`layer(L, D)` with `L <= -1, 0 <= D <= 65535`, including the released `(-1, 0)` and process-allocated blockage layers, Chapter 7, 7.1.2);
- `None` (explicitly discarding elements on that source pair).

Mapping an external layer to any negative layer (`D < 0`, such as `M1.neg`) is **strictly forbidden** and reports basic error `E12-5`. Consequently, external GDS can be imported using purely hand-written maps (targeting ordinary `layer(L, D)`, special layers, or `None`, Chapter 7, 7.1.6) without reading any process members, allowing such cells to declare `@cell(tech=BaseTech)` (Appendix I, I.1.4).

12.4.4 **A Single Map Shared Across All Element Types**: `(LAYER, DATATYPE)` on `BOUNDARY`/`PATH`, `(LAYER, TEXTTYPE)` on `TEXT`, `(LAYER, BOXTYPE)` on `BOX`, and `(LAYER, NODETYPE)` on `NODE` all look up their source pair `(L, D)` in the same `layers` map; the language defines no per-element-type layer maps, and mapped elements retain their original element types. For example, `layers={(91, 0): tech().m1}` maps both polygons and text on `(91, 0)` to M1; if text uses a different source pair `(L, D)`, it may be mapped or discarded separately in `layers`. Mapped elements retain their original GDS `props`, `ELFLAGS`, and `PLEX`; properties on discarded elements are discarded along with the element.

12.4.5 **Layer-Map Lookup and Reporting Decision Table**: Applied exclusively to **the five element types carrying source layer numbers** (`BOUNDARY`, `PATH`, `TEXT`, `BOX`, `NODE`; `SREF` and `AREF` carry no source layer number and skip this table, 12.3.3 step 3) across structures reachable from `root`, dispatching into four mutually exclusive cases:

| Case | Outcome | Reporting obligation (Chapter 17) |
| --- | --- | --- |
| `layers` contains `(L, D)` mapped to valid layer `L_dst` | Map to `L_dst` (retaining `props`/`ELFLAGS`/`PLEX`) | Counted in used-layer statistics for this import |
| `layers` contains `(L, D)` mapped to `None` | **Explicitly discard** the element (and its properties) without reporting `E12-4` | Counted in discarded-layer statistics (marked as explicit `None` discard with element count) |
| `layers` lacks `(L, D)`, conservative mode | Report basic error **`E12-4`** (listing external GDS file location, structure name, element type, and `(L, D)`) | Evaluation fails; no GDS emitted |
| `layers` lacks `(L, D)`, lenient mode (Chapter 0, 0.4.3) | Implementation may automatically discard the element (and its properties), or report `E12-4` as in conservative mode if unrelaxed | When discarded, recorded in lenient-mode relaxation log (marked as automatic discard with source pair and element count) |

12.4.6 **Absence of `source_tech` and Known Risk of Cross-Process Number Coincidence**: Laylark 0.2 **does not provide** a `source_tech` configuration option—a GDSII binary stream carries no embedded process identity against which a user declaration could be verified. Requiring explicit per-layer entries in conservative mode (12.4.1) catches most cross-process mistakes (for instance, reading a GDS from another process directly with `tech().layer_map` reports `E12-4` on any unmapped number). In addition, this specification establishes the following reporting obligation and risk disclosure:

- **Reporting obligation**: the evaluation report (Chapter 17) must list, for every external GDS reference, the resolved file location, raw-byte MD5 digest, root structure, mapped target for each `(L, D)`, and usage/discard statistics (distinguishing explicit `None` discards from lenient-mode automatic discards);
- **Known risk**: if an external GDS from a different process happens to use exclusively source `(L, D)` numbers that **all exist in the supplied map with different physical meanings**, mapping validation will pass without error. Verifying the true process origin of external GDS files rests with the user; pinning file contents with `md5` and reviewing the evaluation report are recommended to mitigate accidental misuse.

## 12.5 `dbu` Scaling and Library Units

12.5.1 **Exact `dbu` Scaling and Primary Error Code Assignment (Following Chapter 10, 10.2.5–10.2.6)**: The physical `dbu` of an external GDS is identified per Mode 3 of Chapter 10, 10.2.6: letting $u$ be the exact value of the source header `UNITS` second `REAL8` field multiplied by $10^6$ (in μm), take in order: an explicit `dbu=` declaration (whose relative difference from $u$ must not exceed $2^{-50}$, otherwise `E12-6`), the output `dbu` if its relative difference from $u$ does not exceed $2^{-50}$, or the rational number with smallest denominator in $[u(1 - 2^{-50}), u(1 + 2^{-50})]$. The scaling factor is $\text{dbu}_{\text{src}} / \text{dbu}_{\text{out}}$, and all scaled coordinates must be exact integers. This tolerance applies solely to physical-unit recognition, not record comparison. Three failure conditions carry distinct primary error codes:

- If `dbu` was explicitly given in configuration and differs from $u$ in relative terms by more than $2^{-50}$, the primary error code is **`E12-6`**;
- When the identified source `dbu` differs from the evaluation output library's effective physical `dbu`, per Mode 3 of Chapter 10, 10.2.6 all elements **surviving** layer mapping under 12.4.5 (not discarded, including `SREF`/`AREF`) have their native integer coordinates (`XY`), `WIDTH`, `BGNEXTN`, and `ENDEXTN` scaled by the exact rational ratio $\text{dbu}_{\text{src}} / \text{dbu}_{\text{out}}$:
  - If any surviving scaled value is not an exact integer, the primary error code is **`E10-7`** (any implicit rounding is strictly forbidden, and lenient mode does not relax this scaling, Chapter 0, 0.4.3);
  - If all surviving scaled values are exact integers but any value exceeds the 32-bit signed integer interval $[-2^{31}, 2^{31} - 1]$, the primary error code is **`E10-1`**.

Scaling checks `DBU` only: coordinates inside external GDS structures were not placed by the language, are not re-checked against `GRID` for off-grid vertices, and need only scale to exact `DBU` integers as above; the `SREF`/`AREF` placement referencing the external structure still checks its own origin and step vectors against `GRID` as usual (Chapter 8, 8.2.2). Bounding boxes of external structures round outward to `GRID` just like language-generated structures (Chapter 8, 8.5.1).

12.5.2 **External GDS Verbatim Round-Tripping and Library-Header Ownership in Mixed Outputs**:

- **External GDS verbatim round-tripping**: verbatim external GDS round-tripping is an implementation conformance test requirement in Chapter 19 (no longer an in-language `@entry` mode).
- **Mixed and ordinary `gds_file(...)` references**: whenever external GDS structures imported via `gds_file(...)` are combined with language-generated structures or multiple external GDS files into a single output library, the output GDS's sole library header (including `UNITS`, `HEADER`, `LIBNAME`, and optional headers) comes from the selected entry (Chapter 5, 5.6.2; Chapter 10, 10.2.1); legacy library-level header records from individual external GDS files (`FORMAT`/`MASK`/`ENDMASKS`/`LIBDIRSIZE`/`SRFNAME`/`LIBSECUR`) do not override the entry header, whereas structure-level `STRCLASS` is preserved verbatim alongside its corresponding external structure.

## 12.6 Single-File Reference and Reference Integrity

12.6.1 **One File per Reference**: Each `gds_file(...)` call reads a single GDS file; multi-file library concatenation in one call is not provided. A single GDS file may contain an arbitrary multi-level hierarchy of structures, and every child structure referenced from the selected root must be defined within that same file (otherwise `E12-8` is reported per 12.6.2). Two self-contained GDS files may be imported via two separate `gds_file(...)` calls, with any same-named reachable structures across the two imports merged or rejected per Chapter 11, 11.3.2.

12.6.2 **Reference Cycle and Missing-Target Validation**: Tracing `SREF` and `AREF` child references starting from the selected `root` across all reachable structures: if any reachable reference targets a structure name absent from the file, or if references form a cycle (including direct self-reference), basic error `E12-8` must be reported. Unreachable orphan structures in the external GDS file are not imported into the returned structure and do not trigger layer-map or missing-reference errors (though the entire file must still pass GDS stream-format validation under Chapter 10 `E10-4`).

## 12.7 True-Mask Semantics and Abstract Hard IPs

12.7.1 **Treated as True Physical Masks (for Elements and Target Layers with Physical Mask Semantics)**: For external shapes whose element type and mapped target layer carry physical mask semantics—namely `BOUNDARY` and `PATH` area shapes mapped onto ordinary layers (`0 <= L, D <= 65535`) (explicitly **excluding** `BOX` and `NODE`, which are pass-through only and excluded from negative layers, readback, and checking per Chapter 10, 10.3.3 and 10.3.6—with `BOX` still contributing to bounding boxes just like generated `box_rec`—as well as shapes mapped onto non-physical blockage special layers per Chapter 7, 7.1.2 and 12.7.2)—both the checker and readback treat them unconditionally as true physical masks. The language does not distinguish whether an external GDS represents full masks or an abstract view, and provides no "incomplete layers" configuration option.

12.7.2 **Normative Usage of Abstract Hard IPs and Notes on Known False Positives**: When importing an abstract-only hard IP (containing only pins and blockages), users must map blockage layers via `layers` (e.g. using the union syntax of 12.4.2, `layers = tech().layer_map | {(199, 1): tech().blk_m1}`, or a hand-written map) onto non-physical blockage special layers rather than real metal layers, and write assertions such as "routing must not overlap blockage layers"; interpreting assertion conclusions against an abstract view is the user's responsibility. Known false-positive scenarios on abstract hard IPs (such as multiple internally shorted power pins with the same name appearing open in an abstract view) are handled with ordinary check waivers per Chapter 16 and re-verified after swapping in the full macro prior to delivery. Because waivers do not bind to a macro version, replacing an external GDS file does not automatically invalidate old waivers: users should document the rationale on each waiver and review/prune obsolete waivers whenever swapping macros or preparing delivery; `md5` verifies only the file bytes read by `gds_file`.

Example: Storing a configuration dictionary in a standalone `.lyk` file loaded via `load`, overriding whole options with explicit keyword arguments, verifying `md5`, and layering a custom blockage entry onto `tech().layer_map` via `|` (`.lyk` extension, pure numbers and `d["k"]`; fictitious layer numbers and digest):

```python
# File: ip_cfg.lyk
from __future__ import laylark_0_2

# A hand-written map using only layer(...) is process-independent and can be built at module top level; text on (10, 5) is mapped separately
ADC_CFG = {
    "layers": {(10, 0): layer(10, 0), (11, 0): layer(11, 0), (10, 5): layer(10, 5), (99, 0): None},
    "rename": {"ADC_CORE": "adc_core", "PAD": "IO_PAD"},
}
```

```python
# File: chip_top.lyk
from __future__ import laylark_0_2

load("./ip_cfg.lyk", "ADC_CFG")
load("@cmos/iface.lyk", "StdCmos")

@cell(name="chip_top", tech=StdCmos)
def CHIP_TOP():
    # Looks for adc_core.gds in chip_top.lyk's directory first, then along the interpreter's search paths
    # Explicit rename replaces the entire rename table in ADC_CFG: only PAD becomes IO_PAD here, while ADC_CORE keeps its original name
    adc = gds_file("adc_core.gds", config=ADC_CFG, root="ADC_CORE",
                   rename={"PAD": "IO_PAD"}, md5="0123456789abcdef0123456789abcdef")
    place(adc, x=0, y=0)
    # Extend the PDK-provided layer map with one entry mapping source (199, 1) to a special blockage layer; polygons and text share this table
    macro_layers = tech().layer_map | {(199, 1): layer(-2, 0)}
    ip = gds_file("hard_macro.gds", root="HARD_MACRO", layers=macro_layers)
    place(ip, x=50, y=0)
    # gds_file("hard_macro.gds", macro_layers)   # error E3-8: parameters after path are keyword-only
```

## 12.8 Basic Errors in This Chapter

This chapter defines the following basic errors (uniformly numbered in Chapter 20):

- **E12-1 (Illegal external GDS path or missing file)**: `path` is not a non-empty relative POSIX path, contains a `.git` segment, or misses across all candidate locations under the lookup order of 12.2.1 (caller `.lyk` file's directory first, then interpreter search paths); candidates escaping their containment boundary or entering `.git` do not count as matches (12.1.2, 12.2.1, 12.2.2).
- **E12-2 ([Retired] formerly "Ambiguous multi-hit across search roots")**: number retained for historical cross-reference and no longer triggered; path lookup takes the first matching file, and same-named files in later search locations do not constitute an error (12.2.1).
- **E12-3 (Missing or ambiguous external GDS root structure)**: the `root` specified in `gds_file` does not exist in the external GDS, or `root` was omitted and the number of top-level structures in the file is not equal to `1` (12.3.3).
- **E12-4 (Unmapped source layer encountered)**: in conservative mode, the source `(L, D)` number of an element carrying a source layer (`BOUNDARY`/`PATH`/`TEXT`/`BOX`/`NODE`) inside a reachable structure has no entry in `layers` (12.4.1, 12.4.5). In lenient mode, elements on unmapped numbers may be discarded automatically and recorded in the report (Chapter 0, 0.4.3).
- **E12-5 (Illegal layer map or layer-map union conflict)**: in the argument to `layer_map(d)`, a dictionary passed as `layers`, or a hand-written dictionary participating in `|`, a key is not a valid unsigned `(L, D)` `int` 2-tuple, a target is not among the legal targets of 12.4.3 (including mapping to a negative layer), or `layers` is neither a `layer_map` nor a `dict`; or a layer-map union `A | B` maps the same `(L, D)` key to two distinct targets (12.4.2, 12.4.3).
- **E12-6 (Declared external GDS `dbu` mismatches source library)**: an explicitly configured `dbu` parameter $d$ differs in relative terms by more than $2^{-50}$ from $u$ (the exact value of the source `UNITS` second field multiplied by $10^6$), i.e. $\lvert d - u \rvert > 2^{-50} \cdot u$ (sole primary error code; cross-`dbu` scaling producing non-integers uses primary code `E10-7` in Chapter 10, and 32-bit integer overflow uses `E10-1`) (12.5.1).
- **E12-7 (External GDS content digest mismatch)**: the MD5 digest of the raw bytes of the external GDS file selected by path lookup does not equal the `md5` specified on the call (12.3.3).
- **E12-8 (External GDS reference cycle or missing target structure)**: an `SREF`/`AREF` reachable from `root` references a structure absent from the file or forms a reference cycle (12.6.2).
- **E12-9 (Illegal external GDS configuration)**: `config` is not a dictionary or contains keys outside 12.3.3 (including `path` or `config`); `md5` is not a 32-hex-digit string; `dbu` is not positive (e.g. `0`); or `rename` contains non-string keys/values or a key not matching any reachable structure (12.3.2, 12.3.3).

Note: Calling `gds_file(...)` during the module loading phase uses primary error code `E3-7` in Chapter 3 (12.1.1); passing configuration options positionally (e.g. `gds_file("adc.gds", m)`) uses `E3-8` in Chapter 3 (12.1.1); non-conforming rewritten structure names use `E11-3` in Chapter 11 (12.3.3); primary error codes for GDS binary stream format errors, record limits, and non-integer/overflowing cross-`dbu` scaling are `E10-1`, `E10-4`, and `E10-7` in Chapter 10 (12.1.3, 12.5.1).
