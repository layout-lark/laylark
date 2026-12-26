# 附录 E　交付格式（资料性）

第 11 章与第 17 章规定了结构清单、非输出检查证据与两类报告必须包含的**语义内容**，但未将具体序列化格式锁定为 0.2 强制规范（第 17 章 17.1.1）。本附录提供一组推荐的 **UTF-8 JSON** 交付模式，覆盖解释器输出交付物、检查器输入证据包、求值与检查报告，以及外部装配与求值配置，并按第 11 章 11.6 与第 17 章 17.2–17.5 建立“必需语义内容 → 推荐 JSON 键”对照表。本附录在 0.2 中为**资料性**推荐；待第二个独立实现完成互通验证后，可在后续版本中将其中核心模式（尤其是检查证据包）升格为规范性交换格式。

## E.1 通用 JSON 编码约定

推荐全部 JSON 交付文件遵循以下统一编码约定，避免浮点精度损失与原始 GDS 字节损毁：

- **版本标记**：每个顶层 JSON 对象均携带 `"schema"` 与 `"schema_version": "0.2"` 字段（独立检查器读入证据文件时先核对受支持的 `schema_version`，版本不受支持或结构缺失按无效证据工具错误拒绝，退出码 `4`，第 17 章 17.7.1）；
- **精确有理数**：所有精确有理坐标、面积、阈值与 `dbu` 统一表示为对象 `{"num": "<十进制整数串>", "den": "<正十进制整数串>", "text": "<2.3.2 规范写法>"}`（大整数用字符串表示以避免 JSON 解析器 IEEE-754 53 位截断；`text` 字段便于人工阅读）；
- **原始 GDS 逻辑字节编码（覆盖全部合法值，含内嵌 NUL 的合法 UTF-8，第 10 章 10.4.3）**：GDS 中的原始 `STRNAME`/`STRING`/`PROPVALUE`/`LIBNAME` 逻辑字节序列统一采用二选一编码：
  - **`{"bytes_hex": "<小写十六进制>"}`**：通用编码，**允许表示任意合法逻辑字节序列**——既覆盖非 UTF-8 原始字节，也覆盖**合法 UTF-8 但内含 NUL 字节**的逻辑字节串（例如第 10 章 10.4.3 的逻辑字节 `41 00 00` 写作 `{"bytes_hex": "410000"}`）；
  - **`{"utf8": "..."}`**：可读简写，仅用于**不含 NUL 字节的合法 UTF-8** 逻辑字节序列；
  - 两种编码所承载的均为**逻辑字节序列**（不含 GDS 偶数字节对齐补齐零）；实际写出 GDS 记录时的偶字节补齐零（如将逻辑字节 `41 00 00` 编码为 4 字节 GDS 载荷 `41 00 00 00`）由 GDS 编码器按 10.4.3 处理；
- **摘要**：全部摘要（源输入与产物摘要、前导库标识等）都是 MD5，统一写成 32 位小写十六进制字符串，键名中用 `md5` 标明；
- **几何点集序列化**：二维 `Region` 按第 6 章 6.3.4–6.3.5 规范轮廓序列化为连通块数组 `[{"outer": [[x, y], ...], "holes": [[[x, y], ...], ...]}]`；线段违例标记为 `{"kind": "segment", "p": [x1, y1], "q": [x2, y2]}`，孤立点标记为 `{"kind": "point", "p": [x, y]}`。

## E.2 结构清单与 `hcell`/黑盒输入（`structure-manifest.json`）

对应第 11 章 11.6 节与第 17 章 17.2.5，供下游 LVS/DRC 签核脚本生成 `hcell` 表、黑盒表、诊断 `E11-7` 冲突及回溯改名来源。结构名没有兼容改名模式：新生成或显式改写的结构名由第 11 章唯一确定，导出工具为其他目标另行构造的替代名属于导出工具自己的记录，不进入本清单。每条母版记录同时包含 `@cell` 生成实参快照 `args`、合并次数 `merge_count`、逐引用放置数组 `referencing_placements`（每处引用单列自身 `netlist_subckt`，使同一母版若被两处放置分别指向 `subckt` `A` 与 `B` 时可按 11.6.2 完整列出冲突来源，而不局限于单个母版级字段），以及同名合并时比较的对外字段 `merge_fields`。

**放置序号（`place_seq`）**：`referencing_placements[].place_seq` 与证据包（E.3）`placements[].place_seq` 都是第 8 章 8.2.5 的动态放置序号：父结构当次生成里的全部 `place(...)` 调用按实际调用顺序编号，从 0 起，循环里的每次调用各有一个号，不按语句分别计数。同一记录中的 `loc` 是该次 `place(...)` 调用的源码位置，供人阅读。

**同名合并比较的对外字段（`merge_fields`，第 11 章）**：由本语言生成的同名 cell，只有 GDS 几何等价且全部对外字段一致时才合并。`merge_fields` 记录语言定义的对外字段：结构外框（`bbox`，含显式 `set_bbox(box)` 末次声明向外取整后的 `declared_bbox`）、阻挡区与特殊层图形（`obstruction(layer, shape)` 与全部非输出特殊层 `L <= -1` 上的图形，按层比较精确点集）、公开锚点（`anchor(name, target)`），以及按引脚名分组的 pin 声明——每个引脚名对应一个按该 cell 内 `place` 顺序排列的元组，每个元素是该次放置的 pin 所声明的 `layer`、`shape`、`label_pos`、`direction`、`use`（声明值，不是负片切割后的几何；按引脚名比较有序元组、锚点仍为合并字段）；`label_pos` 即使对应标签已被负片删除也照常比较。`@cell(..., check_flatten=False)` 不属于 `merge_fields`（仅 `check_flatten` 不同不触发 `E11-1`，但记入 `check-evidence.json` 每个逻辑生成的必填字段并参与 11.5.1 选顶标注语义等价核对 `E11-6`）。LEF 的 `PORT` 分组、`CLASS`、`SITE`、`SYMMETRY`、`ORIGIN`、`FOREIGN` 由 LEF 导出器及其导出配置决定，不是清单中的合并比较字段；原 `symmetry` 字段已随 `symmetry()` 删去。

**顶层网表绑定（`top_netlist_binding`）**：记录入口 `place(..., subckt=...)` 绑定的网表名与子电路名、`netmap` 与 `devmap`；`params` 只记录按源方言求得的原始参数（即 `.params[...]` 的键值），不归一化出 `"m"` 等倍率键；需要记录并联份数时另列 `.count` 的值（第 14 章）。

1. **示例一：由本语言生成的母版与合并比较字段**（虚构层号与尺寸；`layer` 写作底层 `(L, D)` 编号；本例完整闭合 `AMP_TOP` 与 `NMOS_W2000_NF4` 两份母版及全部引用 `gen_id`）：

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

2. **示例二：外部 GDS 结构的原名保留与显式改名**：设虚构文件 `ip/legacy.gds` 只含一个结构，原名 `A.B`。入口先以 `gds_file("ip/legacy.gds", root="A.B", layers=m)` 引用一次（未改名、未加前缀，保留原名 `A.B`），再以 `gds_file("ip/legacy.gds", root="A.B", rename={"A.B": "A_B"}, prefix="IP_", layers=m)` 引用一次（完整新名 `IP_A_B` 按第 11 章检查通过）；若只加前缀 `IP_` 而不改名，`IP_A.B` 报 `E11-3`。下例完整列出顶层母版 `TOP` 及两个外部母版：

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

## E.3 非输出检查证据包（`check-evidence.json`）

对应第 17 章 17.5.1 与第 14 章，由合规解释器随输出 GDS 一并交付给独立检查器，承载所有未写入 GDS 二进制流的逻辑语义证据。0.2 的证据包不含豁免的版本绑定，不含引脚的接入模式、是否放置金属、用户侧附加属性或本层裁剪标志，**亦不再交付预聚合缓存字段 `interface_summary`**。特别注意四点无损重建与前置校验要求：

1. **必填 `cell_source`、`check_flatten`、`declared_bbox`、`content_envelope` 与不透明记录及自底向上包络完整性前置校验（第 5 章 5.2.3、第 8 章 8.5、第 11 章 11.5.1、第 16 章 16.2.4、16.5.1、17.5.1(1)–(2)、17.7.1）**：随内置外框层 `BOUNDARY` 与 `boundary_output` 的移除，不再需要原同号输出消歧字段；证据为每个逻辑生成条目**必填**记录四项元数据键——**`cell_source`**（产生该生成的 `@cell` 词法定义来源对象 `{"root": <root_id>, "file": <canonical_rel_path>, "cell": <CellName>}`，类内 `@cell` 方法的 `"cell"` 为 `"DefClass.Method"`，不含纯展示 `label`；外部 `gds_file` 结构必须显式为 `null`，不得省略该键）、布尔字段 **`check_flatten`**（取 `@cell(..., check_flatten=False)` 生效布尔值；**外部 `gds_file` 结构的 `check_flatten` 必须为 `false`**，否则判为 `invalid_evidence`）、显式 `set_bbox` 外取整后的 **`declared_bbox`**（未声明时显式为 `null`，不得省略该键）、按层的实际几何内容包络 **`content_envelope`**（对象，必含 `"overall"` 与 `"by_layer"` 数组，可超出 `declared_bbox`；某层仅有 `TEXT` 或零面积图形时该层条目 `bounds` 为 `null` 且不贡献外框，全生成无非空层包络时 `overall` 为 `null`，`by_layer` 可为空数组或仅含 `bounds: null` 条目；不可算包络显式写 `"unknown"`；**停止交付 `interface_summary`**），以及全部非输出特殊层（`L <= -1, 0 <= D <= 65535`）几何、看不透图形记录 `opaque_shapes` 与本结构自身直接放置归属（供 `sel.own` 与 `scope="own"` 使用）。**独立检查器在运行任意 `check_level`（含 `0`、`<k>`、`"auto"`、`"full"`）之前，必须先校验 `opaque_shapes` 与输出 GDS 母版中的普通层不透明记录完整一致（缺失、清空或篡改 `opaque_shapes` 立即报 `invalid_evidence` 退出码 `4`，严禁静默丢弃 GDS 不透明记录），并沿逻辑生成 DAG 自底向上校验全部有限 `content_envelope` 边界框**：逐层核验每个非 `"unknown"` 的边界框（及 `null` 空包络）完整覆盖该生成自身在输出 GDS 母版上的直接正面积记录、`non_output_layers`（或 `special_layer_shapes`）中非文字有面积图形、看不透面积包络（`opaque_shapes`；含全平面无界图形的层不得记为有限框或 `null`），以及**全部子 `SREF`/`AREF` 引用不仅按物理几何、而且按子生成在证据中声明的 `content_envelope` 经该放置变换后的包络**（子层声明包络为 `"unknown"` 时父层对应层与 `overall` 不得伪报为有限框或 `null`；子层声明包络为有限外扩盒时父层有限框仍须完整覆盖变换后的该子声明盒），且 `overall` 完整覆盖 `by_layer` 全部非空层边界框；若 `cell_source`、`declared_bbox`、`check_flatten`（含外部 GDS 非 `false`）或 `content_envelope` 缺失、类型非法、`overall` 为 `null` 却含 `bounds != null` 条目、`opaque_shapes` 与 GDS 失配或前置包络覆盖校验失配，必须立即按损坏证据 `invalid_evidence`（退出码 `4`）拒绝，置报告 `completed = false`、未算完计数标 `"unknown"`，严禁信任未校验的虚假空包络；
2. **连通规则表 `connectivity_rules` 的 `stop`/`within`/`pin_map` 与共享派生层 DAG 局部引用（第 15 章 15.1.2、17.5.1(7)）**：`connectivity_rules` 保存 `conductors`、`derive`、`connect`（含可选规则级 `stop`、`within`）、表级 `stop` 与表级 `pin_map`。为满足 17.5.1(7) 防止菱形共享匿名派生层子表达式指数级树展开的要求，推荐在**每棵顶层序列化层表达式内部**对首次完成的匿名运算节点 `{"op": ..., "args": [...], "distance"?: [...]}` 按后序完成次序从 `0` 起隐式编号，同一顶层表达式内再次命中同一结构等价匿名节点时编码为局部回指对象 `{"expr_ref": <int>}`（无共享的普通表达式树不产生任何额外字段；该键属本资料性附录的推荐 JSON 表示，其索引作用域严格局限于单棵顶层序列化表达式之内，不跨表达式共享；独立检查器解码时若遇到非整数、负数、越界或前向/成环的 `expr_ref`，必须按损坏证据工具错误 `invalid_evidence` 退出码 `4` 拒绝，置报告 `completed = false`、未知量标 `"unknown"`）；
3. **阵列放置 `AREF`（含逐元素身份）与摊平复制引用 `flatten_copy`**：保存 `cols`、`rows`、三个原生点 `p0`/`p1`/`p2`（精确有理坐标）、逐元素 `(col, row)` 的逻辑实例身份与网表映射，以及由 `place(..., flatten=True)` 复制进来的下层引用的 `flatten_copy` 序号（第 16 章 16.1.3、16.6.3；非摊平放置 `flatten_copy` 省略或为 `null`，排序时按 `-1` 排在非负序号 `0, 1, ...` 之前）；
4. **完整源输入摘要、规范性自包含 `netlist_snapshots` 与 `lenient_netlist_rounding`、全 `loc` 带 `root`、落盘豁免解析目标与按 `gen_id` 归属的未执行断言语句**：一并承载全部挂载根元数据（`roots[]`，`gds_names` 为有序规则数组，可带非默认 OpenPDK `kind`/`maturity`，不含宿主绝对路径）、各挂载根下实际加载的 `.lyk` 源文件清单（`sources[]`）、传递网表（按多根文件身份 `(root_index, rel_path)` 记录实际打开的主文件与包含文件，含经 `netlist_map` 覆写后的网表）、顶层规范性必填 **`lenient_netlist_rounding`**（保守模式为 `null`，宽松模式记录实现定义舍入配置）与规范性必填的自包含 **`netlist_snapshots`**（第 17 章 17.5.1 第 8 项，使离线检查器脱离外部 `netlist_map` 目录与外部 `eval-report.json` 仍可复现 `assert_param_match` 及全部检查期延迟网表诊断 `E14-6`/`E14-7`/延迟适配器诊断）、外部 GDS 的 MD5 摘要，以及全部 11 类规范性断言与豁免的登记快照（所有 `loc` 对象必含 `"root"`，辅助函数词法 `loc` 独立于 `cell_source`；形态 3 `"./..."` 与形态 4 `"@<slot>/..."` 豁免须持久化登记期解析得到的 `resolved_target`）和每条必带 **`gen_id`**、`cell_source` 与词法 `loc` 的未执行断言语句清单（第 17 章 17.3.2、17.5.1 第 5 项）。

下例为完全引用闭合且网表/阵列语义自洽的 0.2 `check-evidence.json` 示例（全部被引用的 `gen:0`/`gen:12`/`gen:15`/`gen:99` 均完整出现在 `generations[]` 中，`AREF` 行列数与 `element_bindings` 元素数一致，且全部 `netlist_inst` 均在嵌入式 `netlist_snapshots` 中实际定义）：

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

字段说明：`eval_mode` 为本次求值模式（`"conservative"` \| `"lenient"`，第 0 章 0.4.3）；`lenient_netlist_rounding` 为顶层规范性必填字段（保守模式下为 `null`，宽松模式下记录实现定义舍入配置，使离线检查器不依赖 `eval-report.json` 即可复现延迟无理数表达式舍入，第 14 章 14.4.2、第 17 章 17.5.1 第 8 项）；`bound_tech_impl` 记录本次绑定的实现类所属挂载根 `root`、模块相对路径 `file`、该源文件原始字节 MD5 `file_md5` 与实现类名 `class`：`source` 为 `"entry"` 时是所选入口以 `@entry(tech=...)` 指定的实现类；为 `"run_config"` 时是单 cell 测试入口从该次运行的求值配置取得的类，它同样必须是实现类（第 5 章 5.7 节、第 18 章）；`generations[].cell_source` 为必填定义来源字段（本语言生成记录 `{"root": root_id, "file": canonical_rel_path, "cell": <CellName>}`，类内 `@cell` 方法为 `DefClass.Method`，不含纯展示 `label`；外部 `gds_file` 结构必须为 `null`），`generations[].check_flatten` 为必填布尔字段，记录该逻辑生成生效的 `@cell(..., check_flatten=False)` 取值（外部 `gds_file` 结构必须为 `false`，否则 `invalid_evidence`，第 5 章 5.2.3、第 16 章 16.5.1、第 17 章 17.5.1），`generations[].declared_bbox` 为必填显式外框键（未声明为 `null`），`generations[].opaque_shapes` 须与输出 GDS 母版普通层不透明记录完整一致；`unexecuted_assertions[]` 每条必含 `gen_id`、`cell_source` 与词法 `loc`，离线检查器按当前检查顶层 $T$ 的可达 `gen_id` 集合先过滤再按 `(cell_source, loc)` 聚合（第 17 章 17.3.2、17.5.1 第 5 项）；`external_gds[].found_in` 记录实际命中位置（`{"kind": "caller_dir"}` 表示写下该调用的 `.lyk` 文件所在目录，`{"kind": "search_path", "index": n}` 表示解释器搜索路径列表的第 `n` 项，从 `0` 起计），`md5_expected` 为调用声明的 `md5`（未声明为 `null`）；`netlists[].dialect` 为生效配置声明的方言名（含经 `netlist_map` 覆写后的实际配置），显式声明时 `participating_dialects` 仅含该方言（如本例 `"cdl"` 与 `["cdl"]`），省略 `"format"` 时 `dialect` 为 `null`（报告中写作“未声明”）且 `participating_dialects` 列出参与比较的标准方言，未列出的方言因无法读取而不参与（第 14 章 14.1.4）；`netlist_snapshots` 为规范性必填自包含网表快照数组（第 17 章 17.5.1 第 8 项，入口未声明任何网表时为空数组 `[]`），其中每个文件与 `include_map` 均按多根文件身份 `(root_index, rel_path)` 唯一标识（防止不同授权搜索根下同名相对文件碰撞），`files[]` 每项以 `"encoding": "utf8" | "base64"` 加 `"content"` 负载保存网表原始字节（区别于 E.1 专用于 GDS 逻辑字节串的 `{"bytes_hex": ...}`/`{"utf8": ...}` 编码；`md5` 与 `h_nl_md5` 均对原始字节精确计算，上例 `netlist/top.sp`、`netlist/sub.sp` 与显式 CDL `h_nl_md5` 均为对应 UTF-8 LF 原文的真实 MD5），独立检查器离线执行 `assert_param_match` 与全部检查期延迟网表诊断（`E14-6`、`E14-7` 及延迟适配器诊断）时直接消费该快照与 `lenient_netlist_rounding`；`waivers[].resolved_target` 为形态 3 `"./..."` 与形态 4 `"@<slot>/..."` 在登记期经 `load_overrides`/`mounts` 解析落盘的规范目标四元组（其余形态为 `null`）；全部 `loc` 对象统一含 `"root"`（辅助函数调用点保留辅助函数词法 `loc`，独立于所属 `@cell` 的 `cell_source`）；`pins` 按引脚名与放置顺序列出每个接入点的声明值，`shape` 与 `label_pos` 至少一项非空，`rendered_layers` 为工艺实现渲染写入的实际层（例中标签写在虚构的独立标签层 `(20, 10)`；当调用 `place(p, render_pin=False)` 局部跳过物理渲染时，`rendered_layers` 为 `[]` 且附加可选字段 `"rendered": false`，缺省省略或为 `true` 表示照常执行了物理渲染，第 13 章 13.4.2）；`connectivity_rules` 为工艺实现类的 `connectivity` 属性按第 15 章规范化后的规则表（含 `stop`、`pin_map`、规则级 `stop`/`within` 及按需保持共享 DAG 的后序局部回指 `expr_ref`），该属性为 `None` 时 `connectivity_rules` 与 `connectivity_md5` 均为 `null`；`assertions` 与 `waivers` 承载全部 11 类规范性断言（含 `cls == "area"`）与豁免登记快照。

## E.4 求值报告与断言检查报告（`eval-report.json` / `check-report.json`）

下表将第 17 章 17.2–17.4 节与第 19 章 19.5.2 规定的全部必需内容逐项映射至推荐 JSON 键（JSON 仅作推荐交付格式，满足 17.1.1；第 17 章 17.4 端口检查属资料性草案，对应行仅供实现端口检查时参考）：

### E.4.1 求值报告（`eval-report.json`，对照第 17 章 17.2 节）

| 17.2 节必需内容 | 推荐 JSON 键 | 阶段哨兵与必填说明 |
| --- | --- | --- |
| 解释器标识与版本号（17.2.1(1)） | `tool.name`、`tool.version` | 必填字符串 |
| 选定入口标识与单 cell 实参（17.2.1(1)） | `entry.kind`（`"entry"` \| `"single_cell"`）、`entry.selection_mode`、`entry.target`、`entry.args`、`entry.failed_before_load` | 入口加载前失败时明示失败阶段 |
| 绑定的工艺实现、前导库标识、挂载根与已加载 `.lyk` 源码清单（17.2.1(2)） | `inputs.bound_tech_impl.{root, file, file_md5, class, source}`、`inputs.prelude.md5`（附录 I I.4.1，0.2 为 `"7095291bba5ab78d7a3f0021c7bbeb1b"`）、`inputs.roots[]`（`{id, label, kind?, maturity?, mounts, gds_names}`，不含宿主绝对路径）、`inputs.sources[]`（`{root, file, lang_version, md5}`） | 每次运行恰好绑定一个实现，`bound_tech_impl` 不为 `null`；入口加载前即失败、尚未确定实现时标 **`"not_applicable"`**；源文件读取失败标 `"read_failed"` 并附诊断（0.2 已移除 `inputs.packages[]`、`inputs.lockfile_check` 与 `inputs.workspace_sources[]`） |
| 符号级单跳导入重定向表（17.2.1(2)） | 可选顶层键 `load_overrides`，例如 `[{"caller_root":"top_design","caller_file":null,"from_path":"@amp/ota.lyk","from_symbol":"OTA","to_root":"patched","to_path":"ota_fix.lyk","to_symbol":"OTA"}]`（本根规则 `from_path` 规范化后固定保留 `"./"` 前缀，如 `"./fab_binding.lyk"`） | 非空时，成功、失败和资源中止的求值报告均须按规范化键 `(caller_root, caller_file or "", canonical_from_path, from_symbol)` 升序列出全部生效条目（包括未触发的规则）。空表省略此键；配置预检未通过规范化前可标 `"not_applicable"`；`schema_version` 为 `"0.2"`（取代 0.1 的 `package_map`） |
| 外部网表覆写表（17.2.1(3)、14.6.1） | 可选顶层键 `netlist_map`，例如 `{"sch":{"path":"bench/ota_28nm.sp","format":"spice","section":null,"roots":["bench_netlists"],"md5":"<32-hex>"}}` | 非空时，按逻辑网表名升序列出全部生效覆写条目（绝不泄漏宿主绝对路径，`roots` 记为授权根标识或逻辑位置摘要）。空表省略此键 |
| 外部输入与三份输出产物摘要（17.2.1(3)） | `inputs.netlists[]`（含 `dialect`、`participating_dialects` 及实际打开的文件列表与 MD5）、`inputs.gds_search_paths[]`、`inputs.external_gds[]`；`outputs.gds_md5`、`outputs.structure_manifest_md5`、`outputs.check_evidence_md5` | 求值失败/中止时三份产物摘要一律标 **`"not_generated"`**（绝不填 `0` 或空串）；输入读取失败标 **`"read_failed"`** |
| 五项“由实现定义”实际取值（17.2.2） | `implementation_defined.{supported_lang_versions, loaded_file_versions, resource_limits, boundary_split_algo, lenient_rules, netlist_dialects, adapter_diagnostic_ids}` | 全部 5 项齐备；保守模式下 `lenient_rules` 标 `"not_applicable"` |
| 求值模式与实际放宽（17.2.3(1)） | `modes.eval_mode`（`"conservative"` \| `"lenient"`）、`modes.lenient.{settings, equivalence_excluded, counts.{placement_rounding, readback_rounding, gds_unmapped_drop, netlist_rounding, measure_global_grid}, events[]}` | 宽松模式下五类计数齐备（未发生记 `0`），`equivalence_excluded == true`，`events[]` 逐次列位置；离网舍入事件另含原精确值与舍入后网格值 |
| `dbu`、`GRID` 与 `UNITS` 原始 16 字节及解码值（17.2.3(2)） | `units.effective_dbu_um`、`units.effective_grid_um`、`units.source`（固定为 `"entry"`，单 cell 测试为 `"eval_config"`）、`units.gds_units.{raw_hex_16b, user_unit_per_dbu, meters_per_dbu}` | 入口加载前失败 `effective_dbu_um` 与 `effective_grid_um` 都标 **`"not_applicable"`**；未产出 GDS 时 `gds_units` 标 **`"not_generated"`** |
| 未写出的非输出特殊层清单（17.2.3(3)） | `modes.skipped_non_output_layers[]` | 未达输出阶段标 **`"not_generated"`** |
| 外部 GDS 双层统计表（17.2.4） | `external_gds.source_files[]`（按实际选中文件去重，含 `path`、`found_in`、`md5`、`src_dbu`、`md5_expected`、`md5_ok`，或 `"read_failed"`/`"unavailable"`）、`external_gds.reference_contexts[]`（按 4 元组配置键分列，含 `call_sites[]`、`reuse_count`、`root`、`used_entries[]`、`dropped_entries[]`，丢弃原因 `"explicit_none"` \| `"lenient_auto_drop"`） | 不同配置键绝不混并 |
| 结构母版摘要与按调用试生成清单（17.2.5） | `masters_summary.{master_count, output_roots[], merge_count}`、`trial_generations[]`（按源码生成调用单列，不去重，含 `cell_source`/`loc`/`candidate_strname`/`skipped_decl_counts`） | 冷热复用均须按源码调用单列 |
| 未执行断言语句与求值终止状态（17.2.6） | `unexecuted_assertions.{entry_root_items[], other_root_summaries[]}`（每条附 `gen_id`、`cell_source` 与含 `"root"` 的词法 `loc`）、`status`（`"ok"` \| `"error"` \| `"resource_abort"`）、`completed`、`diagnostics[]`（仅承载导致求值终止的基本错误/适配器错误/资源中止诊断，含 3.6.3 上下文——加载前配置预检失败标 `"config_precheck"`、给 RFC 6901 `json_pointer` 或 CLI 选项并脱敏非法宿主绝对路径——与资源中止热点位置；成功运行时恒为 `[]`） | 失败/中止时 `completed == false`；配置预检失败时未达阶段字段标 `"not_applicable"` / `"not_generated"` |
| 非阻断运行期警告：标签删除、pin 渲染被切、`int(num)` 整数强转与 `set_bbox` 重复声明（17.2.7） | `warnings.label_deleted.{enabled, items[]}`、`warnings.pin_render_cut.{enabled, items[]}`（每条含 `strname`、`gen_id`、`pin_name`、`place_index`、`layer_ld`、注册点或切前外框、`surviving_area`、`fully_cut`、可选 `negative_locs`）、`warnings.int_from_num.{enabled, items[]}`（每条按全局动态发生顺序记录，含 `loc`、`phase`（`"module_load"` \| `"entry"` \| `"cell"`）、`gen_id`、`strname`、`value`（E.1 精确整数对象））、`warnings.bbox_redefined.{enabled, items[]}`（每条按全局动态发生顺序记录同次生成第二次起的有效 `set_bbox`，固定含 `loc`、`previous_loc`、`gen_id`、`strname`、`previous_bbox`、`new_bbox`——后两者均为两点嵌套数组 `[[xmin, ymin], [xmax, ymax]]` 承载未取整原始 `Box` 的 E.1 精确有理数，绝不使用扁平四元组或单字段 `"bbox"`）；**全部警告均不重复写入 `diagnostics[]`**，`status` 为 `"error"` 或 `"resource_abort"` 的未完成运行亦保留终止前已产生的 `items` | 未启用的类别 `enabled == false`（新读者读缺少新增分类键的旧报告须按未采集/未启用处理，不得当作已启用零触发；旧读者须允许未知警告子键方兼容），不得以空 `items` 冒充“未发生”；全部启用且无告警运行时四类 `items` 均为空数组 `[]` |

### E.4.2 断言检查报告（`check-report.json`，对照第 17 章 17.3–17.4 节与第 19 章 19.5.2）

报告顶层对象携带 `"schema": "laylark.check_report"`、`"schema_version": "0.2"`、本次运行的统一检查层级 **`"check_level"`**（非负整数 `0` / `1` / `<k>`、默认 `"auto"` 或 `"full"`；不再使用 `check_mode`）、`check_level == "auto"` 时的实现策略元数据 `"auto_policy"`（`{name, version, thresholds}`）、顶层 `"completed"` 标志及按检查顶层严格隔离的 `"tops"` 数组（对每个检查顶层输出一份独立对象，严禁混并不同检查顶层）：

| 17.3–17.4 / 19.5.2 必需内容 | 推荐 JSON 键 | 关键字段与哨兵说明 |
| --- | --- | --- |
| 禁止误导性签核声明（17.6.1） | `disclaimer` | 固定声明“本检查为设计意图级早筛，不替代官方 DRC/LVS 签核” |
| 检查顶层、选定方式、检查层级 `check_level` 与 `"auto"` 策略/展开摘要（17.3.1(1)、16.5.1） | 报告根与 `tops[].summary.check_level`（非负整数 `0` / `<k>` \| `"auto"` 默认 \| `"full"`）、`tops[].check_top.{final_strname, logical_root_id, selection_mode}`；`check_level == "auto"` 时必填 `auto_policy.{name, version, thresholds}` 与 `tops[].auto_expansion_summary.{expanded_generations, truncated_placements, max_expanded_depth}` | `selection_mode`: `"default_all_roots"` \| `"config_selected"`；非 `"auto"` 层级下 `auto_policy` / `auto_expansion_summary` 可为 `null` 或 `"not_applicable"` |
| 五项检查输入摘要绑定（17.3.1(2)） | `inputs_md5.{gds, check_evidence, connectivity, netlists, external_waivers}` | 未提供/缺失标 `"not_provided"` 或 `"missing"`，绝不填空串 |
| 完成标志、主动跳过计数、截断计数与覆盖范围（17.3.1(3)、17.3.2） | `completed`、`diagnostics[]`、`summary.{check_level, expected_instances, completed_instances, unvisited_instances, skipped_subcell_assertions, abort_location, unexecuted_statements, covered_classes[], covered_named_assertions[], state_counts}` | `skipped_subcell_assertions`（非 `"full"` 层级 `0`、`<k>`、`"auto"` 下主动跳过的全树子结构断言实例数，`"full"` 下为 `0`）与 `unvisited_instances`、`unexecuted_statements`、`state_counts` 严格分栏；枚举或自底向上包络前置校验完成前因 `resource_abort`/`invalid_evidence` 中止时 `completed == false` 且未知计数标 **`"unknown"`**（检查期 `resource_abort` 在 `check-report.json` `diagnostics[]` 中保持 `"code": "resource_abort"`，并在 `"extra"` 中携带结构化归因字段 `resource`——如 `"limit:geometry-work"`/`"limit:geometry-vertices"`/`"limit:geometry-scratch"`/`"limit:number-size"`/`"limit:occurrences"`/`"limit:check-memory"`/`"limit:netlist-*"`——以及 `requested`、`limit`、`stage` 与可用时的 `logical_root_id`、`assertion_class`、`assertion_name`、`instance_path`；CLI/JSONL 诊断流直接输出对应的具体 `limit:*` 码）；**检查期确定混网 `E16-2` 或检查期 `assert_param_match` 延迟网表诊断（`E14-6`、`E14-7` 或延迟适配器诊断）中止该顶层时**：仅该顶层 `completed == false`、`diagnostics` 保留原始错误码或适配器诊断标识（`E16-2`/`E14-6`/`E14-7`/`<dialect>:<id>`）、`completed_instances == 0`、`unvisited_instances == expected_instances`，且必填 `state_counts` 保留四键全零 `{"satisfied": 0, "violation": 0, "unchecked": 0, "waived": 0}`，其余健康顶层保留 `completed == true` 与真实计数 |
| 按断言语句汇总（17.3.2） | `by_statement[]`（`loc`（含 `"root"`）/`name`/`cls`/`exec_count`/`instance_count`/`skipped_count`/`state_counts`/`unvisited_count`/`unexecuted`） | `exec_count`（按本检查顶层可达逻辑生成计）与 0 次执行的 `unexecuted` 语句（先按本顶层可达 `gen_id` 过滤 `unexecuted_assertions[]` 再按 `(cell_source, loc)` 聚合）在所有 `check_level` 下严格一致；`skipped_count` 按完整展开放置树子实例（含 `AREF` `cols * rows` 重数）统计非 `"full"` 主动跳过数 |
| 逐断言实例明细（17.3.3、19.5.2 第 2–5、7 组） | `instances[]`：`instance_id`（全部 `loc` 含 `"root"`，每段放置含 `flatten_copy`）、`cls`、`name`、`effective_params`、`status`、`selected_exact`、`selected_interval` / `selected_unknown`、`empty_selection_kind`、`dangling_declarations`、`confirmed_violation_count`、`unwaived_violation_count`、`violations[]`（含 `unit_id`、`bbox`、`area`、完整 `outer`/`holes` 或线段/孤立点几何、或无位置判别键）、`unchecked_scope`（含非空 `reason` 与 `sources[]` 看不透/未展开子结构放置/配额竞争来源；混合态 `violation`、已豁免但余 `unchecked` 及有限配额竞争 `unchecked` 同样必填）、`waived_by[]` | `selected_exact` 未知时标 `"unknown"`（有限对象集合同步给 `selected_interval`），绝不填 `0`；`unwaived_violation_count` 计未被确定压制的已证实违例数 |
| 豁免审计与被压完整几何（17.3.4、19.5.2 第 6 组） | `waivers[]`：`waiver_id`、`loc`（含 `"root"`）、`target`、`resolved_target`、`cls`、`params`、`reason`、`scope.{region, path, unrestricted_scope}`、`max_hits`、`hit_count`、`suppressed_count`、`overflow_count`、`hit_units[]`（配对 `{"instance_id": ..., "unit_id": ...}`）、`suppressed_geometry[]`（逐条完整轮廓含外轮廓与内洞、外框、面积）、`unused`、`unused_reason` | 仅写断言名的豁免须显式标 `"unrestricted_scope": true`；支持 16.2.4 六形态目标（含 `"@<slot>/<rel_path>:<CellName>:<assert_name>"` 登记期解析落盘 `resolved_target`）；目标简称多义失效（按全树可达断言声明索引判定，类内 `@cell` 定义名为 `DefClass.Method`，16.2.4）与 `max_hits == 0` 确定 `unused == true`；有效非零配额豁免仅当 `suppressed_count == 0` 且无任何配额竞争未定命中及可能匹配的跳过子断言/`unchecked` 候选时 `unused == true`，否则 `unused == false` |
| 内部端口三态汇总与负片切割明细（17.4.1–17.4.2，资料性草案） | `ports.{disclaimer, counts, valid[], lost[], unknown[], render_cut_but_valid_hints[], netlist_port_compare}`；每条接入点含 `pin_name`、`place_index`、`layer_ld`、`rendered_layer_ld`、`label_pos`、`label_deleted`、`surviving_area`、`lost_reason`、`coverage_evidence_kind`、`split_piece_count`、`split_bbox` | `ports.disclaimer` 须明示“基于 Laylark 内部引脚登记，不等同于官方 LVS 提取”；同一 `valid` 状态亦记录 `split_piece_count` 与 `split_bbox` |

## E.5 外部装配与求值配置推荐格式（`eval-config.json`）

Laylark 0.2 移除语言层锁定文件 `laylark.lock.json`、全局包搜索路径 `package_search_paths` 及 `package_map`，由外部装配配置 `eval-config.json`（或命令行便捷参数）完整声明单次求值的挂载根拓扑、入口定位、单跳符号重定向、网表覆写与检查选项（对应第 0 章 0.4.1、第 4 章 4.1–4.2、4.5、第 5 章 5.7、第 12 章、第 14 章 14.6.1、第 16 章 16.5.1）：

- **`production`**（可选布尔值，默认 `false`，不可写 `null`；CLI `--production` 等效置 `true`）：开启生产交付门禁——当入口挂载根或模块加载传递闭包（含 `single_cell` 目标根与工艺根）触及任何 `"maturity": "placeholder"` 挂载根时，拒绝构建并报 **`E4-10`**（附依赖链，第 4 章 4.1.1、4.2.3）。
- **`roots`**（必填对象，键为满足 `[A-Za-z0-9_][A-Za-z0-9_-]*` 的 `root_id`；任意 JSON 对象含重复键报 **`E4-10`**）：每个根仅允许下列 8 个键（**严禁**出现已移除的 `md5` 或 `version` 键，未知键或非法枚举值报 **`E4-10`**）：
  - `path`（必填字符串）：物理目录路径（相对配置文件所在目录或绝对路径，CLI 传入时相对当前工作目录；须指向存在且可访问的目录，否则 **`E4-10`**）；
  - `label`（可选字符串或 `null`）：仅供报告与诊断展示的可读标签（如 `"analog_lib@1.0.0"`），**不进入**模块解析、`@cell` 缓存键、`arg_hash()` 或任何等价判据；
  - `kind`（可选字符串，默认 `"module"`，不可写 `null`）：`"module"` \| `"data"`；设为 `"data"` 时启用第 4 章 4.1.1 纯数据 AST 与求值守卫（允许精确数值与纯数据容器，禁止 `@cell`/`@entry`/`def`/`class`/`while`/`lambda`/非纯数据绑定及从非 `"data"` 根导入，亦不得选作入口/单 cell/工艺根或被 `load_overrides` 重定向到 `"module"` 根，违者 **`E4-10`**）；
  - `maturity`（可选字符串，默认 `"release"`，不可写 `null`）：`"release"` \| `"placeholder"`；`production == true` 时触及 `"placeholder"` 根报 **`E4-10`**；
  - `visibility`（可选字符串，默认 `"public"`，不可写 `null`）：`"public"` \| `"private"`，供 `laylark deliver` 划分公私交付清单（E.6）；
  - `allow_overrides`（可选字符串，默认 `"all"`，不可写 `null`）：`"all"` \| `"slots"` \| `"none"`，约束以该根为 `caller_root` 的 `load_overrides`（`laylark deliver` 下所有有效公开根默认按 `"slots"` 拒绝覆盖根内相对路径，除非配置显式写明 `"allow_overrides": "all"`，违者 **`E4-10`**）；
  - `mounts`（可选对象或 `null`，省略或显式写为 `null` 均规范化为空对象 `{}` 且不报错误；非 `null` 时形如 `{ slot -> target_root_id }`）：局部跨根槽位绑定（`slot` 匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`，`target_root_id` 须为 `roots` 中已声明的键，否则 **`E4-10`**）；
  - `gds_names`（可选有序数组或 `null`，省略或显式写为 `null` 均规范化为空数组 `[]` 且不报错误；非 `null` 时形如 `[{"pattern": <非空字符串>, "template": <字符串>}, ...]`）：仅作用于该 `root_id` 内定义的模块顶层 `@cell` 默认结构名，不向下游根传递、不作用于类内 `@cell` 方法；精确 `pattern` 优先，通配 `*` 按数组元素顺序首次命中（形状非法、含未知键、值非字符串或存在重复 `"pattern"` 报 **`E4-10`**，`"template"` 语法非法报 `E11-5`）。
- **入口定位（二选一，同时给出或均缺报 `E4-10`）与可空配置键白名单**：本配置中**仅下列白名单内的可选字段**允许显式写为 `null` 并等价于省略/未指定——`roots.<id>.label`、`roots.<id>.mounts`（规范化为 `{}`）、`roots.<id>.gds_names`（规范化为 `[]`）、`load_overrides[].caller_file`、`entry_name`、`single_cell`（常规入口模式下可写 `null` 表示未启用单 cell 入口）、`single_cell.netlists.<name>.{format, section, md5}`（第 5 章 5.7.1、第 14 章 14.6.1）、`single_cell.netlist_binding`（及其内部 `netmap`/`devmap`，第 5 章 5.7.1）以及 `netlist_map.<name>.{format, section, md5, roots}`；**明确不包括** `single_cell.name`（写 `null` 报 `E2-2`，第 5 章 5.7.1）、`single_cell.netlists.<name>.roots`（源码/单 cell `roots` 必须为 `list[string]`，写 `null` 报 `E5-4`，第 5 章 5.6.2、5.7.1、第 14 章 14.6.1）、顶层 `production`、挂载根 `roots.<id>.{kind, maturity, visibility, allow_overrides}`、顶层 `load_overrides`（写 `null` 报 `E4-10`，第 4 章 4.2.3）与顶层 `netlist_map`（写 `null` 报 `E14-1`，第 14 章 14.6.1(2)）：
  - 常规入口：`entry_root`（须为 `roots` 中已声明键）、`entry_file`（相对 `entry_root` 的规范 `.lyk` 路径，须通过第 4 章 4.1.2 物理包含与防符号链接逃逸校验，违者 **`E4-10`**）与可选 `entry_name`；
  - 单 cell 测试入口：`single_cell: {"root": <root_id>, "file": <rel_path>, "cell": <cell_name>, "pos_args"?: [...], "args"?: {...}, "name"?: <str>, "tech": {"root": <root_id>, "file": <rel_path>, "class": <class_name>}, "dbu": ..., "grid": ..., "libname"?: ..., "units"?: ..., "gds_header"?: {...}, "netlists"?: {...}, "netlist_binding"?: {"netlist": ..., "subckt": ..., "netmap"?: {...}, "devmap"?: {...}}}`（`entry_root = single_cell.root`；确定性加载顺序为先 `single_cell.file` 再 `single_cell.tech.file`；`tech` 必须是实现类，`dbu`、`grid` 必填，声明形状规则同 `@entry` 报 `E5-4`，`name` 若给出须为 `string` 否则报 `E2-2`，路径/定位错误及 `netlist_binding` 外层对象形状与字段类型错误在配置预检报 **`E4-10`**，`netlist_binding` 的网表/子电路/映射语义校验推迟到目标 `@cell` 调用完成后的合成入口 `place(...)` 提交步报 `E14-4`，符号缺失或跨根未导出报 `E4-2`，非 `@cell` 报 `E5-5`，第 5 章 5.6.2、5.7 节）。常规入口的工艺实现由所选入口的 `@entry(tech=...)` 指定，配置不另设工艺实现字段。
- **`load_overrides`**（可选数组）：单跳、非传递的符号级导入重定向规则列表；每条规则含 `caller_root`、可选 `caller_file`（省略或 `null` 表示根级规则，给出相对路径表示文件级规则，文件级覆盖根级）、`from_path`（本根规范化后固定保留 `"./"` 前缀、跨根为 `"@<slot>/<rel>.lyk"`，彻底防碰撞）、`from_symbol`、`to_root`、`to_path`、`to_symbol`。加载任意模块前全量校验所有条目（含未触发条目，违规报 **`E4-10`**；`to_path` 禁含 `_` 开头私有路径段；规范化后重复的四元组 `(caller_root, caller_file_or_null, canonical_from_path, from_symbol)` 报 **`E4-10`**）。
- **`netlist_map`**（可选对象 `{ logical_name -> { path, format?, section?, roots?, md5? } }`）：仅覆写入口 `@entry(netlists=...)`（或 `single_cell.netlists`）已声明逻辑网表名的整体替换配置（不与源码条目做字段级合并，未声明逻辑名不自动注册）；在统一七步入口前第 6 步（即使入口未声明 `netlists`）对所有条目（含未命中条目）全量校验（违规报 `E14-1`）；`roots` 授权该网表主文件及传递 `.include`/`.lib` 可访问的外部目录（相对路径以 `eval-config.json` 所在目录为基准、CLI 传入时以当前工作目录为基准，省略时默认为 `[entry_root]`；多根指向同一物理文件自动去重，指向不同物理文件报 `E14-1`）。
- **其他运行选项**：`gds_search_paths`（有序目录列表）、`check_tops`（可选逻辑根标识列表）、`check_level`（非负整数 `0` / `<k>` \| `"auto"` 默认 \| `"full"`）、`mode`（`"conservative"` 默认 \| `"lenient"`）、`lenient`（宽松模式放宽配置，规则由实现定义）与 `resource_limits`（含几何顶点数 `max_vertices`、检查展开出现数 `max_occurrences` 与检查几何工作量预算 `max_check_work`，后者对应 CLI `--max-check-work <N>`，均为非负整数）。
- **独立命令行无配置文件缺省行为**：直接运行单个入口 `.lyk` 文件而未传 `eval-config.json` 时，解释器自动以入口文件所在目录（或工具指定工作目录）构造隐式挂载根 `"workspace"`，并可通过命令行 `--mount <slot>=<dir>` 为 `"workspace"` 挂载局部槽位（第 4 章 4.1.1）。

示例一（虚构 0.2 常规入口 `eval-config.json`，展示多根装配、单跳 `load_overrides`、有序数组 `gds_names` 与外部 `netlist_map`）：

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

示例二（虚构 0.2 单 cell 测试入口 `single_cell` 的 `eval-config.json`，展示目标 `@cell`、工艺实现、类型区分实参、网表声明及顶层 `netlist_binding`）：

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

## E.6 OpenPDK 公私分离交付清单（`delivery-manifest.public.json` / `delivery-manifest.private.json`）

针对开源/公开设计层与受保护工艺实现层同源构建与交付审计（第 4 章 4.1.1、E.5），命令行交付入口 `laylark deliver --config <eval-config.json> --out-dir <DIR> [--public-root <ID>]... [--private-root <ID>]... [--production] [--check ...]` 在写出标准构建产物（`layout.gds`、`structure-manifest.json`、`check-evidence.json`、`eval-report.json`，以及开启 `--check` 时的 `check-report.json`）的同时，在 `<DIR>` 下额外生成一对公私分离的 **SHA-256** 交付清单文件：

1. **有效公开根划分与覆写安全预检**：
   - 挂载根默认按 `roots.<id>.visibility`（缺省 `"public"`）划分公开根与私有根；CLI `--public-root <ID>` 与 `--private-root <ID>` 可在单次交付中显式覆写分类（同一 `root_id` 同时传入两者或不存在于 `roots` 中时拒绝执行）；
   - 对全部有效公开根，`laylark deliver` 在求值前强制执行 `@slot` 槽位覆写守卫：除非该根在 `eval-config.json` 中显式声明 `"allow_overrides": "all"`，任何针对该公开根内部相对路径（非已声明 `@<slot>/...` 槽位）的 `load_overrides` 一律在预检期报 **`E4-10`**；
   - 两份清单中的所有标识与相对路径均经过宿主绝对路径脱敏校验（凡形如 `/...`、`\\...` 或 `<Drive>:/...` 的宿主绝对路径一律脱敏为 `"[redacted]"`；来自 `gds_search_paths` 与 `netlist_map` 搜索根的外部文件统一归入私有清单并以 `"gds_search:<idx>"` / `"netlist_search:<idx>"` 逻辑根名标识，绝不向公开清单泄漏私有根名、私有文件名、覆写映射或宿主机目录路径）。
2. **公开交付清单 `delivery-manifest.public.json`**（供公开仓库、合作方与同源复现核验）：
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
   其中 `private_boundary_summary.private_closure_sha256` 对全部私有输入文件的 `(序号, 类别, sha256)` 以及规范化后全部 `load_overrides` 条目的完整键值、`active` 触发状态与 `target_sha256` 计算确定性 SHA-256 承诺摘要，既不暴露任何私有路径或符号名，又能加密绑定本次交付所依赖的受保护工艺/补丁闭包。
3. **受保护私有交付清单 `delivery-manifest.private.json`**（供受控签核环境内部留档核验）：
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
   其中 `load_overrides[].active` 严格依据求值器在本次运行中真实解析命中的导入依赖边判定（而非仅按目标文件是否被其他路径顺带加载猜测），未触发条目的 `active` 为 `false`。
