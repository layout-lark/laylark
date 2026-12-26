# Laylark 0.2 Language Specification

This directory contains all 31 official chapters and appendices of the **Laylark 0.2 Language Specification** (Chapters 0–21 and Appendices A–I, with Appendix D deleted and Appendix B normative) alongside the official read-only built-in declaration stub [`laylark_builtins.pyi`](laylark_builtins.pyi).

- **Read online**: [https://layout-lark.github.io/laylark/spec/index.html](https://layout-lark.github.io/laylark/spec/index.html)
- **Authoritative baseline**: This English specification is the authoritative normative text for Laylark 0.2 (Chapter 0 §0.1.5).
- **Chinese reference translation**: [`zh/`](zh/README.md) ([read online](https://layout-lark.github.io/laylark/spec/zh/index.html))
- **Language file marker**: `from __future__ import laylark_0_2`
- **Predeclared prelude MD5 (Appendix I)**: `7095291bba5ab78d7a3f0021c7bbeb1b` (`1191` B UTF-8 LF; see [`appendix-i-prelude.md`](appendix-i-prelude.md))
- **Basic error codes (Chapter 20)**: 130 total (110 active · 20 retired; see [`20-errors.md`](20-errors.md))
- **License**: All specification documents in this directory are licensed under [Creative Commons Attribution 4.0 International (CC-BY-4.0)](LICENSE).

## Chapters and Appendices (31 documents)

| No. | Chapter (Authoritative English) | 中文参考译本 | Status |
| --- | --- | --- | --- |
| 0 | [Scope, Terms, and Conformance](00-scope.md) | [范围、用语与一致性](zh/00-scope.md) | Main text |
| 1 | [File Marker, Lexical Structure, and Syntax](01-syntax.md) | [文件标记、词法与语法](zh/01-syntax.md) | Main text |
| 2 | [Values and Types](02-values.md) | [值与类型](zh/02-values.md) | Main text |
| 3 | [Names, Statements, and Evaluation](03-evaluation.md) | [名字、语句与求值](zh/03-evaluation.md) | Main text |
| 4 | [Modules, Mount Roots, and Assembly](04-modules.md) | [模块、挂载根与装配](zh/04-modules.md) | Main text |
| 5 | [Functions, Cells, and Entries](05-cells.md) | [函数、cell 与入口](zh/05-cells.md) | Main text |
| 6 | [Geometry Values and Regions](06-geometry.md) | [几何值与区域](zh/06-geometry.md) | Main text |
| 7 | [Layers: GDS Numbers, Aliases, and System Layers](07-layers.md) | [层：GDS 编号、别名与系统层](zh/07-layers.md) | Main text |
| 8 | [Placement, Grid, and Negative Layers](08-placement.md) | [放置、网格与负片](zh/08-placement.md) | Main text |
| 9 | [Readback and Flattening](09-readback.md) | [回读与摊平](zh/09-readback.md) | Main text |
| 10 | [GDS Data Model and Output](10-gds-output.md) | [GDS 数据模型与输出](zh/10-gds-output.md) | Main text |
| 11 | [Structure Names and Merging](11-structure-names.md) | [结构名与合并](zh/11-structure-names.md) | Main text |
| 12 | [External GDS and Layer Maps](12-external-gds.md) | [外部 GDS 与层映射](zh/12-external-gds.md) | Main text |
| 13 | [Nets, Pins, and Device Association](13-nets-pins.md) | [网络、引脚与器件关联](zh/13-nets-pins.md) | Main text |
| 14 | [Netlist Query Interface](14-netlist.md) | [网表查询接口](zh/14-netlist.md) | Main text |
| 15 | [Connectivity Rules](15-connectivity.md) | [连通规则](zh/15-connectivity.md) | Main text |
| 16 | [Assertions, Checker, and Waivers](16-assertions.md) | [断言、检查器与豁免](zh/16-assertions.md) | Main text |
| 17 | [Reports](17-reports.md) | [报告](zh/17-reports.md) | Main text |
| 18 | [Process Interfaces and Process Implementations](18-tech.md) | [工艺接口与工艺实现](zh/18-tech.md) | Main text |
| 19 | [Equivalence and Conformance](19-conformance.md) | [等价与一致性](zh/19-conformance.md) | Normative |
| 20 | [List of Basic Errors (Normative Summary)](20-errors.md) | [基本错误清单](zh/20-errors.md) | Normative summary |
| 21 | [Differences from Starlark (Normative Summary)](21-starlark-diff.md) | [与 Starlark 的差别](zh/21-starlark-diff.md) | Normative summary |
| A | [Built-in Functions, Constants, and Type Methods (Normative Summary)](appendix-a-builtins.md) | [内置函数、常数与类型方法清单](zh/appendix-a-builtins.md) | Normative summary |
| B | [Built-in Assertion Catalogue](appendix-b-assertions.md) | [内置断言类别目录](zh/appendix-b-assertions.md) | Normative |
| C | [Formatting](appendix-c-format.md) | [格式化](zh/appendix-c-format.md) | C.1 normative, the rest informative |
| D | [(deleted)](appendix-d-release.md) | [（已删除）](zh/appendix-d-release.md) | Deleted |
| E | [Delivery Formats](appendix-e-delivery.md) | [交付格式](zh/appendix-e-delivery.md) | Informative |
| F | [Implementation Advice](appendix-f-implementation.md) | [实现建议](zh/appendix-f-implementation.md) | Informative |
| G | [SPICE/CDL Netlist Dialect Reading Rules](appendix-g-spice-cdl.md) | [SPICE/CDL 网表方言读取规则](zh/appendix-g-spice-cdl.md) | Normative |
| H | [Spectre Netlist Dialect Reading Rules](appendix-h-spectre.md) | [Spectre 网表方言读取规则](zh/appendix-h-spectre.md) | Normative |
| I | [Predeclared Prelude](appendix-i-prelude.md) | [预声明前导库](zh/appendix-i-prelude.md) | Normative |

## Read-Only Built-In Type Declaration Stub

- [`laylark_builtins.pyi`](laylark_builtins.pyi): Read-only declaration stub for human reference, LSP completion, and AI agent prompting (never loaded at runtime).
