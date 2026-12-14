# Laylark 0.1 语言规范（冻结基线）

本目录包含 **Laylark 0.1 冻结基线** 全部 31 篇正式章节与附录（第 0–21 章、附录 A–I，其中附录 D 已删、附录 B 为规范性附录）以及官方只读内置类型声明桩 [`laylark_builtins.pyi`](laylark_builtins.pyi)。

- **在线阅读**：[https://layout-lark.github.io/laylark/spec/index.html](https://layout-lark.github.io/laylark/spec/index.html)
- **语言版本标记**：`from __future__ import laylark_0_1`
- **预声明前导库 MD5（附录 I）**：`5ed1f90002c14c8cc21ba981302bcc17`（`1191` B UTF-8 LF，见 [`appendix-i-prelude.md`](appendix-i-prelude.md)）
- **基本错误编号（第 20 章）**：共 128 条（113 有效 · 15 作废保留，见 [`20-errors.md`](20-errors.md)）
- **工作文本说明**：开发与 0.1 冻结阶段以中文为工作文本；正式发布英文规范后以英文文本为规范基准（见第 0 章 0.1.5）。
- **许可证**：本目录全部规范文档采用 [Creative Commons Attribution 4.0 International (CC-BY-4.0)](LICENSE)。

## 章节与附录目录（31 篇）

| 编号 | 章节（中文工作文本） | English Title | 性质 |
| --- | --- | --- | --- |
| 0 | [范围、用语与一致性](00-scope.md) | Scope, terms and conformance | 正文 |
| 1 | [文件标记、词法与语法](01-syntax.md) | File marker, lexis and syntax | 正文 |
| 2 | [值与类型](02-values.md) | Values and types | 正文 |
| 3 | [名字、语句与求值](03-evaluation.md) | Names, statements and evaluation | 正文 |
| 4 | [模块、包与版本](04-modules.md) | Modules, packages and versions | 正文 |
| 5 | [函数、cell 与入口](05-cells.md) | Functions, cells and entries | 正文 |
| 6 | [几何值与区域](06-geometry.md) | Geometric values and regions | 正文 |
| 7 | [层：GDS 编号、别名与系统层](07-layers.md) | Layers: GDS numbers, aliases and system layers | 正文 |
| 8 | [放置、网格与负片](08-placement.md) | Placement, grid and negative layers | 正文 |
| 9 | [回读与摊平](09-readback.md) | Readback and flattening | 正文 |
| 10 | [GDS 数据模型与输出](10-gds-output.md) | The GDS data model and output | 正文 |
| 11 | [结构名与合并](11-structure-names.md) | Structure names and merging | 正文 |
| 12 | [外部 GDS 与层映射](12-external-gds.md) | External GDS and layer maps | 正文 |
| 13 | [网络、引脚与器件关联](13-nets-pins.md) | Nets, pins and device association | 正文 |
| 14 | [网表查询接口](14-netlist.md) | The netlist query interface | 正文 |
| 15 | [连通规则](15-connectivity.md) | Connectivity rules | 正文 |
| 16 | [断言、检查器与豁免](16-assertions.md) | Assertions, the checker and waivers | 正文 |
| 17 | [报告](17-reports.md) | Reports | 正文 |
| 18 | [工艺接口与工艺实现](18-tech.md) | Process interfaces and implementations | 正文 |
| 19 | [等价与一致性](19-conformance.md) | Equivalence and conformance | 规范性 |
| 20 | [基本错误清单](20-errors.md) | The list of basic errors | 规范性汇总 |
| 21 | [与 Starlark 的差别](21-starlark-diff.md) | Differences from Starlark | 规范性汇总 |
| A | [内置函数、常数与类型方法清单](appendix-a-builtins.md) | Built-in functions, constants and methods | 规范性汇总 |
| B | [内置断言类别目录](appendix-b-assertions.md) | Catalogue of assertion kinds | 规范性 |
| C | [格式化](appendix-c-format.md) | Formatting | C.1 规范性，其余资料性 |
| D | [（已删除）](appendix-d-release.md) | (deleted) | 已删除 |
| E | [交付格式](appendix-e-delivery.md) | Delivery formats | 资料性 |
| F | [实现建议](appendix-f-implementation.md) | Advice to implementers | 资料性 |
| G | [SPICE/CDL 网表方言读取规则](appendix-g-spice-cdl.md) | Reading SPICE and CDL netlists | 规范性 |
| H | [Spectre 网表方言读取规则](appendix-h-spectre.md) | Reading Spectre netlists | 规范性 |
| I | [预声明前导库](appendix-i-prelude.md) | The predeclared prelude | 规范性 |

## 配套只读类型声明桩

- [`laylark_builtins.pyi`](laylark_builtins.pyi)：供人工查阅、LSP 补全与 AI Agent 提示使用的只读内置类型声明桩（不参与解释器运行时加载）。
