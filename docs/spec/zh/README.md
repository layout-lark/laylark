# Laylark 0.2 语言规范（中文参考译本）

本目录包含 **Laylark 0.2 语言规范** 全部 31 篇章节与附录的中文参考译本。规范性语义以父目录中的 [**英文权威文本（`docs/spec/`）**](../README.md) 为唯一基准（见第 0 章 0.1.5）。

- **在线阅读（中文参考版）**：[https://layout-lark.github.io/laylark/spec/zh/index.html](https://layout-lark.github.io/laylark/spec/zh/index.html)
- **在线阅读（英文权威版）**：[https://layout-lark.github.io/laylark/spec/index.html](https://layout-lark.github.io/laylark/spec/index.html)
- **语言版本标记**：`from __future__ import laylark_0_2`
- **预声明前导库 MD5（附录 I）**：`7095291bba5ab78d7a3f0021c7bbeb1b`（`1191` B UTF-8 LF，见 [`appendix-i-prelude.md`](appendix-i-prelude.md)）
- **配套只读类型声明桩**：[`../laylark_builtins.pyi`](../laylark_builtins.pyi)
- **许可证**：采用 [Creative Commons Attribution 4.0 International (CC-BY-4.0)](../LICENSE)。

## 章节与附录目录（31 篇）

| 编号 | 中文参考译本 | Authoritative English | 性质 |
| --- | --- | --- | --- |
| 0 | [范围、用语与一致性](00-scope.md) | [Scope, Terms, and Conformance](../00-scope.md) | 正文 |
| 1 | [文件标记、词法与语法](01-syntax.md) | [File Marker, Lexical Structure, and Syntax](../01-syntax.md) | 正文 |
| 2 | [值与类型](02-values.md) | [Values and Types](../02-values.md) | 正文 |
| 3 | [名字、语句与求值](03-evaluation.md) | [Names, Statements, and Evaluation](../03-evaluation.md) | 正文 |
| 4 | [模块、挂载根与装配](04-modules.md) | [Modules, Mount Roots, and Assembly](../04-modules.md) | 正文 |
| 5 | [函数、cell 与入口](05-cells.md) | [Functions, Cells, and Entries](../05-cells.md) | 正文 |
| 6 | [几何值与区域](06-geometry.md) | [Geometry Values and Regions](../06-geometry.md) | 正文 |
| 7 | [层：GDS 编号、别名与系统层](07-layers.md) | [Layers: GDS Numbers, Aliases, and System Layers](../07-layers.md) | 正文 |
| 8 | [放置、网格与负片](08-placement.md) | [Placement, Grid, and Negative Layers](../08-placement.md) | 正文 |
| 9 | [回读与摊平](09-readback.md) | [Readback and Flattening](../09-readback.md) | 正文 |
| 10 | [GDS 数据模型与输出](10-gds-output.md) | [GDS Data Model and Output](../10-gds-output.md) | 正文 |
| 11 | [结构名与合并](11-structure-names.md) | [Structure Names and Merging](../11-structure-names.md) | 正文 |
| 12 | [外部 GDS 与层映射](12-external-gds.md) | [External GDS and Layer Maps](../12-external-gds.md) | 正文 |
| 13 | [网络、引脚与器件关联](13-nets-pins.md) | [Nets, Pins, and Device Association](../13-nets-pins.md) | 正文 |
| 14 | [网表查询接口](14-netlist.md) | [Netlist Query Interface](../14-netlist.md) | 正文 |
| 15 | [连通规则](15-connectivity.md) | [Connectivity Rules](../15-connectivity.md) | 正文 |
| 16 | [断言、检查器与豁免](16-assertions.md) | [Assertions, Checker, and Waivers](../16-assertions.md) | 正文 |
| 17 | [报告](17-reports.md) | [Reports](../17-reports.md) | 正文 |
| 18 | [工艺接口与工艺实现](18-tech.md) | [Process Interfaces and Process Implementations](../18-tech.md) | 正文 |
| 19 | [等价与一致性](19-conformance.md) | [Equivalence and Conformance](../19-conformance.md) | 规范性 |
| 20 | [基本错误清单](20-errors.md) | [List of Basic Errors (Normative Summary)](../20-errors.md) | 规范性汇总 |
| 21 | [与 Starlark 的差别](21-starlark-diff.md) | [Differences from Starlark (Normative Summary)](../21-starlark-diff.md) | 规范性汇总 |
| A | [内置函数、常数与类型方法清单](appendix-a-builtins.md) | [Built-in Functions, Constants, and Type Methods (Normative Summary)](../appendix-a-builtins.md) | 规范性汇总 |
| B | [内置断言类别目录](appendix-b-assertions.md) | [Built-in Assertion Catalogue](../appendix-b-assertions.md) | 规范性 |
| C | [格式化](appendix-c-format.md) | [Formatting](../appendix-c-format.md) | C.1 规范性，其余资料性 |
| D | [（已删除）](appendix-d-release.md) | [(deleted)](../appendix-d-release.md) | 已删除 |
| E | [交付格式](appendix-e-delivery.md) | [Delivery Formats](../appendix-e-delivery.md) | 资料性 |
| F | [实现建议](appendix-f-implementation.md) | [Implementation Advice](../appendix-f-implementation.md) | 资料性 |
| G | [SPICE/CDL 网表方言读取规则](appendix-g-spice-cdl.md) | [SPICE/CDL Netlist Dialect Reading Rules](../appendix-g-spice-cdl.md) | 规范性 |
| H | [Spectre 网表方言读取规则](appendix-h-spectre.md) | [Spectre Netlist Dialect Reading Rules](../appendix-h-spectre.md) | 规范性 |
| I | [预声明前导库](appendix-i-prelude.md) | [Predeclared Prelude](../appendix-i-prelude.md) | 规范性 |
