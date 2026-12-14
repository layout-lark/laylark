# 附录 E　交付格式（资料性）

第 11 章与第 17 章规定了结构清单、非输出检查证据与两类报告必须包含的**语义内容**，但未将具体序列化格式锁定为 0.1 强制规范（第 17 章 17.1.1）。本附录提供一组推荐的 **UTF-8 JSON** 交付模式，覆盖解释器输出交付物、检查器输入证据包、求值与检查报告，以及锁定文件与求值配置，并按第 11 章 11.6 与第 17 章 17.2–17.5 建立“必需语义内容 → 推荐 JSON 键”对照表。本附录在 0.1 中为**资料性**推荐；待第二个独立实现完成互通验证后，可在后续版本中将其中核心模式（尤其是检查证据包）升格为规范性交换格式。

## E.1 通用 JSON 编码约定

推荐全部 JSON 交付文件遵循以下统一编码约定，避免浮点精度损失与原始 GDS 字节损毁：

- **版本标记**：每个顶层 JSON 对象均携带 `"schema"` 与 `"schema_version": "0.1"` 字段（独立检查器读入证据文件时先核对受支持的 `schema_version`，版本不受支持或结构缺失按无效证据工具错误拒绝，退出码 `4`，第 17 章 17.7.1）；
- **精确有理数**：所有精确有理坐标、面积、阈值与 `dbu` 统一表示为对象 `{"num": "<十进制整数串>", "den": "<正十进制整数串>", "text": "<2.3.2 规范写法>"}`（大整数用字符串表示以避免 JSON 解析器 IEEE-754 53 位截断；`text` 字段便于人工阅读）；
- **原始 GDS 逻辑字节编码（覆盖全部合法值，含内嵌 NUL 的合法 UTF-8，第 10 章 10.4.3）**：GDS 中的原始 `STRNAME`/`STRING`/`PROPVALUE`/`LIBNAME` 逻辑字节序列统一采用二选一编码：
  - **`{"bytes_hex": "<小写十六进制>"}`**：通用编码，**允许表示任意合法逻辑字节序列**——既覆盖非 UTF-8 原始字节，也覆盖**合法 UTF-8 但内含 NUL 字节**的逻辑字节串（例如第 10 章 10.4.3 的逻辑字节 `41 00 00` 写作 `{"bytes_hex": "410000"}`）；
  - **`{"utf8": "..."}`**：可读简写，仅用于**不含 NUL 字节的合法 UTF-8** 逻辑字节序列；
  - 两种编码所承载的均为**逻辑字节序列**（不含 GDS 偶数字节对齐补齐零）；实际写出 GDS 记录时的偶字节补齐零（如将逻辑字节 `41 00 00` 编码为 4 字节 GDS 载荷 `41 00 00 00`）由 GDS 编码器按 10.4.3 处理；
- **摘要**：全部摘要（包内容哈希、源输入与产物摘要、前导库标识等）都是 MD5，统一写成 32 位小写十六进制字符串，键名中用 `md5` 标明；
- **几何点集序列化**：二维 `Region` 按第 6 章 6.3.4–6.3.5 规范轮廓序列化为连通块数组 `[{"outer": [[x, y], ...], "holes": [[[x, y], ...], ...]}]`；线段违例标记为 `{"kind": "segment", "p": [x1, y1], "q": [x2, y2]}`，孤立点标记为 `{"kind": "point", "p": [x, y]}`。

## E.2 结构清单与 `hcell`/黑盒输入（`structure-manifest.json`）

对应第 11 章 11.6 节与第 17 章 17.2.5，供下游 LVS/DRC 签核脚本生成 `hcell` 表、黑盒表、诊断 `E11-7` 冲突及回溯改名来源。结构名没有兼容改名模式：新生成或显式改写的结构名由第 11 章唯一确定，导出工具为其他目标另行构造的替代名属于导出工具自己的记录，不进入本清单。每条母版记录同时包含 `@cell` 生成实参快照 `args`、合并次数 `merge_count`、逐引用放置数组 `referencing_placements`（每处引用单列自身 `netlist_subckt`，使同一母版若被两处放置分别指向 `subckt` `A` 与 `B` 时可按 11.6.2 完整列出冲突来源，而不局限于单个母版级字段），以及同名合并时比较的对外字段 `merge_fields`。

**放置序号（`place_seq`）**：`referencing_placements[].place_seq` 与证据包（E.3）`placements[].place_seq` 都是第 8 章 8.2.5 的动态放置序号：父结构当次生成里的全部 `place(...)` 调用按实际调用顺序编号，从 0 起，循环里的每次调用各有一个号，不按语句分别计数。同一记录中的 `loc` 是该次 `place(...)` 调用的源码位置，供人阅读。

**同名合并比较的对外字段（`merge_fields`，第 11 章）**：由本语言生成的同名 cell，只有 GDS 几何等价且全部对外字段一致时才合并。`merge_fields` 记录语言定义的对外字段：结构外框（`bbox`，含显式 `set_bbox(box)` 末次声明向外取整后的 `declared_bbox`）、阻挡区与特殊层图形（`obstruction(layer, shape)` 与全部非输出特殊层 `L <= -1` 上的图形，按层比较精确点集）、公开锚点（`anchor(name, target)`），以及按引脚名分组的 pin 声明——每个引脚名对应一个按该 cell 内 `place` 顺序排列的元组，每个元素是该次放置的 pin 所声明的 `layer`、`shape`、`label_pos`、`direction`、`use`（声明值，不是负片切割后的几何；按引脚名比较有序元组、锚点仍为合并字段）；`label_pos` 即使对应标签已被负片删除也照常比较。`@cell(..., check_flatten=False)` 不属于 `merge_fields`（仅 `check_flatten` 不同不触发 `E11-1`，但记入 `check-evidence.json` 每个逻辑生成的必填字段并参与 11.5.1 选顶标注语义等价核对 `E11-6`）。LEF 的 `PORT` 分组、`CLASS`、`SITE`、`SYMMETRY`、`ORIGIN`、`FOREIGN` 由 LEF 导出器及其导出配置决定，不是清单中的合并比较字段；原 `symmetry` 字段已随 `symmetry()` 删去。

**顶层网表绑定（`top_netlist_binding`）**：记录入口 `place(..., subckt=...)` 绑定的网表名与子电路名、`netmap` 与 `devmap`；`params` 只记录按源方言求得的原始参数（即 `.params[...]` 的键值），不归一化出 `"m"` 等倍率键；需要记录并联份数时另列 `.count` 的值（第 14 章）。

1. **示例一：由本语言生成的母版与合并比较字段**（虚构层号与尺寸；`layer` 写作底层 `(L, D)` 编号）：

```json
{
  "schema": "laylark.structure_manifest",
  "schema_version": "0.1",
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
      "final_strname": {"utf8": "NMOS_W2000_NF4"},
      "source_kind": "generated",
      "merge_count": 2,
      "logical_generations": [
        {
          "gen_id": "gen:12",
          "package": "analog_lib@1.0.0",
          "module": "mos.lyk",
          "cell": "NMOS",
          "args": {
            "w": {"num": "2", "den": "1", "text": "2"},
            "nf": {"num": "4", "den": "1", "text": "4"}
          },
          "effective_rename_env": {}
        }
      ],
      "referencing_placements": [
        {
          "parent_gen_id": "gen:0",
          "place_seq": 0,
          "loc": {"file": "top.lyk", "line": 42, "col": 5},
          "netlist_inst": "X1",
          "netlist_subckt": "nmos_unit"
        },
        {
          "parent_gen_id": "gen:0",
          "place_seq": 1,
          "loc": {"file": "top.lyk", "line": 43, "col": 5},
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

2. **示例二：外部 GDS 结构的原名保留与显式改名**：设虚构文件 `ip/legacy.gds` 只含一个结构，原名 `A.B`。入口先以 `gds_file("ip/legacy.gds", root="A.B", layers=m)` 引用一次（未改名、未加前缀，保留原名 `A.B`），再以 `gds_file("ip/legacy.gds", root="A.B", rename={"A.B": "A_B"}, prefix="IP_", layers=m)` 引用一次（完整新名 `IP_A_B` 按第 11 章检查通过）；若只加前缀 `IP_` 而不改名，`IP_A.B` 报 `E11-3`。下例只列这两个外部母版，省略顶层母版 `TOP` 的记录：

```json
{
  "schema": "laylark.structure_manifest",
  "schema_version": "0.1",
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
      "final_strname": {"utf8": "A.B"},
      "source_kind": "external",
      "merge_count": 1,
      "logical_generations": [
        {"gen_id": "gen:1", "external_path": "ip/legacy.gds", "original_strname": {"utf8": "A.B"}}
      ],
      "referencing_placements": [
        {"parent_gen_id": "gen:0", "place_seq": 0, "loc": {"file": "top.lyk", "line": 12, "col": 5}}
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
        {"parent_gen_id": "gen:0", "place_seq": 1, "loc": {"file": "top.lyk", "line": 14, "col": 5}}
      ],
      "hcell_subckt": null,
      "external_sources": [
        {"path": "ip/legacy.gds", "original_strname": {"utf8": "A.B"}, "rename": {"A.B": "A_B"}, "prefix": "IP_"}
      ]
    }
  ]
}
```

## E.3 非输出检查证据包（`check-evidence.json`）

对应第 17 章 17.5.1 与第 14 章，由合规解释器随输出 GDS 一并交付给独立检查器，承载所有未写入 GDS 二进制流的逻辑语义证据。0.1 的证据包不含豁免的版本绑定，不含引脚的接入模式、是否放置金属、用户侧附加属性或本层裁剪标志，**亦不再交付预聚合缓存字段 `interface_summary`**。特别注意四点无损重建与前置校验要求：

1. **必填 `cell_source`、`check_flatten`、`declared_bbox`、`content_envelope` 与不透明记录及自底向上包络完整性前置校验（第 5 章 5.2.3、第 8 章 8.5、第 11 章 11.5.1、第 16 章 16.2.4、16.5.1、17.5.1(1)–(2)、17.7.1）**：随内置外框层 `BOUNDARY` 与 `boundary_output` 的移除，不再需要原同号输出消歧字段；证据为每个逻辑生成条目**必填**记录四项元数据键——**`cell_source`**（产生该生成的 `@cell` 词法定义来源对象 `{"package": ..., "module": ..., "cell": ...}`，类内 `@cell` 方法的 `"cell"` 为 `"DefClass.Method"`；外部 `gds_file` 结构必须显式为 `null`，不得省略该键）、布尔字段 **`check_flatten`**（取 `@cell(..., check_flatten=False)` 生效布尔值；**外部 `gds_file` 结构的 `check_flatten` 必须为 `false`**，否则判为 `invalid_evidence`）、显式 `set_bbox` 外取整后的 **`declared_bbox`**（未声明时显式为 `null`，不得省略该键）、按层的实际几何内容包络 **`content_envelope`**（对象，必含 `"overall"` 与 `"by_layer"` 数组，可超出 `declared_bbox`；某层仅有 `TEXT` 或零面积图形时该层条目 `bounds` 为 `null` 且不贡献外框，全生成无非空层包络时 `overall` 为 `null`，`by_layer` 可为空数组或仅含 `bounds: null` 条目；不可算包络显式写 `"unknown"`；**停止交付 `interface_summary`**），以及全部非输出特殊层（`L <= -1, 0 <= D <= 65535`）几何、看不透图形记录 `opaque_shapes` 与本结构自身直接放置归属（供 `sel.own` 与 `scope="own"` 使用）。**独立检查器在运行任意 `check_level`（含 `0`、`<k>`、`"auto"`、`"full"`）之前，必须先校验 `opaque_shapes` 与输出 GDS 母版中的普通层不透明记录完整一致（缺失、清空或篡改 `opaque_shapes` 立即报 `invalid_evidence` 退出码 `4`，严禁静默丢弃 GDS 不透明记录），并沿逻辑生成 DAG 自底向上校验全部有限 `content_envelope` 边界框**：逐层核验每个非 `"unknown"` 的边界框（及 `null` 空包络）完整覆盖该生成自身在输出 GDS 母版上的直接正面积记录、`non_output_layers`（或 `special_layer_shapes`）中非文字有面积图形、看不透面积包络（`opaque_shapes`；含全平面无界图形的层不得记为有限框或 `null`），以及**全部子 `SREF`/`AREF` 引用不仅按物理几何、而且按子生成在证据中声明的 `content_envelope` 经该放置变换后的包络**（子层声明包络为 `"unknown"` 时父层对应层与 `overall` 不得伪报为有限框或 `null`；子层声明包络为有限外扩盒时父层有限框仍须完整覆盖变换后的该子声明盒），且 `overall` 完整覆盖 `by_layer` 全部非空层边界框；若 `cell_source`、`declared_bbox`、`check_flatten`（含外部 GDS 非 `false`）或 `content_envelope` 缺失、类型非法、`overall` 为 `null` 却含 `bounds != null` 条目、`opaque_shapes` 与 GDS 失配或前置包络覆盖校验失配，必须立即按损坏证据 `invalid_evidence`（退出码 `4`）拒绝，置报告 `completed = false`、未算完计数标 `"unknown"`，严禁信任未校验的虚假空包络；
2. **连通规则表 `connectivity_rules` 的 `stop`/`within`/`pin_map` 与共享派生层 DAG 局部引用（第 15 章 15.1.2、17.5.1(7)）**：`connectivity_rules` 保存 `conductors`、`derive`、`connect`（含可选规则级 `stop`、`within`）、表级 `stop` 与表级 `pin_map`。为满足 17.5.1(7) 防止菱形共享匿名派生层子表达式指数级树展开的要求，推荐在**每棵顶层序列化层表达式内部**对首次完成的匿名运算节点 `{"op": ..., "args": [...], "distance"?: [...]}` 按后序完成次序从 `0` 起隐式编号，同一顶层表达式内再次命中同一结构等价匿名节点时编码为局部回指对象 `{"expr_ref": <int>}`（无共享的普通表达式树不产生任何额外字段；该键属本资料性附录的推荐 JSON 表示，其索引作用域严格局限于单棵顶层序列化表达式之内，不跨表达式共享；独立检查器解码时若遇到非整数、负数、越界或前向/成环的 `expr_ref`，必须按损坏证据工具错误 `invalid_evidence` 退出码 `4` 拒绝，置报告 `completed = false`、未知量标 `"unknown"`）；
3. **阵列放置 `AREF`（含逐元素身份）与摊平复制引用 `flatten_copy`**：保存 `cols`、`rows`、三个原生点 `p0`/`p1`/`p2`（精确有理坐标）、逐元素 `(col, row)` 的逻辑实例身份与网表映射，以及由 `place(..., flatten=True)` 复制进来的下层引用的 `flatten_copy` 序号（第 16 章 16.1.3）；
4. **完整源输入摘要、断言/豁免快照与未执行断言语句**：一并承载全部工作区源码、显式版本包、传递网表与外部 GDS 的 MD5 摘要，以及全部 10 类规范性断言与豁免的登记快照和未执行语句清单。

```json
{
  "schema": "laylark.check_evidence",
  "schema_version": "0.1",
  "gds_md5": "<32-hex>",
  "effective_dbu_um": {"num": "1", "den": "1000", "text": "0.001"},
  "effective_grid_um": {"num": "1", "den": "200", "text": "0.005"},
  "eval_mode": "conservative",
  "bound_tech_impl": {
    "package": "mock180",
    "version": "revA",
    "md5": "<32-hex>",
    "class": "Mock180",
    "source": "entry"
  },
  "source_inputs": {
    "workspace_sources": [
      {"rel_path": "top.lyk", "lang_version": "0.1", "md5": "<32-hex>"}
    ],
    "packages": [
      {"name": "analog_lib", "version": "1.0.0", "md5": "<32-hex>"}
    ],
    "netlists": [
      {
        "logical_name": "main",
        "dialect": null,
        "participating_dialects": ["spice", "cdl"],
        "files": [
          {"rel_path": "netlist/top.sp", "md5": "<32-hex>"},
          {"rel_path": "netlist/sub.sp", "md5": "<32-hex>"}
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
      "cell_source": {"package": null, "module": "top.lyk", "cell": "AMP_TOP"},
      "check_flatten": false,
      "declared_bbox": null,
      "content_envelope": {
        "overall": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                    [{"num":"18","den":"1","text":"18"}, {"num":"8","den":"1","text":"8"}]],
        "by_layer": [
          {"layer": [20, 0], "bounds": [[{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
                                        [{"num":"18","den":"1","text":"18"}, {"num":"8","den":"1","text":"8"}]]}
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
          "loc": {"file": "top.lyk", "line": 42, "col": 5},
          "target_gen_id": "gen:12",
          "kind": "SREF",
          "transform": {"x": {"num":"0","den":"1","text":"0"}, "y": {"num":"0","den":"1","text":"0"}, "orient": "R0", "opaque": false},
          "netmap": {"g": "INP"},
          "devmap": {},
          "netlist_inst": "X1"
        },
        {
          "place_seq": 1,
          "loc": {"file": "top.lyk", "line": 45, "col": 5},
          "target_gen_id": "gen:15",
          "kind": "AREF",
          "transform": {"orient": "R0", "opaque": false},
          "aref": {
            "cols": 3,
            "rows": 2,
            "p0": [{"num":"0","den":"1","text":"0"}, {"num":"0","den":"1","text":"0"}],
            "p1": [{"num":"6","den":"1","text":"6"}, {"num":"0","den":"1","text":"0"}],
            "p2": [{"num":"0","den":"1","text":"0"}, {"num":"4","den":"1","text":"4"}],
            "element_bindings": [
              {"col": 0, "row": 0, "netmap": {"a": "N0"}, "netlist_inst": "U<0>"},
              {"col": 1, "row": 0, "netmap": {"a": "N1"}, "netlist_inst": "U<1>"}
            ]
          }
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
          "loc": {"file": "top.lyk", "line": 50, "col": 5},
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
          "loc": {"file": "top.lyk", "line": 52, "col": 5},
          "reason": "abstract hard IP power grid; review before swapping the macro",
          "target": "no_outside_m2",
          "cls": null,
          "params": null,
          "region": null,
          "path": null,
          "max_hits": 2
        }
      ]
    }
  ],
  "unexecuted_assertions": [
    {"loc": {"file": "top.lyk", "line": 68, "col": 9}, "cls": "keepout", "name": "debug_keepout"}
  ],
  "external_gds_provenance": [
    {
      "gen_id": "gen:99",
      "source_root": "HARD_IP_A",
      "path": "ip/hard_a.gds",
      "md5": "<32-hex>"
    }
  ],
  "netlist_snapshots": []
}
```

字段说明：`eval_mode` 为本次求值模式（`"conservative"` \| `"lenient"`，第 0 章 0.4.3）；`bound_tech_impl` 记录本次绑定的实现类及其包内容哈希 `md5`：`source` 为 `"entry"` 时是所选入口以 `@entry(tech=...)` 指定的实现类；为 `"run_config"` 时是单 cell 测试入口从该次运行的求值配置取得的类，它同样必须是实现类（第 5 章 5.7 节、第 18 章）；`generations[].cell_source` 为必填定义来源字段（本语言生成记录所属包/版本、模块路径与顶层 `@cell` 名或类内定义名 `DefClass.Method`，外部 `gds_file` 结构必须为 `null`），`generations[].check_flatten` 为必填布尔字段，记录该逻辑生成生效的 `@cell(..., check_flatten=False)` 取值（外部 `gds_file` 结构必须为 `false`，否则 `invalid_evidence`，第 5 章 5.2.3、第 16 章 16.5.1、第 17 章 17.5.1），`generations[].declared_bbox` 为必填显式外框键（未声明为 `null`），`generations[].opaque_shapes` 须与输出 GDS 母版普通层不透明记录完整一致；`external_gds[].found_in` 记录实际命中位置（`{"kind": "caller_dir"}` 表示写下该调用的 `.lyk` 文件所在目录，`{"kind": "search_path", "index": n}` 表示解释器搜索路径列表的第 `n` 项，从 `0` 起计），`md5_expected` 为调用声明的 `md5`（未声明为 `null`）；`netlists[].dialect` 为入口配置声明的方言名，省略 `"format"` 时为 `null`（报告中写作“未声明”），此时 `participating_dialects` 列出参与比较的标准方言，未列出的方言因无法读取而不参与（第 14 章 14.1.4）；`pins` 按引脚名与放置顺序列出每个接入点的声明值，`shape` 与 `label_pos` 至少一项非空，`rendered_layers` 为工艺实现渲染写入的实际层（例中标签写在虚构的独立标签层 `(20, 10)`）；`connectivity_rules` 为工艺实现类的 `connectivity` 属性按第 15 章规范化后的规则表（含 `stop`、`pin_map`、规则级 `stop`/`within` 及按需保持共享 DAG 的后序局部回指 `expr_ref`），该属性为 `None` 时 `connectivity_rules` 与 `connectivity_md5` 均为 `null`；`assertions` 与 `waivers` 承载全部 10 类规范性断言与豁免登记快照。

## E.4 求值报告与断言检查报告（`eval-report.json` / `check-report.json`）

下表将第 17 章 17.2–17.4 节与第 19 章 19.5.2 规定的全部必需内容逐项映射至推荐 JSON 键（JSON 仅作推荐交付格式，满足 17.1.1；第 17 章 17.4 端口检查属资料性草案，对应行仅供实现端口检查时参考）：

### E.4.1 求值报告（`eval-report.json`，对照第 17 章 17.2 节）

| 17.2 节必需内容 | 推荐 JSON 键 | 阶段哨兵与必填说明 |
| --- | --- | --- |
| 解释器标识与版本号（17.2.1(1)） | `tool.name`、`tool.version` | 必填字符串 |
| 选定入口标识与单 cell 实参（17.2.1(1)） | `entry.kind`（`"entry"` \| `"single_cell"`）、`entry.selection_mode`、`entry.target`、`entry.args`、`entry.failed_before_load` | 入口加载前失败时明示失败阶段 |
| 绑定的工艺实现、前导库标识、显式包、锁定校验、根工作区 `.lyk` 清单（17.2.1(2)） | `inputs.bound_tech_impl.{package, version, md5, class, source}`、`inputs.prelude.md5`（附录 I I.4.1，0.1 为 `"5ed1f90002c14c8cc21ba981302bcc17"`）、`inputs.packages[]`、`inputs.lockfile_check`、`inputs.workspace_sources[]` | 每次运行恰好绑定一个实现，`bound_tech_impl` 不为 `null`；入口加载前即失败、尚未确定实现时标 **`"not_applicable"`**；源文件读取失败标 `"read_failed"` 并附诊断 |
| 外部输入与三份输出产物摘要（17.2.1(3)） | `inputs.netlists[]`（含 `dialect`、`participating_dialects`）、`inputs.gds_search_paths[]`、`inputs.external_gds[]`；`outputs.gds_md5`、`outputs.structure_manifest_md5`、`outputs.check_evidence_md5` | 求值失败/中止时三份产物摘要一律标 **`"not_generated"`**（绝不填 `0` 或空串）；输入读取失败标 **`"read_failed"`** |
| 五项“由实现定义”实际取值（17.2.2） | `implementation_defined.{supported_lang_versions, loaded_file_versions, resource_limits, boundary_split_algo, lenient_rules, netlist_dialects, adapter_diagnostic_ids}` | 全部 5 项齐备；保守模式下 `lenient_rules` 标 `"not_applicable"` |
| 求值模式与实际放宽（17.2.3(1)） | `modes.eval_mode`（`"conservative"` \| `"lenient"`）、`modes.lenient.{settings, equivalence_excluded, counts.{placement_rounding, readback_rounding, gds_unmapped_drop, netlist_rounding, measure_global_grid}, events[]}` | 宽松模式下五类计数齐备（未发生记 `0`），`equivalence_excluded == true`，`events[]` 逐次列位置；离网舍入事件另含原精确值与舍入后网格值 |
| `dbu`、`GRID` 与 `UNITS` 原始 16 字节及解码值（17.2.3(2)） | `units.effective_dbu_um`、`units.effective_grid_um`、`units.source`（固定为 `"entry"`，单 cell 测试为 `"eval_config"`）、`units.gds_units.{raw_hex_16b, user_unit_per_dbu, meters_per_dbu}` | 入口加载前失败 `effective_dbu_um` 与 `effective_grid_um` 都标 **`"not_applicable"`**；未产出 GDS 时 `gds_units` 标 **`"not_generated"`** |
| 未写出的非输出特殊层清单（17.2.3(3)） | `modes.skipped_non_output_layers[]` | 未达输出阶段标 **`"not_generated"`** |
| 外部 GDS 双层统计表（17.2.4） | `external_gds.source_files[]`（按实际选中文件去重，含 `path`、`found_in`、`md5`、`src_dbu`、`md5_expected`、`md5_ok`，或 `"read_failed"`/`"unavailable"`）、`external_gds.reference_contexts[]`（按 4 元组配置键分列，含 `call_sites[]`、`reuse_count`、`root`、`used_entries[]`、`dropped_entries[]`，丢弃原因 `"explicit_none"` \| `"lenient_auto_drop"`） | 不同配置键绝不混并 |
| 结构母版摘要与按调用试生成清单（17.2.5） | `masters_summary.{master_count, output_roots[], merge_count}`、`trial_generations[]`（按源码生成调用单列，不去重，含 `cell_source`/`loc`/`candidate_strname`/`skipped_decl_counts`） | 冷热复用均须按源码调用单列 |
| 未执行断言语句与求值终止状态（17.2.6） | `unexecuted_assertions.{workspace_items[], package_summaries[]}`、`status`（`"ok"` \| `"error"` \| `"resource_abort"`）、`completed`、`diagnostics[]`（仅承载导致求值终止的基本错误/适配器错误/资源中止诊断，含 3.6.3 上下文与资源中止热点位置；成功运行时恒为 `[]`） | 失败/中止时 `completed == false` |
| 非阻断运行期警告：标签删除、pin 渲染被切、`int(num)` 整数强转与 `set_bbox` 重复声明（17.2.7） | `warnings.label_deleted.{enabled, items[]}`、`warnings.pin_render_cut.{enabled, items[]}`（每条含 `strname`、`gen_id`、`pin_name`、`place_index`、`layer_ld`、注册点或切前外框、`surviving_area`、`fully_cut`、可选 `negative_locs`）、`warnings.int_from_num.{enabled, items[]}`（每条按全局动态发生顺序记录，含 `loc`、`phase`（`"module_load"` \| `"entry"` \| `"cell"`）、`gen_id`、`strname`、`value`（E.1 精确整数对象））、`warnings.bbox_redefined.{enabled, items[]}`（每条按全局动态发生顺序记录同次生成第二次起的有效 `set_bbox`，固定含 `loc`、`previous_loc`、`gen_id`、`strname`、`previous_bbox`、`new_bbox`——后两者均为两点嵌套数组 `[[xmin, ymin], [xmax, ymax]]` 承载未取整原始 `Box` 的 E.1 精确有理数，绝不使用扁平四元组或单字段 `"bbox"`）；**全部警告均不重复写入 `diagnostics[]`**，`status` 为 `"error"` 或 `"resource_abort"` 的未完成运行亦保留终止前已产生的 `items` | 未启用的类别 `enabled == false`（新读者读缺少新增分类键的旧报告须按未采集/未启用处理，不得当作已启用零触发；旧读者须允许未知警告子键方兼容），不得以空 `items` 冒充“未发生”；全部启用且无告警运行时四类 `items` 均为空数组 `[]` |

### E.4.2 断言检查报告（`check-report.json`，对照第 17 章 17.3–17.4 节与第 19 章 19.5.2）

报告顶层对象携带 `"schema": "laylark.check_report"`、`"schema_version": "0.1"`、本次运行的统一检查层级 **`"check_level"`**（非负整数 `0` / `1` / `<k>`、默认 `"auto"` 或 `"full"`；不再使用 `check_mode`）、`check_level == "auto"` 时的实现策略元数据 `"auto_policy"`（`{name, version, thresholds}`）、顶层 `"completed"` 标志及按检查顶层严格隔离的 `"tops"` 数组（对每个检查顶层输出一份独立对象，严禁混并不同检查顶层）：

| 17.3–17.4 / 19.5.2 必需内容 | 推荐 JSON 键 | 关键字段与哨兵说明 |
| --- | --- | --- |
| 禁止误导性签核声明（17.6.1） | `disclaimer` | 固定声明“本检查为设计意图级早筛，不替代官方 DRC/LVS 签核” |
| 检查顶层、选定方式、检查层级 `check_level` 与 `"auto"` 策略/展开摘要（17.3.1(1)、16.5.1） | 报告根与 `tops[].summary.check_level`（非负整数 `0` / `<k>` \| `"auto"` 默认 \| `"full"`）、`tops[].check_top.{final_strname, logical_root_id, selection_mode}`；`check_level == "auto"` 时必填 `auto_policy.{name, version, thresholds}` 与 `tops[].auto_expansion_summary.{expanded_generations, truncated_placements, max_expanded_depth}` | `selection_mode`: `"default_all_roots"` \| `"config_selected"`；非 `"auto"` 层级下 `auto_policy` / `auto_expansion_summary` 可为 `null` 或 `"not_applicable"` |
| 五项检查输入摘要绑定（17.3.1(2)） | `inputs_md5.{gds, check_evidence, connectivity, netlists, external_waivers}` | 未提供/缺失标 `"not_provided"` 或 `"missing"`，绝不填空串 |
| 完成标志、主动跳过计数、截断计数与覆盖范围（17.3.1(3)、17.3.2） | `completed`、`diagnostics[]`、`summary.{check_level, expected_instances, completed_instances, unvisited_instances, skipped_subcell_assertions, abort_location, unexecuted_statements, covered_classes[], covered_named_assertions[], state_counts}` | `skipped_subcell_assertions`（非 `"full"` 层级 `0`、`<k>`、`"auto"` 下主动跳过的全树子结构断言实例数，`"full"` 下为 `0`）与 `unvisited_instances`、`unexecuted_statements`、`state_counts` 严格分栏；枚举或自底向上包络前置校验完成前因 `resource_abort`/`invalid_evidence` 中止时 `completed == false` 且未知计数标 **`"unknown"`**；**检查期确定混网 `E16-2` 中止该顶层时**：仅该顶层 `completed == false`、`diagnostics` 记 `E16-2`、`completed_instances == 0`、`unvisited_instances == expected_instances`，且必填 `state_counts` 保留四键全零 `{"satisfied": 0, "violation": 0, "unchecked": 0, "waived": 0}`，其余健康顶层保留 `completed == true` 与真实计数 |
| 按断言语句汇总（17.3.2） | `by_statement[]`（`loc`/`name`/`cls`/`exec_count`/`instance_count`/`skipped_count`/`state_counts`/`unvisited_count`/`unexecuted`） | `exec_count`（按本检查顶层可达逻辑生成计）与 0 次执行的 `unexecuted` 语句在所有 `check_level` 下严格一致；`skipped_count` 按完整展开放置树子实例（含 `AREF` `cols * rows` 重数）统计非 `"full"` 主动跳过数 |
| 逐断言实例明细（17.3.3、19.5.2 第 2–5、7 组） | `instances[]`：`instance_id`（含 `flatten_copy`）、`cls`、`name`、`effective_params`、`status`、`selected_exact`、`selected_interval` / `selected_unknown`、`empty_selection_kind`、`dangling_declarations`、`confirmed_violation_count`、`unwaived_violation_count`、`violations[]`（含 `unit_id`、`bbox`、`area`、完整 `outer`/`holes` 或线段/孤立点几何、或无位置判别键）、`unchecked_scope`（含非空 `reason` 与 `sources[]` 看不透/未展开子结构放置/配额竞争来源；混合态 `violation`、已豁免但余 `unchecked` 及有限配额竞争 `unchecked` 同样必填）、`waived_by[]` | `selected_exact` 未知时标 `"unknown"`（有限对象集合同步给 `selected_interval`），绝不填 `0`；`unwaived_violation_count` 计未被确定压制的已证实违例数 |
| 豁免审计与被压完整几何（17.3.4、19.5.2 第 6 组） | `waivers[]`：`waiver_id`、`loc`、`target`、`cls`、`params`、`reason`、`scope.{region, path, unrestricted_scope}`、`max_hits`、`hit_count`、`suppressed_count`、`overflow_count`、`hit_units[]`（配对 `{"instance_id": ..., "unit_id": ...}`）、`suppressed_geometry[]`（逐条完整轮廓含外轮廓与内洞、外框、面积）、`unused`、`unused_reason` | 仅写断言名的豁免须显式标 `"unrestricted_scope": true`；目标简称多义失效（按全树可达断言声明索引判定，类内 `@cell` 定义名为 `DefClass.Method`，16.2.4）与 `max_hits == 0` 确定 `unused == true`；有效非零配额豁免仅当 `suppressed_count == 0` 且无任何配额竞争未定命中及可能匹配的跳过子断言/`unchecked` 候选时 `unused == true`，否则 `unused == false` |
| 内部端口三态汇总与负片切割明细（17.4.1–17.4.2，资料性草案） | `ports.{disclaimer, counts, valid[], lost[], unknown[], render_cut_but_valid_hints[], netlist_port_compare}`；每条接入点含 `pin_name`、`place_index`、`layer_ld`、`rendered_layer_ld`、`label_pos`、`label_deleted`、`surviving_area`、`lost_reason`、`coverage_evidence_kind`、`split_piece_count`、`split_bbox` | `ports.disclaimer` 须明示“基于 Laylark 内部引脚登记，不等同于官方 LVS 提取”；同一 `valid` 状态亦记录 `split_piece_count` 与 `split_bbox` |

## E.5 锁定文件与求值配置推荐格式

- **锁定文件（`laylark.lock.json`，对应第 4 章 4.7.2）**：以 `packages` 数组列出每个依赖包的 `name`、`version` 与 `md5`（第 4 章 4.2.3 包内容哈希），供构建系统固定依赖版本与内容完整性；
- **求值与检查配置（`eval-config.json`，对应第 0 章 0.4.1、第 5 章 5.7 节、第 12 章、第 16 章 16.5.1）**：建议字段包括 `entry_file`、`entry_name`（或 `single_cell: {"cell": ..., "args": ..., "tech": ..., "dbu": ..., "grid": ...}`，`tech` 指定单 cell 测试入口绑定的类，必须是实现类；`dbu`、`grid` 必填，给出本次的 `DBU`、`GRID`，规则同 `@entry`（第 5 章 5.6.2、5.7 节、第 18 章））、`workspace_root`、`package_search_paths`、`gds_search_paths`（有序列表；也可由解释器从路径文件读取，传入语法由解释器决定）、`lockfile`、`check_tops`（可选逻辑根标识列表）、`check_level`（非负整数 `0` / `<k>` \| `"auto"` 默认 \| `"full"`）、`mode`（`"conservative"` 默认 \| `"lenient"`）、`lenient`（宽松模式的放宽配置，如 `{"grid": "0.001", "rounding": "floor"}`，规则由实现定义）与 `resource_limits`。常规入口的工艺实现由所选入口的 `@entry(tech=...)` 指定，求值配置不另设工艺实现字段；求值报告记录实际绑定的实现（E.4.1）。
