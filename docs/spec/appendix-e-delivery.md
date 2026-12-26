# Appendix E Delivery Formats (Informative)

[Chapter 11](11-structure-names.md) and [Chapter 17](17-reports.md) specify the **semantic content** that structure manifests, non-output check evidence, and the two classes of reports must contain, without locking a concrete serialization format as a mandatory requirement in 0.2 (Chapter 17, 17.1.1). This appendix provides a set of recommended **UTF-8 JSON** delivery schemas covering interpreter output deliverables, checker input evidence bundles, evaluation and check reports, and external assembly and evaluation configurations, and establishes a "required semantic content -> recommended JSON key" mapping table in accordance with Chapter 11 (11.6) and Chapter 17 (17.2–17.5). This appendix is an **informative** recommendation in 0.2; once interoperability verification is completed with a second independent implementation, its core schemas (in particular the check evidence bundle) may be elevated to normative interchange formats in a future version.

## E.1 General JSON Encoding Conventions

All JSON delivery files should follow the unified encoding conventions below to avoid floating-point precision loss and corruption of raw GDS bytes:

- **Version markers**: Every top-level JSON object carries `"schema"` and `"schema_version": "0.2"` fields (when a standalone checker reads an evidence file, it first verifies that `schema_version` is supported; an unsupported version or missing structure is rejected as an invalid-evidence tool error with exit code `4`, Chapter 17, 17.7.1);
- **Exact rational numbers**: All exact rational coordinates, areas, thresholds, and `dbu` values are uniformly represented as objects `{"num": "<decimal-integer-string>", "den": "<positive-decimal-integer-string>", "text": "<2.3.2 canonical notation>"}` (large integers are represented as strings to avoid IEEE-754 53-bit truncation in JSON parsers; the `text` field aids human readability);
- **Raw GDS logical byte encoding (covering all valid values, including valid UTF-8 with embedded NUL bytes, Chapter 10, 10.4.3)**: Raw `STRNAME`/`STRING`/`PROPVALUE`/`LIBNAME` logical byte sequences in GDS uniformly adopt one of two encodings:
  - **`{"bytes_hex": "<lowercase-hex>"}`**: The general encoding, **which may represent any valid logical byte sequence** — covering both non-UTF-8 raw bytes and **valid UTF-8 logical byte strings containing embedded NUL bytes** (for example, the logical bytes `41 00 00` in Chapter 10, 10.4.3 are written as `{"bytes_hex": "410000"}`);
  - **`{"utf8": "..."}`**: A human-readable shorthand used solely for **valid UTF-8 logical byte sequences without NUL bytes**;
  - Both encodings carry the **logical byte sequence** (excluding GDS even-byte alignment padding zeros); even-byte padding zeros when writing actual GDS records (such as encoding the logical bytes `41 00 00` into the 4-byte GDS payload `41 00 00 00`) are handled by the GDS encoder per 10.4.3;
- **Digests**: All digests (source-input and output-artifact digests, predeclared prelude identifier, etc.) are MD5 digests, uniformly written as 32-character lowercase hexadecimal strings with `md5` indicated in the key name;
- **Geometric point-set serialization**: A 2D `Region` is serialized according to the canonical contours of Chapter 6 (6.3.4–6.3.5) as an array of connected components `[{"outer": [[x, y], ...], "holes": [[[x, y], ...], ...]}]`; line-segment violation markers are serialized as `{"kind": "segment", "p": [x1, y1], "q": [x2, y2]}`, and isolated-point markers as `{"kind": "point", "p": [x, y]}`.

## E.2 Structure Manifest and `hcell`/Black-Box Inputs (`structure-manifest.json`)

Corresponding to Chapter 11 (Section 11.6) and Chapter 17 (17.2.5), this manifest enables downstream LVS/DRC signoff scripts to generate `hcell` tables and black-box tables, diagnose `E11-7` conflicts, and trace rename provenance. Structure names have no compatibility rename mode: newly generated or explicitly rewritten structure names are uniquely determined by Chapter 11, whereas alternative names separately constructed by export tools for other targets belong to those export tools' own records and do not enter this manifest. Each master record simultaneously includes the `@cell` generation argument snapshot `args`, the merge count `merge_count`, the per-reference placement array `referencing_placements` (each reference lists its own `netlist_subckt` individually so that if the same master is bound by two placements to `subckt` `A` and `B` respectively, the conflicting sources can be listed in full per 11.6.2 rather than being restricted to a single master-level field), and the external fields `merge_fields` compared during same-name merging.

**Placement sequence number (`place_seq`)**: Both `referencing_placements[].place_seq` and `placements[].place_seq` in the evidence bundle (E.3) are the dynamic placement sequence numbers of Chapter 8 (8.2.5): all `place(...)` calls within a single generation of the parent structure are numbered in actual invocation order starting from `0`, where each iteration of a loop receives its own number rather than being counted per lexical statement. The `loc` in the same record is the source location of that `place(...)` call for human inspection.

**External fields compared during same-name merging (`merge_fields`, Chapter 11)**: Same-name cells generated by Laylark are merged only when they are GDS geometrically equivalent and all external fields match. `merge_fields` records the language-defined external fields: structure bounding box (`bbox`, including `declared_bbox` obtained by rounding outward the last explicit `set_bbox(box)` declaration), obstruction zones and special-layer shapes (`obstruction(layer, shape)` and shapes on all non-output special layers `L <= -1`, comparing exact point sets per layer), public anchors (`anchor(name, target)`), and pin declarations grouped by pin name — each pin name maps to a tuple ordered by `place` sequence within that cell, where each element consists of the `layer`, `shape`, `label_pos`, `direction`, and `use` declared by the placed pin (declared values rather than geometry after negative-layer cutting; ordered tuples are compared per pin name, and anchors remain merge fields); `label_pos` is compared as usual even if the corresponding label has been deleted by a negative layer. `@cell(..., check_flatten=False)` does not belong to `merge_fields` (differing solely in `check_flatten` does not trigger `E11-1`, although it is recorded as a required field on every logical generation in `check-evidence.json` and participates in the 11.5.1 check-top annotation semantic equivalence verification `E11-6`). LEF `PORT` grouping, `CLASS`, `SITE`, `SYMMETRY`, `ORIGIN`, and `FOREIGN` are determined by the LEF exporter and its export configuration and are not merge comparison fields in the manifest; the former `symmetry` field was removed along with `symmetry()`.

**Top-level netlist binding (`top_netlist_binding`)**: Records the netlist name and subcircuit name bound by entry `place(..., subckt=...)`, together with `netmap` and `devmap`; `params` records only the raw parameters evaluated according to the source dialect (that is, the key-value entries of `.params[...]`), without normalizing out multiplier keys such as `"m"`; when parallel multiplicity needs to be recorded, the value of `.count` is listed separately ([Chapter 14](14-netlist.md)).

1. **Example 1: Language-generated masters and merge comparison fields** (fictitious layer numbers and dimensions; `layer` is written as underlying `(L, D)` numbers; this example is referentially closed across both the `AMP_TOP` and `NMOS_W2000_NF4` masters and all referenced `gen_id` values):

```json
{
  "schema": "laylark.structure_manifest",
  "schema_version": "0.2",
  "gds_md5": "<32-hex>",
  "master_count": 2,
  "total_merge_count": 1,
  "output_roots": [
    {
      "logical_root_id": "root:0",
      "final_strname": {"utf8": "AMP_TOP"},
      "top_netlist_binding": {
        "netlist_name": "main",
        "subckt": "amp_top",
        "params": {},
        "netmap": {},
        "devmap": {}
      }
    }
  ],
  "masters": [
    {
      "final_strname": {"utf8": "AMP_TOP"},
      "source_kind": "generated",
      "merge_count": 1,
      "logical_generations": [
        {
          "gen_id": "gen:0",
          "cell_source": {"root": "workspace", "file": "top.lyk", "cell": "AMP_TOP"},
          "args": {},
          "effective_gds_names": []
        }
      ],
      "referencing_placements": [],
      "hcell_subckt": "amp_top",
      "merge_fields": {
        "bbox": [[{"num": "0", "den": "1", "text": "0"}, {"num": "0", "den": "1", "text": "0"}],
                 [{"num": "18", "den": "1", "text": "18"}, {"num": "8", "den": "1", "text": "8"}]],
        "declared_bbox": null,
        "obstructions": [],
        "anchors": {},
        "pins": {}
      },
      "external_sources": []
    },
    {
      "final_strname": {"utf8": "NMOS_W2000_NF4"},
      "source_kind": "generated",
      "merge_count": 2,
      "logical_generations": [
        {
          "gen_id": "gen:12",
          "cell_source": {"root": "analog_lib", "file": "mos.lyk", "cell": "NMOS"},
          "args": {
            "w": {"num": "2", "den": "1", "text": "2"},
            "nf": {"num": "4", "den": "1", "text": "4"}
          },
          "effective_gds_names": []
        },
        {
          "gen_id": "gen:13",
          "cell_source": {"root": "analog_lib", "file": "mos.lyk", "cell": "NMOS"},
          "args": {
            "w": {"num": "2", "den": "1", "text": "2"},
            "nf": {"num": "4", "den": "1", "text": "4"}
          },
          "effective_gds_names": []
        }
      ],
      "referencing_placements": [
        {
          "parent_gen_id": "gen:0",
          "place_seq": 0,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 42, "col": 5},
          "netlist_inst": "X1",
          "netlist_subckt": "nmos_unit"
        },
        {
          "parent_gen_id": "gen:0",
          "place_seq": 1,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 43, "col": 5},
          "netlist_inst": "X2",
          "netlist_subckt": "nmos_unit"
        }
      ],
      "hcell_subckt": "nmos_unit",
      "merge_fields": {
        "bbox": [[{"num": "0", "den": "1", "text": "0"}, {"num": "0", "den": "1", "text": "0"}],
                 [{"num": "4", "den": "1", "text": "4"}, {"num": "6", "den": "1", "text": "6"}]],
        "declared_bbox": null,
        "obstructions": [],
        "anchors": {},
        "pins": {
          "g": [
            {
              "layer": [20, 0],
              "shape": {"kind": "box",
                        "p0": [{"num": "0", "den": "1", "text": "0"}, {"num": "2", "den": "1", "text": "2"}],
                        "p1": [{"num": "1", "den": "1", "text": "1"}, {"num": "3", "den": "1", "text": "3"}]},
              "label_pos": null,
              "direction": "input",
              "use": "signal"
            }
          ]
        }
      },
      "external_sources": []
    }
  ]
}
```

2. **Example 2: Original-name preservation and explicit renaming of external GDS structures**: Suppose a fictitious file `ip/legacy.gds` contains a single structure originally named `A.B`. The entry first references it via `gds_file("ip/legacy.gds", root="A.B", layers=m)` (neither renamed nor prefixed, preserving the original name `A.B`), and then references it via `gds_file("ip/legacy.gds", root="A.B", rename={"A.B": "A_B"}, prefix="IP_", layers=m)` (the complete new name `IP_A_B` passes validation under Chapter 11); if only the prefix `IP_` were added without renaming, `IP_A.B` would report `E11-3`. The example below lists the top-level master `TOP` and both external masters in full:

```json
{
  "schema": "laylark.structure_manifest",
  "schema_version": "0.2",
  "gds_md5": "<32-hex>",
  "master_count": 3,
  "total_merge_count": 0,
  "output_roots": [
    {
      "logical_root_id": "root:0",
      "final_strname": {"utf8": "TOP"},
      "top_netlist_binding": null
    }
  ],
  "masters": [
    {
      "final_strname": {"utf8": "TOP"},
      "source_kind": "generated",
      "merge_count": 1,
      "logical_generations": [
        {
          "gen_id": "gen:0",
          "cell_source": {"root": "workspace", "file": "top.lyk", "cell": "TOP"},
          "args": {},
          "effective_gds_names": []
        }
      ],
      "referencing_placements": [],
      "hcell_subckt": null,
      "merge_fields": {
        "bbox": [[{"num": "0", "den": "1", "text": "0"}, {"num": "0", "den": "1", "text": "0"}],
                 [{"num": "20", "den": "1", "text": "20"}, {"num": "10", "den": "1", "text": "10"}]],
        "declared_bbox": null,
        "obstructions": [],
        "anchors": {},
        "pins": {}
      },
      "external_sources": []
    },
    {
      "final_strname": {"utf8": "A.B"},
      "source_kind": "external",
      "merge_count": 1,
      "logical_generations": [
        {"gen_id": "gen:1", "external_path": "ip/legacy.gds", "original_strname": {"utf8": "A.B"}}
      ],
      "referencing_placements": [
        {"parent_gen_id": "gen:0", "place_seq": 0, "loc": {"root": "workspace", "file": "top.lyk", "line": 12, "col": 5}}
      ],
      "hcell_subckt": null,
      "external_sources": [
        {"path": "ip/legacy.gds", "original_strname": {"utf8": "A.B"}, "rename": {}, "prefix": ""}
      ]
    },
    {
      "final_strname": {"utf8": "IP_A_B"},
      "source_kind": "external",
      "merge_count": 1,
      "logical_generations": [
        {"gen_id": "gen:2", "external_path": "ip/legacy.gds", "original_strname": {"utf8": "A.B"}}
      ],
      "referencing_placements": [
        {"parent_gen_id": "gen:0", "place_seq": 1, "loc": {"root": "workspace", "file": "top.lyk", "line": 14, "col": 5}}
      ],
      "hcell_subckt": null,
      "external_sources": [
        {"path": "ip/legacy.gds", "original_strname": {"utf8": "A.B"}, "rename": {"A.B": "A_B"}, "prefix": "IP_"}
      ]
    }
  ]
}
```

## E.3 Non-Output Check Evidence Bundle (`check-evidence.json`)

Corresponding to Chapter 17 (17.5.1) and Chapter 14, this bundle is delivered alongside the output GDS by a conforming interpreter to a standalone checker, carrying all logical semantic evidence not written into the GDS binary stream. The 0.2 evidence bundle includes no version binding for waivers, no pin access mode, metal-placement flag, user-side custom attributes, or same-layer clipping flag, **and no longer delivers the pre-aggregated cache field `interface_summary`**. Note in particular four lossless reconstruction and preflight validation requirements:

1. **Required `cell_source`, `check_flatten`, `declared_bbox`, `content_envelope`, opaque records, and bottom-up envelope integrity preflight validation (Chapter 5, 5.2.3; Chapter 8, 8.5; Chapter 11, 11.5.1; Chapter 16, 16.2.4, 16.5.1; Chapter 17, 17.5.1(1)–(2), 17.7.1)**: With the removal of the built-in bounding-box layer `BOUNDARY` and `boundary_output`, the former same-number output disambiguation field is no longer needed; the evidence **must** record four required metadata keys for every logical generation entry — **`cell_source`** (the lexical definition provenance object `{"root": <root_id>, "file": <canonical_rel_path>, "cell": <CellName>}` of the `@cell` producing that generation, where `"cell"` for an in-class `@cell` method is `"DefClass.Method"` without any display-only `label`; for external `gds_file` structures it must be explicitly `null` and the key must not be omitted), the boolean field **`check_flatten`** (taking the effective boolean value of `@cell(..., check_flatten=False)`; **for external `gds_file` structures `check_flatten` must be `false`**, otherwise rejected as `invalid_evidence`), the outward-rounded explicit `set_bbox` **`declared_bbox`** (explicitly `null` when undeclared; the key must not be omitted), and the per-layer actual geometric content envelope **`content_envelope`** (an object required to contain `"overall"` and a `"by_layer"` array, which may extend beyond `declared_bbox`; when a layer contains only `TEXT` or zero-area shapes, that layer entry's `bounds` is `null` and does not contribute to the bounding box; when the entire generation has no non-empty layer envelope, `overall` is `null` and `by_layer` may be an empty array or contain only `bounds: null` entries; an uncomputable envelope is written explicitly as `"unknown"`; **`interface_summary` is no longer delivered**) — together with all non-output special-layer (`L <= -1, 0 <= D <= 65535`) geometry, opaque shape records `opaque_shapes`, and direct-placement ownership of the structure itself (for `sel.own` and `scope="own"`). **Before running any `check_level` (including `0`, `<k>`, `"auto"`, and `"full"`), a standalone checker must first verify that `opaque_shapes` is completely consistent with the ordinary-layer opaque records in the output GDS masters (any missing, cleared, or tampered `opaque_shapes` must immediately report `invalid_evidence` with exit code `4`; silently dropping GDS opaque records is strictly prohibited), and validate all finite `content_envelope` bounding boxes bottom-up along the logical generation DAG**: checking layer by layer that every non-`"unknown"` bounding box (and `null` empty envelope) completely covers the generation's own direct positive-area records on the output GDS master, non-text positive-area shapes in `non_output_layers` (or `special_layer_shapes`), opaque area envelopes (`opaque_shapes`; a layer containing unbounded full-plane geometry must not be recorded as a finite box or `null`), and **all child `SREF`/`AREF` references not only by physical geometry, but also by the child generation's `content_envelope` declared in the evidence after applying that placement's transform** (when a child layer's declared envelope is `"unknown"`, the parent's corresponding layer and `overall` must not falsely report a finite box or `null`; when a child layer's declared envelope is a finite over-approximated box, the parent's finite box must still completely cover that transformed child declared box), and that `overall` completely covers all non-empty layer bounding boxes in `by_layer`; if `cell_source`, `declared_bbox`, `check_flatten` (including non-`false` for external GDS), or `content_envelope` is missing or ill-typed, or `overall` is `null` while containing a `bounds != null` entry, or `opaque_shapes` mismatches the GDS, or preflight envelope coverage validation fails, the checker must immediately reject the input as corrupted evidence `invalid_evidence` (exit code `4`), set `completed = false` in the report, and mark uncomputed counts as `"unknown"`, strictly prohibiting trust in unvalidated bogus empty envelopes;
2. **`stop`/`within`/`pin_map` in `connectivity_rules` and local DAG references for shared derived layers (Chapter 15, 15.1.2; Chapter 17, 17.5.1(7))**: `connectivity_rules` stores `conductors`, `derive`, `connect` (including optional rule-level `stop` and `within`), table-level `stop`, and table-level `pin_map`. To satisfy the requirement in 17.5.1(7) preventing exponential tree expansion of diamond-shared anonymous derived-layer subexpressions, it is recommended **within each top-level serialized layer expression** to implicitly number each first-completed anonymous operation node `{"op": ..., "args": [...], "distance"?: [...]}` in post-order completion sequence starting from `0`, and encode any subsequent hit of a structurally equivalent anonymous node within the same top-level expression as a local back-reference object `{"expr_ref": <int>}` (ordinary expression trees without sharing incur no extra fields; this key belongs to the recommended JSON representation of this informative appendix, and its index scope is strictly confined within a single top-level serialized expression without cross-expression sharing; if a standalone checker encounters a non-integer, negative, out-of-bounds, or forward/cyclic `expr_ref` during decoding, it must reject the input as a corrupted-evidence tool error `invalid_evidence` with exit code `4`, setting `completed = false` in the report and marking unknown quantities as `"unknown"`);
3. **Array placements `AREF` (including per-element identity) and flattened copied references `flatten_copy`**: Stores `cols`, `rows`, the three native points `p0`/`p1`/`p2` (exact rational coordinates), the logical instance identity and netlist mapping of each `(col, row)` element, and the `flatten_copy` sequence number of lower-level references copied in by `place(..., flatten=True)` (Chapter 16, 16.1.3, 16.6.3; for non-flattened placements `flatten_copy` is omitted or `null`, sorting as `-1` ahead of non-negative sequence numbers `0, 1, ...`);
4. **Complete source-input digests, normative self-contained `netlist_snapshots` and `lenient_netlist_rounding`, `"root"` on every `loc`, persisted resolved waiver targets, and `gen_id`-attributed unexecuted assertion statements**: Carries all mount-root metadata (`roots[]`, where `gds_names` is an ordered rule array and non-default OpenPDK `kind`/`maturity` may be included, without host absolute paths), the manifest of actually loaded `.lyk` source files under each mount root (`sources[]`), transitive netlists (recording actually opened main and included files by multi-root file identity `(root_index, rel_path)`, including netlists overridden via `netlist_map`), the top-level normatively required **`lenient_netlist_rounding`** (`null` in conservative mode, or the implementation-defined rounding configuration in lenient mode), and the normatively required self-contained **`netlist_snapshots`** (Chapter 17, 17.5.1, item 8, enabling an offline checker to reproduce `assert_param_match` and all check-phase deferred netlist diagnostics `E14-6`/`E14-7`/deferred adapter diagnostics without external `netlist_map` directories or an external `eval-report.json`), MD5 digests of external GDS files, registration snapshots of all 11 normative assertion classes and waivers (every `loc` object must include `"root"`, with helper-function lexical `loc` independent of `cell_source`; Form 3 `"./..."` and Form 4 `"@<slot>/..."` waivers must persist the `resolved_target` resolved at registration time), and the list of unexecuted assertion statements, each required to carry **`gen_id`**, `cell_source`, and lexical `loc` (Chapter 17, 17.3.2, 17.5.1, item 5).

The example below is a completely referentially closed and netlist/array-consistent 0.2 `check-evidence.json` example (all referenced `gen:0`/`gen:12`/`gen:15`/`gen:99` appear in full in `generations[]`, `AREF` row/column counts match the number of elements in `element_bindings`, and all `netlist_inst` values are actually defined in the embedded `netlist_snapshots`):

```json
{
  "schema": "laylark.check_evidence",
  "schema_version": "0.2",
  "gds_md5": "<32-hex>",
  "effective_dbu_um": {"num": "1", "den": "1000", "text": "0.001"},
  "effective_grid_um": {"num": "1", "den": "200", "text": "0.005"},
  "eval_mode": "conservative",
  "lenient_netlist_rounding": null,
  "bound_tech_impl": {
    "root": "mock180",
    "file": "impl.lyk",
    "file_md5": "<32-hex>",
    "class": "Mock180",
    "source": "entry"
  },
  "source_inputs": {
    "roots": [
      {"id": "workspace", "label": "amp-demo", "mounts": {"analog": "analog_lib", "pdk": "mock180"}, "gds_names": []},
      {"id": "analog_lib", "label": "analog_lib@1.0.0", "mounts": {"pdk": "mock180"}, "gds_names": []},
      {"id": "mock180", "label": "mock180@revA", "mounts": {}, "gds_names": []}
    ],
    "sources": [
      {"root": "workspace", "file": "top.lyk", "lang_version": "0.2", "md5": "<32-hex>"},
      {"root": "analog_lib", "file": "mos.lyk", "lang_version": "0.2", "md5": "<32-hex>"},
      {"root": "mock180", "file": "impl.lyk", "lang_version": "0.2", "md5": "<32-hex>"}
    ],
    "netlists": [
      {
        "logical_name": "main",
        "dialect": "cdl",
        "participating_dialects": ["cdl"],
        "files": [
          {"root_index": 0, "rel_path": "netlist/top.sp", "md5": "b02f5256a5566ddbedf17e608dbe617b"},
          {"root_index": 0, "rel_path": "netlist/sub.sp", "md5": "c1456ba832d39e247e92dd4efe1418ed"}
        ]
      }
    ],
    "external_gds": [
      {
        "path": "ip/hard_a.gds",
        "found_in": {"kind": "search_path", "index": 0},
        "md5": "<32-hex>",
        "md5_expected": null
      }
    ]
  },
  "connectivity_source": "tech().connectivity",
  "connectivity_md5": "<32-hex-or-null>",
  "connectivity_rules": {
    "conductors": [[20, 0], [22, 0]],
    "derive": [],
    "stop": [],
    "pin_map": [],
    "connect": [{"via": [21, 0], "joins": [[20, 0]], "to": [22, 0], "stop": null, "within": null}]
  },
  "logical_roots": [
    {
      "logical_root_id": "root:0",
      "gen_id": "gen:0",
      "final_strname": {"utf8": "AMP_TOP"},
      "top_netlist_binding": {
        "netlist_name": "main",
        "h_nl_md5": "60b14fe480cdaeb99e34e66a9f09e0c6",
        "subckt": "amp_top",
        "params": {},
        "netmap": {},
        "devmap": {},
        "expected_ports": ["INP", "INN", "OUT", "VDD", "VSS"]
      }
    }
  ],
  "generations": [
    {
      "gen_id": "gen:0",
      "final_strname": {"utf8": "AMP_TOP"},
      "cell_source": {"root": "workspace", "file": "top.lyk", "cell": "AMP_TOP"},
      "check_flatten": false,
      "declared_bbox": null,
      "content_envelope": {
        "overall": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                    [{"num":"24","den":"1","text":"24"}, {"num":"12","den":"1","text":"12"}]],
        "by_layer": [
          {"layer": [20, 0], "bounds": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                                        [{"num":"24","den":"1","text":"24"}, {"num":"12","den":"1","text":"12"}]]}
        ]
      },
      "opaque_shapes": [],
      "non_output_layers": [
        {"layer": -1, "datatype": 0, "role": "special", "shapes": []},
        {"layer": -2, "datatype": 0, "role": "special", "shapes": []}
      ],
      "placements": [
        {
          "place_seq": 0,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 42, "col": 5},
          "target_gen_id": "gen:12",
          "kind": "SREF",
          "flatten_copy": null,
          "transform": {"x": {"num":"0","den":"1","text":"0"}, "y": {"num":"0","den":"1","text":"0"}, "orient": "R0", "opaque": false},
          "netmap": {"g": "INP"},
          "devmap": {},
          "netlist_inst": "X1"
        },
        {
          "place_seq": 1,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 45, "col": 5},
          "target_gen_id": "gen:15",
          "kind": "AREF",
          "flatten_copy": null,
          "transform": {"orient": "R0", "opaque": false},
          "aref": {
            "cols": 2,
            "rows": 1,
            "p0": [{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
            "p1": [{"num":"4","den":"1","text":"4"}, {"num":"0","den":"1","text":"0"}],
            "p2": [{"num":"0","den":"1","text":"0"}, {"num":"2","den":"1","text":"2"}],
            "element_bindings": [
              {"col": 0, "row": 0, "netmap": {"a": "N0"}, "netlist_inst": "XU<0>"},
              {"col": 1, "row": 0, "netmap": {"a": "N1"}, "netlist_inst": "XU<1>"}
            ]
          }
        },
        {
          "place_seq": 2,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 48, "col": 5},
          "target_gen_id": "gen:99",
          "kind": "SREF",
          "flatten_copy": null,
          "transform": {"x": {"num":"18","den":"1","text":"18"}, "y": {"num":"0","den":"1","text":"0"}, "orient": "R0", "opaque": false},
          "netmap": {},
          "devmap": {},
          "netlist_inst": null
        }
      ],
      "net_declarations": [],
      "devices": [],
      "pins": [
        {
          "pin_name": "INP",
          "place_index": 0,
          "layer": [20, 0],
          "shape": null,
          "label_pos": [{"num": "1", "den": "1", "text": "1"}, {"num": "2", "den": "1", "text": "2"}],
          "direction": "input",
          "use": "signal",
          "rendered_layers": [[20, 10]]
        }
      ],
      "assertions": [
        {
          "exec_seq": 0,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 50, "col": 5},
          "cls": "keepout",
          "name": "no_outside_m2",
          "params": {
            "layer": [22, 0],
            "region": [
              {"outer": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                         [{"num":"8","den":"1","text":"8"}, {"num":"0","den":"1","text":"0"}],
                         [{"num":"8","den":"1","text":"8"}, {"num":"4","den":"1","text":"4"}],
                         [{"num":"0","den":"1","text":"0"}, {"num":"4","den":"1","text":"4"}]], "holes": []}
            ],
            "scope": "outside"
          }
        }
      ],
      "waivers": [
        {
          "waiver_seq": 0,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 52, "col": 5},
          "reason": "abstract hard IP power grid; review before swapping the macro",
          "target": "no_outside_m2",
          "resolved_target": null,
          "cls": null,
          "params": null,
          "region": null,
          "path": null,
          "max_hits": 2
        },
        {
          "waiver_seq": 1,
          "loc": {"root": "workspace", "file": "top.lyk", "line": 56, "col": 5},
          "reason": "cross-root slot waiver resolved at registration time via mounts/load_overrides",
          "target": "@analog/mos.lyk:NMOS:min_w",
          "resolved_target": {"root": "analog_lib", "file": "mos.lyk", "cell": "NMOS", "assert_name": "min_w"},
          "cls": null,
          "params": null,
          "region": null,
          "path": null,
          "max_hits": null
        }
      ]
    },
    {
      "gen_id": "gen:12",
      "final_strname": {"utf8": "NMOS_W2000_NF4"},
      "cell_source": {"root": "analog_lib", "file": "mos.lyk", "cell": "NMOS"},
      "check_flatten": false,
      "declared_bbox": null,
      "content_envelope": {
        "overall": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                    [{"num":"4","den":"1","text":"4"}, {"num":"6","den":"1","text":"6"}]],
        "by_layer": [
          {"layer": [20, 0], "bounds": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                                        [{"num":"4","den":"1","text":"4"}, {"num":"6","den":"1","text":"6"}]]}
        ]
      },
      "opaque_shapes": [],
      "non_output_layers": [],
      "placements": [],
      "net_declarations": [],
      "devices": [],
      "pins": [],
      "assertions": [],
      "waivers": []
    },
    {
      "gen_id": "gen:15",
      "final_strname": {"utf8": "UNIT_CAP"},
      "cell_source": {"root": "analog_lib", "file": "mos.lyk", "cell": "UNIT_CAP"},
      "check_flatten": true,
      "declared_bbox": null,
      "content_envelope": {
        "overall": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                    [{"num":"2","den":"1","text":"2"}, {"num":"2","den":"1","text":"2"}]],
        "by_layer": [
          {"layer": [20, 0], "bounds": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                                        [{"num":"2","den":"1","text":"2"}, {"num":"2","den":"1","text":"2"}]]}
        ]
      },
      "opaque_shapes": [],
      "non_output_layers": [],
      "placements": [],
      "net_declarations": [],
      "devices": [],
      "pins": [],
      "assertions": [],
      "waivers": []
    },
    {
      "gen_id": "gen:99",
      "final_strname": {"utf8": "HARD_IP_A"},
      "cell_source": null,
      "check_flatten": false,
      "declared_bbox": null,
      "content_envelope": {
        "overall": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                    [{"num":"6","den":"1","text":"6"}, {"num":"12","den":"1","text":"12"}]],
        "by_layer": [
          {"layer": [20, 0], "bounds": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                                        [{"num":"6","den":"1","text":"6"}, {"num":"12","den":"1","text":"12"}]]}
        ]
      },
      "opaque_shapes": [],
      "non_output_layers": [],
      "placements": [],
      "net_declarations": [],
      "devices": [],
      "pins": [],
      "assertions": [],
      "waivers": []
    }
  ],
  "unexecuted_assertions": [
    {
      "gen_id": "gen:0",
      "cell_source": {"root": "workspace", "file": "top.lyk", "cell": "AMP_TOP"},
      "loc": {"root": "workspace", "file": "top.lyk", "line": 68, "col": 9},
      "cls": "keepout",
      "name": "debug_keepout"
    }
  ],
  "external_gds_provenance": [
    {
      "gen_id": "gen:99",
      "source_root": "HARD_IP_A",
      "path": "ip/hard_a.gds",
      "md5": "<32-hex>"
    }
  ],
  "netlist_snapshots": [
    {
      "logical_name": "main",
      "h_nl_md5": "60b14fe480cdaeb99e34e66a9f09e0c6",
      "dialect": "cdl",
      "section": null,
      "root_file_root_index": 0,
      "root_file": "netlist/top.sp",
      "files": [
        {
          "root_index": 0,
          "rel_path": "netlist/top.sp",
          "md5": "b02f5256a5566ddbedf17e608dbe617b",
          "encoding": "utf8",
          "content": "* top.sp\n.include \"sub.sp\"\n.subckt amp_top INP INN OUT VDD VSS\nX1 OUT INP VSS VSS nmos_unit w=2u nf=4\nXU<0:1> N0,N1 VSS unit_cap\n.ends amp_top\n"
        },
        {
          "root_index": 0,
          "rel_path": "netlist/sub.sp",
          "md5": "c1456ba832d39e247e92dd4efe1418ed",
          "encoding": "utf8",
          "content": "* sub.sp\n.subckt nmos_unit d g s b w=2u nf=4\nM0 d g s b nmos_mock w=w nf=nf\n.ends nmos_unit\n.subckt unit_cap a b c=1p\nC0 a b cap_mock c=c\n.ends unit_cap\n"
        }
      ],
      "include_map": [
        {"from_root_index": 0, "from_file": "netlist/top.sp", "raw_path": "sub.sp", "resolved_root_index": 0, "resolved_rel_path": "netlist/sub.sp"}
      ]
    }
  ]
}
```

Field descriptions: `eval_mode` is the evaluation mode of the run (`"conservative"` \| `"lenient"`, Chapter 0, 0.4.3); `lenient_netlist_rounding` is a top-level normatively required field (`null` in conservative mode, or recording the implementation-defined rounding configuration in lenient mode so that an offline checker can reproduce deferred irrational expression rounding without depending on `eval-report.json`, Chapter 14, 14.4.2; Chapter 17, 17.5.1, item 8); `bound_tech_impl` records the mount root `root`, module-relative path `file`, raw source-byte MD5 `file_md5`, and implementation class name `class` bound for this run: when `source` is `"entry"`, it is the implementation class specified via `@entry(tech=...)` on the selected entry; when `source` is `"run_config"`, it is the class obtained by a single-cell test entry from the evaluation configuration of that run, which must likewise be a process implementation class (Chapter 5, Section 5.7; [Chapter 18](18-tech.md)); `generations[].cell_source` is the required definition provenance field (recording `{"root": root_id, "file": canonical_rel_path, "cell": <CellName>}` for language-generated cells, where an in-class `@cell` method is `DefClass.Method` without display-only `label`; for external `gds_file` structures it must be `null`), `generations[].check_flatten` is the required boolean field recording the effective `@cell(..., check_flatten=False)` value of that logical generation (for external `gds_file` structures it must be `false`, otherwise `invalid_evidence`, Chapter 5, 5.2.3; Chapter 16, 16.5.1; Chapter 17, 17.5.1), `generations[].declared_bbox` is the required explicit bounding-box key (`null` when undeclared), and `generations[].opaque_shapes` must match the ordinary-layer opaque records of the output GDS master completely; every entry in `unexecuted_assertions[]` must include `gen_id`, `cell_source`, and lexical `loc`, which an offline checker filters first by the reachable `gen_id` set of the current check top $T$ before aggregating by `(cell_source, loc)` (Chapter 17, 17.3.2, 17.5.1, item 5); `external_gds[].found_in` records the actual hit location (`{"kind": "caller_dir"}` denotes the directory containing the `.lyk` file where the call was written, and `{"kind": "search_path", "index": n}` denotes item `n` of the interpreter's search-path list, indexed from `0`), while `md5_expected` is the `md5` declared at the call site (`null` when undeclared); `netlists[].dialect` is the dialect name declared by the effective configuration (including the actual configuration after `netlist_map` overrides), where `participating_dialects` contains only that dialect when explicitly declared (such as `"cdl"` and `["cdl"]` in this example), whereas omitting `"format"` sets `dialect` to `null` (rendered as "undeclared" in human-readable reports) and `participating_dialects` lists the standard dialects participating in comparison, excluding dialects that do not participate because they could not read the netlist (Chapter 14, 14.1.4); `netlist_snapshots` is the normatively required self-contained netlist snapshot array (Chapter 17, 17.5.1, item 8; an empty array `[]` when the entry declares no netlists), in which every file and `include_map` entry is uniquely identified by multi-root file identity `(root_index, rel_path)` (preventing collisions between identically named relative files under distinct authorized search roots), and each item in `files[]` preserves raw netlist bytes using `"encoding": "utf8" | "base64"` plus a `"content"` payload (distinct from E.1's `{"bytes_hex": ...}`/`{"utf8": ...}` encoding reserved specifically for GDS logical byte strings; both `md5` and `h_nl_md5` are computed exactly over raw bytes, and `netlist/top.sp`, `netlist/sub.sp`, and the explicit CDL `h_nl_md5` in the example above are all genuine MD5 digests of their UTF-8 LF contents), which a standalone checker consumes directly together with `lenient_netlist_rounding` when executing `assert_param_match` and all check-phase deferred netlist diagnostics (`E14-6`, `E14-7`, and deferred adapter diagnostics) offline; `waivers[].resolved_target` is the canonical 4-tuple target resolved via `load_overrides`/`mounts` and persisted at registration time for Form 3 `"./..."` and Form 4 `"@<slot>/..."` waivers (`null` for all other forms); all `loc` objects uniformly contain `"root"` (call sites inside helper functions retain the helper function's lexical `loc`, independent of the enclosing `@cell`'s `cell_source`); `pins` lists the declared values of each access point ordered by pin name and placement sequence, where at least one of `shape` and `label_pos` is non-null, and `rendered_layers` lists the actual layers written by process-implementation pin rendering (in the example, the label is written onto a fictitious separate label layer `(20, 10)`; when `place(p, render_pin=False)` is called to locally skip physical rendering, `rendered_layers` is `[]` and an optional field `"rendered": false` is attached, whereas omitting `"rendered"` or setting it to `true` indicates that physical rendering was performed as usual, [Chapter 13](13-nets-pins.md), 13.4.2); `connectivity_rules` is the `connectivity` attribute of the process implementation class normalized per [Chapter 15](15-connectivity.md) (including `stop`, `pin_map`, rule-level `stop`/`within`, and on-demand post-order local back-references `expr_ref` preserving shared DAG structure), with both `connectivity_rules` and `connectivity_md5` set to `null` when that attribute is `None`; `assertions` and `waivers` carry registration snapshots of all 11 normative assertion classes (including `cls == "area"`) and waivers.

## E.4 Evaluation Report and Assertion Check Report (`eval-report.json` / `check-report.json`)

The tables below map every required semantic item specified in Chapter 17 (Sections 17.2–17.4) and [Chapter 19](19-conformance.md) (19.5.2) item by item to recommended JSON keys (JSON serves only as a recommended delivery format satisfying 17.1.1; Section 17.4 on port checking is an informative draft, so the corresponding row is for reference only when implementing port checking):

### E.4.1 Evaluation Report (`eval-report.json`, Mapped to Chapter 17, Section 17.2)

| Required Content in Section 17.2 | Recommended JSON Keys | Phase Sentinels and Required-Field Notes |
| --- | --- | --- |
| Interpreter identifier and version (17.2.1(1)) | `tool.name`, `tool.version` | Required strings |
| Selected entry identifier and single-cell arguments (17.2.1(1)) | `entry.kind` (`"entry"` \| `"single_cell"`), `entry.selection_mode`, `entry.target`, `entry.args`, `entry.failed_before_load` | Explicitly indicates the failure phase when failing before entry loading |
| Bound process implementation, prelude identifier, mount roots, and loaded `.lyk` source manifest (17.2.1(2)) | `inputs.bound_tech_impl.{root, file, file_md5, class, source}`, `inputs.prelude.md5` ([Appendix I](appendix-i-prelude.md), I.4.1; `"7095291bba5ab78d7a3f0021c7bbeb1b"` in 0.2), `inputs.roots[]` (`{id, label, kind?, maturity?, mounts, gds_names}`, without host absolute paths), `inputs.sources[]` (`{root, file, lang_version, md5}`) | Exactly one implementation is bound per run, so `bound_tech_impl` is non-`null`; marked **`"not_applicable"`** when failing before entry loading before an implementation is determined; source files that fail to read are marked `"read_failed"` with diagnostics (`inputs.packages[]`, `inputs.lockfile_check`, and `inputs.workspace_sources[]` have been removed in 0.2) |
| Symbol-level single-hop import override table (17.2.1(2)) | Optional top-level key `load_overrides`, e.g. `[{"caller_root":"top_design","caller_file":null,"from_path":"@amp/ota.lyk","from_symbol":"OTA","to_root":"patched","to_path":"ota_fix.lyk","to_symbol":"OTA"}]` (same-root `from_path` retains the `"./"` prefix after normalization, e.g. `"./fab_binding.lyk"`) | When non-empty, evaluation reports for success, failure, and resource abort must all list every effective entry (including untriggered rules) in ascending order of the normalized key `(caller_root, caller_file or "", canonical_from_path, from_symbol)`. Omitted when empty; may be marked `"not_applicable"` if configuration preflight fails before normalization; `schema_version` is `"0.2"` (replacing 0.1's `package_map`) |
| External netlist override table (17.2.1(3), 14.6.1) | Optional top-level key `netlist_map`, e.g. `{"sch":{"path":"bench/ota_28nm.sp","format":"spice","section":null,"roots":["bench_netlists"],"md5":"<32-hex>"}}` | When non-empty, lists all effective override entries in ascending order of logical netlist name (never leaking host absolute paths; `roots` records authorized root identifiers or logical location summaries). Omitted when empty |
| Digests of external inputs and the three output deliverables (17.2.1(3)) | `inputs.netlists[]` (including `dialect`, `participating_dialects`, and the list of actually opened files with MD5s), `inputs.gds_search_paths[]`, `inputs.external_gds[]`; `outputs.gds_md5`, `outputs.structure_manifest_md5`, `outputs.check_evidence_md5` | On evaluation failure or abort, all three output artifact digests must uniformly be marked **`"not_generated"`** (never `0` or an empty string); input read failures are marked **`"read_failed"`** |
| Actual values of the five implementation-defined items (17.2.2) | `implementation_defined.{supported_lang_versions, loaded_file_versions, resource_limits, boundary_split_algo, lenient_rules, netlist_dialects, adapter_diagnostic_ids}` | All 5 items must be present; in conservative mode `lenient_rules` is marked `"not_applicable"` |
| Evaluation mode and actual relaxations (17.2.3(1)) | `modes.eval_mode` (`"conservative"` \| `"lenient"`), `modes.lenient.{settings, equivalence_excluded, counts.{placement_rounding, readback_rounding, gds_unmapped_drop, netlist_rounding, measure_global_grid}, events[]}` | In lenient mode all five counts must be present (`0` if none occurred), `equivalence_excluded == true`, and `events[]` lists each occurrence location; off-grid rounding events additionally include the original exact value and rounded grid value |
| `dbu`, `GRID`, and raw 16-byte `UNITS` record with decoded values (17.2.3(2)) | `units.effective_dbu_um`, `units.effective_grid_um`, `units.source` (fixed to `"entry"`, or `"eval_config"` for single-cell test runs), `units.gds_units.{raw_hex_16b, user_unit_per_dbu, meters_per_dbu}` | When failing before entry loading, both `effective_dbu_um` and `effective_grid_um` are marked **`"not_applicable"`**; when no GDS is produced, `gds_units` is marked **`"not_generated"`** |
| List of unwritten non-output special layers (17.2.3(3)) | `modes.skipped_non_output_layers[]` | Marked **`"not_generated"`** when the output phase is not reached |
| Two-tier statistics table for external GDS (17.2.4) | `external_gds.source_files[]` (deduplicated by actually selected file, containing `path`, `found_in`, `md5`, `src_dbu`, `md5_expected`, `md5_ok`, or `"read_failed"`/`"unavailable"`), `external_gds.reference_contexts[]` (partitioned by 4-tuple configuration key, containing `call_sites[]`, `reuse_count`, `root`, `used_entries[]`, `dropped_entries[]`, with drop reason `"explicit_none"` \| `"lenient_auto_drop"`) | Distinct configuration keys must never be merged |
| Structure master summary and per-call trial-generation manifest (17.2.5) | `masters_summary.{master_count, output_roots[], merge_count}`, `trial_generations[]` (listed per source generation call without deduplication, containing `cell_source`/`loc`/`candidate_strname`/`skipped_decl_counts`) | Both cold evaluations and warm cache reuses must be listed individually per source call |
| Unexecuted assertion statements and evaluation termination status (17.2.6) | `unexecuted_assertions.{entry_root_items[], other_root_summaries[]}` (each carrying `gen_id`, `cell_source`, and lexical `loc` with `"root"`), `status` (`"ok"` \| `"error"` \| `"resource_abort"`), `completed`, `diagnostics[]` (carrying only the basic error / adapter error / resource-abort diagnostic that terminated evaluation, including 3.6.3 context — pre-load configuration preflight failures mark `"config_precheck"`, provide an RFC 6901 `json_pointer` or CLI option, and redact illegal host absolute paths — and resource-abort hotspot location; always `[]` on successful runs) | `completed == false` on failure or abort; on configuration preflight failure, fields for unreached phases are marked `"not_applicable"` / `"not_generated"` |
| Non-blocking runtime warnings: label deletion, pin render cut, `int(num)` integer cast, and duplicate `set_bbox` declaration (17.2.7) | `warnings.label_deleted.{enabled, items[]}`, `warnings.pin_render_cut.{enabled, items[]}` (each containing `strname`, `gen_id`, `pin_name`, `place_index`, `layer_ld`, registration point or pre-cut bounding box, `surviving_area`, `fully_cut`, and optional `negative_locs`), `warnings.int_from_num.{enabled, items[]}` (recorded in global dynamic occurrence order, containing `loc`, `phase` (`"module_load"` \| `"entry"` \| `"cell"`), `gen_id`, `strname`, and `value` as an E.1 exact integer object), `warnings.bbox_redefined.{enabled, items[]}` (recorded in global dynamic occurrence order for the second and subsequent effective `set_bbox` calls within the same generation, fixedly containing `loc`, `previous_loc`, `gen_id`, `strname`, `previous_bbox`, and `new_bbox` — the latter two both represented as two-point nested arrays `[[xmin, ymin], [xmax, ymax]]` carrying unrounded raw `Box` coordinates as E.1 exact rationals, never a flat 4-tuple or a single `"bbox"` field); **none of these warnings are duplicated into `diagnostics[]`**, and incomplete runs with `status` `"error"` or `"resource_abort"` likewise retain all `items` emitted prior to termination | Disabled categories set `enabled == false` (new readers reading older reports missing newly added category keys must treat them as uncollected/disabled rather than enabled with zero triggers; older readers must tolerate unknown warning subkeys for forward compatibility), and an empty `items` array must never masquerade as "did not occur" when disabled; when all four categories are enabled and no warnings fire, all four `items` arrays are empty `[]` |

### E.4.2 Assertion Check Report (`check-report.json`, Mapped to Chapter 17, Sections 17.3–17.4 and Chapter 19, 19.5.2)

The top-level report object carries `"schema": "laylark.check_report"`, `"schema_version": "0.2"`, the unified check level **`"check_level"`** for the run (non-negative integer `0` / `1` / `<k>`, default `"auto"`, or `"full"`; `check_mode` is no longer used), implementation policy metadata `"auto_policy"` (`{name, version, thresholds}`) when `check_level == "auto"`, a top-level `"completed"` flag, and a `"tops"` array strictly isolated per check top (emitting one independent object per check top; merging different check tops is strictly prohibited):

| Required Content in 17.3–17.4 / 19.5.2 | Recommended JSON Keys | Key Fields and Sentinel Notes |
| --- | --- | --- |
| Prohibition of misleading signoff claims (17.6.1) | `disclaimer` | Fixed statement: "This check is a design-intent early screening pass and does not replace official DRC/LVS signoff" |
| Check top, selection mode, `check_level`, and `"auto"` policy / expansion summary (17.3.1(1), 16.5.1) | Report root and `tops[].summary.check_level` (non-negative integer `0` / `<k>` \| `"auto"` default \| `"full"`), `tops[].check_top.{final_strname, logical_root_id, selection_mode}`; when `check_level == "auto"`, `auto_policy.{name, version, thresholds}` and `tops[].auto_expansion_summary.{expanded_generations, truncated_placements, max_expanded_depth}` are required | `selection_mode`: `"default_all_roots"` \| `"config_selected"`; under non-`"auto"` levels `auto_policy` / `auto_expansion_summary` may be `null` or `"not_applicable"` |
| Five check-input digest bindings (17.3.1(2)) | `inputs_md5.{gds, check_evidence, connectivity, netlists, external_waivers}` | Marked `"not_provided"` or `"missing"` when not supplied or missing; never an empty string |
| Completion flag, actively skipped count, truncation count, and coverage scope (17.3.1(3), 17.3.2) | `completed`, `diagnostics[]`, `summary.{check_level, expected_instances, completed_instances, unvisited_instances, skipped_subcell_assertions, abort_location, unexecuted_statements, covered_classes[], covered_named_assertions[], state_counts}` | `skipped_subcell_assertions` (full-tree subcell assertion instances actively skipped under non-`"full"` levels `0`, `<k>`, `"auto"`; `0` under `"full"`) is kept strictly separate from `unvisited_instances`, `unexecuted_statements`, and `state_counts`; if aborted due to `resource_abort`/`invalid_evidence` before instance enumeration or bottom-up envelope preflight completes, `completed == false` and unknown counts are marked **`"unknown"`** (a check-phase `resource_abort` keeps `"code": "resource_abort"` in `check-report.json` `diagnostics[]` while carrying structured attribution in `"extra"`: `resource` — such as `"limit:geometry-work"`/`"limit:geometry-vertices"`/`"limit:geometry-scratch"`/`"limit:number-size"`/`"limit:occurrences"`/`"limit:check-memory"`/`"limit:netlist-*"` — together with `requested`, `limit`, `stage`, and when available `logical_root_id`, `assertion_class`, `assertion_name`, `instance_path`; the CLI/JSONL diagnostic stream directly emits the concrete `limit:*` code); **when a check-phase definite net conflict `E16-2` or a check-phase `assert_param_match` deferred netlist diagnostic (`E14-6`, `E14-7`, or deferred adapter diagnostic) aborts that top**: only that top sets `completed == false`, `diagnostics` retains the original error code or adapter diagnostic identifier (`E16-2`/`E14-6`/`E14-7`/`<dialect>:<id>`), `completed_instances == 0`, `unvisited_instances == expected_instances`, and the required `state_counts` retains all four keys at zero `{"satisfied": 0, "violation": 0, "unchecked": 0, "waived": 0}`, while other healthy tops retain `completed == true` and their actual counts |
| Per-assertion-statement summary (17.3.2) | `by_statement[]` (`loc` (with `"root"`)/`name`/`cls`/`exec_count`/`instance_count`/`skipped_count`/`state_counts`/`unvisited_count`/`unexecuted`) | `exec_count` (counted over logical generations reachable from this check top) and 0-execution `unexecuted` statements (filtering `unexecuted_assertions[]` by `gen_id` reachable from this top first and then aggregating by `(cell_source, loc)`) are strictly consistent across all `check_level` settings; `skipped_count` counts non-`"full"` active skips over the fully expanded placement-tree sub-instances (including `AREF` `cols * rows` multiplicity) |
| Per-assertion-instance details (17.3.3; 19.5.2, groups 2–5 and 7) | `instances[]`: `instance_id` (every `loc` includes `"root"`, and every placement step includes `flatten_copy`), `cls`, `name`, `effective_params`, `status`, `selected_exact`, `selected_interval` / `selected_unknown`, `empty_selection_kind`, `dangling_declarations`, `confirmed_violation_count`, `unwaived_violation_count`, `violations[]` (with `unit_id`, `bbox`, `area`, complete `outer`/`holes` or segment/point geometry, or positionless discriminator key), `unchecked_scope` (with non-empty `reason` and `sources[]` identifying opaque / unexpanded subcell placement / quota-contention sources; likewise required for mixed-state `violation`, waived-with-residual-`unchecked`, and finite-quota-contention `unchecked`), `waived_by[]` | When `selected_exact` is unknown, mark `"unknown"` (synchronously providing `selected_interval` for finite object sets) and never `0`; `unwaived_violation_count` counts confirmed violations not definitely suppressed |
| Waiver audit and suppressed complete geometry (17.3.4; 19.5.2, group 6) | `waivers[]`: `waiver_id`, `loc` (with `"root"`), `target`, `resolved_target`, `cls`, `params`, `reason`, `scope.{region, path, unrestricted_scope}`, `max_hits`, `hit_count`, `suppressed_count`, `overflow_count`, `hit_units[]` (paired `{"instance_id": ..., "unit_id": ...}`), `suppressed_geometry[]` (complete contour per item including outer contour and inner holes, bounding box, and area), `unused`, `unused_reason` | Waivers specifying only an assertion name must explicitly set `"unrestricted_scope": true`; supports all six target forms of 16.2.4 (including `"@<slot>/<rel_path>:<CellName>:<assert_name>"` persisted at registration time as `resolved_target`); target short-name ambiguity invalidation (judged against the full-tree reachable assertion declaration index, where an in-class `@cell` definition name is `DefClass.Method`, 16.2.4) and `max_hits == 0` deterministically set `unused == true`; a valid non-zero-quota waiver sets `unused == true` if and only if `suppressed_count == 0` and there are neither undecided quota-contention hits nor potentially matching skipped sub-assertions / `unchecked` candidates, otherwise `unused == false` |
| Three-state internal port summary and negative-layer cutting details (17.4.1–17.4.2, informative draft) | `ports.{disclaimer, counts, valid[], lost[], unknown[], render_cut_but_valid_hints[], netlist_port_compare}`; each access point includes `pin_name`, `place_index`, `layer_ld`, `rendered_layer_ld`, `label_pos`, `label_deleted`, `surviving_area`, `lost_reason`, `coverage_evidence_kind`, `split_piece_count`, `split_bbox` | `ports.disclaimer` must state explicitly that it is "based on Laylark internal pin registrations and is not equivalent to official LVS extraction"; even `valid` ports record `split_piece_count` and `split_bbox` |

## E.5 Recommended Format for External Assembly and Evaluation Configuration (`eval-config.json`)

Laylark 0.2 removes the language-level lockfile `laylark.lock.json`, global package search paths `package_search_paths`, and `package_map`; instead, the external assembly configuration `eval-config.json` (or CLI convenience flags) completely declares the mount-root topology, entry selection, single-hop symbol overrides, netlist overrides, and check options for a single evaluation run (corresponding to [Chapter 0](00-scope.md), 0.4.1; [Chapter 4](04-modules.md), 4.1–4.2, 4.5; [Chapter 5](05-cells.md), 5.7; [Chapter 12](12-external-gds.md); Chapter 14, 14.6.1; [Chapter 16](16-assertions.md), 16.5.1):

- **`production`** (optional boolean, default `false`, must not be `null`; CLI `--production` equivalently sets `true`): Enables the production delivery gate — when the entry mount root or the transitive module-loading closure (including a `single_cell` target root and process root) touches any mount root with `"maturity": "placeholder"`, the build is rejected with **`E4-10`** (attaching the dependency chain, Chapter 4, 4.1.1, 4.2.3).
- **`roots`** (required object whose keys are `root_id` strings matching `[A-Za-z0-9_][A-Za-z0-9_-]*`; duplicate keys in any JSON object report **`E4-10`**): Each root permits only the following 8 keys (the removed `md5` and `version` keys are **strictly prohibited**; unknown keys or invalid enum values report **`E4-10`**):
  - `path` (required string): Physical directory path (relative to the directory containing the configuration file or an absolute path, or relative to the current working directory when passed via CLI; must point to an existing, accessible directory, otherwise **`E4-10`**);
  - `label` (optional string or `null`): Human-readable label solely for report and diagnostic display (such as `"analog_lib@1.0.0"`), which **does not enter** module resolution, `@cell` cache keys, `arg_hash()`, or any equivalence criterion;
  - `kind` (optional string, default `"module"`, must not be `null`): `"module"` \| `"data"`; setting `"data"` enables the pure-data AST and evaluation guard of Chapter 4 (4.1.1) (permitting exact numeric values and pure-data containers while prohibiting `@cell`/`@entry`/`def`/`class`/`while`/`lambda`/non-pure-data bindings and imports from non-`"data"` roots, and prohibiting selection as an entry/single-cell/process root or redirection to a `"module"` root via `load_overrides`; violations report **`E4-10`**);
  - `maturity` (optional string, default `"release"`, must not be `null`): `"release"` \| `"placeholder"`; touching a `"placeholder"` root when `production == true` reports **`E4-10`**;
  - `visibility` (optional string, default `"public"`, must not be `null`): `"public"` \| `"private"`, used by `laylark deliver` to partition public and private delivery manifests (E.6);
  - `allow_overrides` (optional string, default `"all"`, must not be `null`): `"all"` \| `"slots"` \| `"none"`, constraining `load_overrides` rules whose `caller_root` is this root (under `laylark deliver`, all effective public roots default to `"slots"` and reject overrides targeting intra-root relative paths unless the configuration explicitly specifies `"allow_overrides": "all"`; violations report **`E4-10`**);
  - `mounts` (optional object or `null`, where omitting or explicitly writing `null` both normalize to the empty object `{}` without error; when non-`null`, shaped `{ slot -> target_root_id }`): Local cross-root slot bindings (`slot` matches `[A-Za-z0-9_][A-Za-z0-9_-]*` and `target_root_id` must be a key declared in `roots`, otherwise **`E4-10`**);
  - `gds_names` (optional ordered array or `null`, where omitting or explicitly writing `null` both normalize to the empty array `[]` without error; when non-`null`, shaped `[{"pattern": <non-empty string>, "template": <string>}, ...]`): Applies solely to default structure names of module-top-level `@cell` definitions within that `root_id`, does not propagate to downstream roots, and does not apply to in-class `@cell` methods; exact `pattern` matches take precedence, while wildcard `*` patterns match first in array order (malformed shapes, unknown keys, non-string values, or duplicate `"pattern"` entries report **`E4-10`**, and invalid `"template"` syntax reports `E11-5`).
- **Entry selection (mutually exclusive choice of two; supplying both or omitting both reports `E4-10`) and nullable configuration-key allowlist**: In this configuration, **only optional fields in the following allowlist** may be explicitly written as `null` equivalently to omitting/leaving them unspecified — `roots.<id>.label`, `roots.<id>.mounts` (normalized to `{}`), `roots.<id>.gds_names` (normalized to `[]`), `load_overrides[].caller_file`, `entry_name`, `single_cell` (may be `null` in regular entry mode to indicate single-cell entry is disabled), `single_cell.netlists.<name>.{format, section, md5}` (Chapter 5, 5.7.1; Chapter 14, 14.6.1), `single_cell.netlist_binding` (and `netmap`/`devmap` inside it, Chapter 5, 5.7.1), and `netlist_map.<name>.{format, section, md5, roots}`; **explicitly excluded** from nullable fields are `single_cell.name` (writing `null` reports `E2-2`, Chapter 5, 5.7.1), `single_cell.netlists.<name>.roots` (source/single-cell `roots` must be `list[string]`; writing `null` reports `E5-4`, Chapter 5, 5.6.2, 5.7.1; Chapter 14, 14.6.1), top-level `production`, mount-root `roots.<id>.{kind, maturity, visibility, allow_overrides}`, top-level `load_overrides` (writing `null` reports `E4-10`, Chapter 4, 4.2.3), and top-level `netlist_map` (writing `null` reports `E14-1`, Chapter 14, 14.6.1(2)):
  - Regular entry: `entry_root` (must be a key declared in `roots`), `entry_file` (canonical `.lyk` path relative to `entry_root`, which must pass physical containment and symlink-escape validation per Chapter 4, 4.1.2, otherwise **`E4-10`**), and optional `entry_name`;
  - Single-cell test entry: `single_cell: {"root": <root_id>, "file": <rel_path>, "cell": <cell_name>, "pos_args"?: [...], "args"?: {...}, "name"?: <str>, "tech": {"root": <root_id>, "file": <rel_path>, "class": <class_name>}, "dbu": ..., "grid": ..., "libname"?: ..., "units"?: ..., "gds_header"?: {...}, "netlists"?: {...}, "netlist_binding"?: {"netlist": ..., "subckt": ..., "netmap"?: {...}, "devmap"?: {...}}}` (`entry_root = single_cell.root`; deterministic load order loads `single_cell.file` first and `single_cell.tech.file` second; `tech` must be a process implementation class, `dbu` and `grid` are required, declaration shape errors follow `@entry` and report `E5-4`, `name` if supplied must be a `string` or report `E2-2`, path/locator errors as well as outer object shape and field type errors on `netlist_binding` report **`E4-10`** during configuration preflight, netlist/subcircuit/mapping semantic validation of `netlist_binding` is deferred to the synthetic entry `place(...)` commit step after the target `@cell` call finishes and reports `E14-4`, missing or cross-root unexported symbols report `E4-2`, and non-`@cell` targets report `E5-5`, Chapter 5, 5.6.2 and Section 5.7). For a regular entry, the process implementation is specified by `@entry(tech=...)` on the selected entry, and the configuration provides no separate process-implementation field.
- **`load_overrides`** (optional array): List of single-hop, non-transitive symbol-level import override rules; each rule contains `caller_root`, optional `caller_file` (omitted or `null` denotes a root-level rule, whereas a relative path denotes a file-level rule that overrides root-level rules), `from_path` (retaining the `"./"` prefix after normalization for same-root paths, or `"@<slot>/<rel>.lyk"` for cross-root paths, preventing collisions completely), `from_symbol`, `to_root`, `to_path`, and `to_symbol`. All entries (including untriggered entries) are validated in full before loading any module (violations report **`E4-10`**; `to_path` must not contain private path segments starting with `_`; duplicate normalized 4-tuples `(caller_root, caller_file_or_null, canonical_from_path, from_symbol)` report **`E4-10`**).
- **`netlist_map`** (optional object `{ logical_name -> { path, format?, section?, roots?, md5? } }`): Overrides only logical netlist names already declared in entry `@entry(netlists=...)` (or `single_cell.netlists`) via whole-entry replacement (no field-level merging with source entries, and undeclared logical names are not auto-registered); validated in full across all entries (including unmatched entries) at Step 6 of the unified seven-step pre-entry sequence even if the entry declares no `netlists` (violations report `E14-1`); `roots` authorizes external directories accessible to the main netlist file and transitive `.include`/`.lib` directives (relative paths resolve against the directory containing `eval-config.json`, or against the current working directory when passed via CLI, defaulting to `[entry_root]` when omitted; multiple roots resolving to the same physical file are deduplicated automatically, whereas hits resolving to distinct physical files report `E14-1`).
- **Other runtime options**: `gds_search_paths` (ordered list of directories), `check_tops` (optional list of logical root identifiers), `check_level` (non-negative integer `0` / `<k>` \| `"auto"` default \| `"full"`), `mode` (`"conservative"` default \| `"lenient"`), `lenient` (relaxation settings in lenient mode, with implementation-defined rules), and `resource_limits` (including geometry vertex count `max_vertices`, check expansion occurrence count `max_occurrences`, and check geometry work budget `max_check_work`, the last corresponding to CLI `--max-check-work <N>`, all non-negative integers).
- **Standalone CLI default behavior without a configuration file**: When running a single entry `.lyk` file directly without passing `eval-config.json`, the interpreter automatically constructs an implicit mount root `"workspace"` rooted at the directory containing the entry file (or a tool-specified working directory), and local slots may be mounted onto `"workspace"` via CLI `--mount <slot>=<dir>` (Chapter 4, 4.1.1).

Example 1 (fictitious 0.2 regular-entry `eval-config.json`, illustrating multi-root assembly, single-hop `load_overrides`, ordered array `gds_names`, and external `netlist_map`):

```json
{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "entry_root": "top_design",
  "entry_file": "top.lyk",
  "entry_name": "main",
  "roots": {
    "pdk_iface": {
      "path": "./pdk_iface",
      "label": "std-cmos-iface@1.0"
    },
    "pdk_28nm": {
      "path": "./pdk_28nm",
      "label": "mock28@revB",
      "mounts": {"iface": "pdk_iface"}
    },
    "analog_lib": {
      "path": "./vendor/analog_lib",
      "label": "analog_lib@1.0.0",
      "mounts": {"pdk": "pdk_iface"},
      "gds_names": [
        {"pattern": "UNIT_BIAS", "template": "ALIB_BIAS_CORE"},
        {"pattern": "*", "template": "ALIB_{name}"}
      ]
    },
    "patched_lib": {
      "path": "./patches/ota_28nm",
      "mounts": {"pdk": "pdk_iface"}
    },
    "top_design": {
      "path": "./top",
      "mounts": {"analog": "analog_lib", "pdk": "pdk_28nm"}
    }
  },
  "load_overrides": [
    {
      "caller_root": "top_design",
      "from_path": "@analog/ota.lyk",
      "from_symbol": "OTA",
      "to_root": "patched_lib",
      "to_path": "ota_fix.lyk",
      "to_symbol": "OTA"
    }
  ],
  "netlist_map": {
    "sch": {
      "path": "ota_28nm.sp",
      "format": "spice",
      "roots": ["./bench_netlists"]
    }
  },
  "gds_search_paths": ["./ip_gds"],
  "check_level": "auto",
  "mode": "conservative"
}
```

Example 2 (fictitious 0.2 single-cell test entry `single_cell` `eval-config.json`, illustrating target `@cell`, process implementation, type-tagged arguments, netlist declarations, and top-level `netlist_binding`):

```json
{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "pdk_iface": {
      "path": "./pdk_iface",
      "label": "std-cmos-iface@1.0"
    },
    "pdk_28nm": {
      "path": "./pdk_28nm",
      "label": "mock28@revB",
      "mounts": {"iface": "pdk_iface"}
    },
    "analog_lib": {
      "path": "./vendor/analog_lib",
      "label": "analog_lib@1.0.0",
      "mounts": {"pdk": "pdk_iface"}
    }
  },
  "single_cell": {
    "root": "analog_lib",
    "file": "ota.lyk",
    "cell": "OTA",
    "pos_args": [],
    "args": {
      "w": {"kind": "num", "value": "4"},
      "nf": {"kind": "int", "value": 4}
    },
    "tech": {
      "root": "pdk_28nm",
      "file": "impl.lyk",
      "class": "Mock28"
    },
    "dbu": {"num": "1", "den": "1000", "text": "0.001"},
    "grid": {"num": "1", "den": "200", "text": "0.005"},
    "libname": "ota_ut",
    "gds_header": {},
    "netlists": {
      "sch": {"path": "ota_tb.sp", "format": "spice"}
    },
    "netlist_binding": {
      "netlist": "sch",
      "subckt": "ota_top",
      "netmap": {"inp": "vinp", "inn": "vinn"},
      "devmap": {}
    }
  },
  "netlist_map": {
    "sch": {
      "path": "ota_28nm.sp",
      "format": "spice",
      "roots": ["./bench_netlists"]
    }
  },
  "check_level": "full",
  "mode": "conservative"
}
```

## E.6 OpenPDK Public/Private Split Delivery Manifests (`delivery-manifest.public.json` / `delivery-manifest.private.json`)

For same-source builds and delivery audits spanning open-source/public design layers and protected process-implementation layers (Chapter 4, 4.1.1; E.5), the CLI delivery command `laylark deliver --config <eval-config.json> --out-dir <DIR> [--public-root <ID>]... [--private-root <ID>]... [--production] [--check ...]`, in addition to writing the standard build deliverables (`layout.gds`, `structure-manifest.json`, `check-evidence.json`, `eval-report.json`, and `check-report.json` when `--check` is enabled), generates a pair of public/private split **SHA-256** delivery manifest files under `<DIR>`:

1. **Effective public-root partitioning and override safety preflight**:
   - Mount roots are partitioned into public and private roots by `roots.<id>.visibility` (default `"public"`); CLI `--public-root <ID>` and `--private-root <ID>` may explicitly override the classification for a single delivery run (passing the same `root_id` to both flags or referencing a root absent from `roots` is rejected);
   - Across all effective public roots, `laylark deliver` enforces a `@slot` override guard prior to evaluation: unless that root explicitly declares `"allow_overrides": "all"` in `eval-config.json`, any `load_overrides` entry targeting an intra-root relative path inside that public root (as opposed to a declared `@<slot>/...` slot) reports **`E4-10`** during preflight;
   - All identifiers and relative paths in both manifests pass host-absolute-path redaction checks (any host absolute path shaped `/...`, `\\...`, or `<Drive>:/...` is uniformly redacted to `"[redacted]"`; external files resolved from `gds_search_paths` and `netlist_map` search roots are placed into the private manifest and identified under logical root names `"gds_search:<idx>"` / `"netlist_search:<idx>"`, never leaking private root names, private filenames, override mappings, or host directory paths into the public manifest).
2. **Public delivery manifest `delivery-manifest.public.json`** (for public repositories, collaborators, and same-source reproducibility verification):
   ```text
   {
     "schema": "laylark.delivery_manifest.public",
     "schema_version": "0.2",
     "production": true,
     "has_placeholders": false,
     "public_roots": [
       {"id": "pdk_iface", "kind": "module", "maturity": "release", "loaded": true},
       {"id": "top_design", "kind": "module", "maturity": "release", "loaded": true}
     ],
     "public_files": [
       {"root": "pdk_iface", "file": "iface.lyk", "kind": "lyk", "bytes": 412, "sha256": "<64-hex>"},
       {"root": "top_design", "file": "top.lyk", "kind": "lyk", "bytes": 628, "sha256": "<64-hex>"}
     ],
     "private_boundary_summary": {
       "private_root_count": 1,
       "private_file_count": 2,
       "configured_override_count": 1,
       "active_override_count": 1,
       "private_closure_sha256": "<64-hex>"
     },
     "outputs": {
       "layout_gds": {"bytes": 2048, "sha256": "<64-hex>"},
       "structure_manifest_sha256": "<64-hex>",
       "check_evidence_sha256": "<64-hex>"
     }
   }
   ```
   Here `private_boundary_summary.private_closure_sha256` computes a deterministic SHA-256 commitment digest over `(index, category, sha256)` of all private input files together with the full key-value fields, `active` trigger status, and `target_sha256` of all normalized `load_overrides` entries, cryptographically binding the protected process/patch closure depended upon by this delivery without exposing any private paths or symbol names.
3. **Protected private delivery manifest `delivery-manifest.private.json`** (for internal archival and audit within controlled signoff environments):
   ```text
   {
     "schema": "laylark.delivery_manifest.private",
     "schema_version": "0.2",
     "production": true,
     "has_placeholders": false,
     "private_roots": [
       {"id": "foundry_impl", "kind": "module", "maturity": "release", "loaded": true, "allow_overrides": "all"}
     ],
     "private_files": [
       {"root": "foundry_impl", "file": "impl.lyk", "kind": "lyk", "bytes": 1536, "sha256": "<64-hex>"},
       {"root": "gds_search:0", "file": "macro_a.gds", "kind": "gds", "bytes": 4096, "sha256": "<64-hex>"}
     ],
     "load_overrides": [
       {
         "caller_root": "top_design",
         "caller_file": null,
         "from_path": "@pdk/impl.lyk",
         "from_symbol": "MockTech",
         "to_root": "foundry_impl",
         "to_path": "impl.lyk",
         "to_symbol": "FoundryTech",
         "active": true,
         "target_sha256": "<64-hex>"
       }
     ],
     "outputs": {
       "layout_gds": {"bytes": 2048, "sha256": "<64-hex>"},
       "structure_manifest_sha256": "<64-hex>",
       "check_evidence_sha256": "<64-hex>"
     }
   }
   ```
   Here `load_overrides[].active` is determined strictly from import dependency edges actually resolved and hit by the evaluator during this run (rather than guessing merely from whether the target file happened to be loaded via some other path); untriggered entries set `active` to `false`.
