# 第 4 章　模块、挂载根与装配

本章规定 Laylark 0.2 的模块系统与外部装配模型：显式挂载根（`roots`）与模块身份、对称的文件内符号私有与根内路径私有边界、显式单跳符号级重定向表（`load_overrides`）及加载前全量校验、唯一导入原语 `load(...)` 的语法与确定性解析流水线、导入封闭与多版本并存、唯一工艺实现绑定，以及挂载根级结构名改名规则（`gds_names`）。

Laylark 0.2 彻底移除了 0.1 的 `package(...)` 声明、`use(...)` 导入与 `"package"` 命名空间值类型、全局 `package_search_paths` / `package_map`、整目录包内容哈希（`package_md5`）、派生包 `extends`/`replaces` 及 `laylark.lock.json`：版本演化与对象级完整性全权交由外部管理层（如 TOA 或 Git），Laylark 仅按需读取实际加载的 `.lyk` 文件，并在求值报告与检查证据中逐文件记录原始字节的 MD5 摘要。

## 4.1 挂载根、模块身份与私有边界

4.1.1 **挂载根表（`roots`）与隐式单文件工作区根**：在 Laylark 0.2 中，工艺接口、工艺实现、单元库、IP 库与顶层设计均组织为普通的 `.lyk` 目录树，通过求值配置（第 0 章 0.4.1、附录 E.5）的**挂载根表 `roots`** 显式挂载给解释器。`roots` 是从唯一根标识 `root_id` 到挂载根配置对象的映射：

```text
roots: { root_id -> { path, label?, kind?, maturity?, visibility?, allow_overrides?, mounts?, gds_names? } }
```

各字段的规范语义如下（除下列八键外不得包含任何未知键；**不设** `md5` 或 `version` 字段，出现未知键或 JSON 对象重复键名报 `E4-10`）：

- **`root_id`**：挂载根在本次求值中的唯一标识，必须完整匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`（非空，首字符为 ASCII 字母、数字或下划线，后续字符允许连字符 `-`；禁止 `/`、`:`、`@`、`.`、空白与控制字符，以保证第 16 章 16.2.4 跨根限定名 `<root_id>/<rel_path>:<CellName>:<assert_name>` 与交付报告的无歧义解析）；
- **`path`**（必填，`string`）：宿主文件系统上的挂载根目录路径（相对路径统一以 `eval-config.json` 所在目录为基准，命令行直接传入时以当前工作目录为基准；`.lyk` 源码文件自身绝不得包含宿主绝对路径），须指向实际存在且可访问的目录（否则在加载前校验报 `E4-10`）；
- **`label`**（可选，`string` 或 `None`）：纯展示标签（例如 `"util@v1"` 或外部管理工具对象名 `"lay_a1b2..."`），**仅用于求值报告、检查证据与诊断展示**，绝不参与模块路径解析、`@cell` 缓存键（第 5 章 5.4.2）、`arg_hash()`（第 11 章 11.1.2，`arg_hash()` 同时不包含 `root_id` 与 `label`）或任何等价比较；
- **`kind`**（可选，`string`，默认 `"module"`，不可为 `null`）：取值限于 `"module"` 或 `"data"`（其他取值或 `null` 在预检时报 `E4-10`）。设为 `"data"` 的挂载根为**纯数据挂载根（OpenPDK 数据槽）**：
  - *配置预检约束*：禁止将 `"data"` 根选作 `entry_root`、`single_cell.root` 或 `single_cell.tech.root`，亦禁止通过 `load_overrides` 将来自 `"data"` 根的导入重定向到 `"module"` 根（违者在预检时报 **`E4-10`**）；
  - *纯数据 AST 与求值守卫*：加载 `"data"` 根内的任意 `.lyk` 模块时，禁止出现 `def`（含 `@cell`、`@entry`）、`class`、`while` 语句及 `lambda` 表达式，禁止经 `load(...)` 从任何非 `"data"` 挂载根导入符号，且模块执行完毕时全部顶层绑定值（递归进入容器）仅允许为纯数据（`None`、`bool`、`int`、`num`、`string`、`bytes` 以及仅含纯数据的 `tuple`、`list`、`set`、`dict`——允许如 `150 * nm`、`num("1/3")` 等精确数值运算与 `if`/`for` 查表构造，拒绝 `Layer`、`Shape`、`Pin`、函数、类等非纯数据领域值）；违反任一项报 **`E4-10`**；
- **`maturity`**（可选，`string`，默认 `"release"`，不可为 `null`）：取值限于 `"release"` 或 `"placeholder"`（其他取值或 `null` 在预检时报 `E4-10`）。设为 `"placeholder"` 的挂载根表示开发期公开占位实现（并在求值报告、检查证据 `source_inputs.roots[]` 与交付清单中显式记录）；当求值配置顶层 `"production": true` 或 CLI 传入 `--production` 时，若入口根或沿模块加载传递闭包（含 `single_cell` 目标根与工艺根）实际触及任何 `"maturity": "placeholder"` 的挂载根，立即报 **`E4-10`** 并给出从入口到该占位根的依赖链；
- **`visibility`**（可选，`string`，默认 `"public"`，不可为 `null`）：取值限于 `"public"` 或 `"private"`（其他取值或 `null` 在预检时报 `E4-10`），供 `laylark deliver` 划分公开交付清单与受保护私有交付清单（附录 E.6）；
- **`allow_overrides`**（可选，`string`，默认 `"all"`，不可为 `null`）：取值限于 `"all"`、`"slots"` 或 `"none"`（其他取值或 `null` 在预检时报 `E4-10`），限制以本根为 `caller_root` 的 `load_overrides` 规则——`"none"` 拒绝一切来自本根的 `load_overrides`；`"slots"` 仅允许重定向跨根逻辑槽位导入 `"@<slot>/..."`、拒绝覆盖本根内相对路径 `"./..."`（违者在配置预检时报 **`E4-10`**）。此外，在 `laylark deliver` 交付模式下，所有有效公开根（`visibility == "public"` 或 CLI `--public-root` 指定且未被 `--private-root` 划为私有的根）默认按 `"slots"` 拦截对公开根内部相对路径的覆写，除非在 `eval-config.json` 中对该根显式写明 `"allow_overrides": "all"`（违者报 **`E4-10`**）；
- **`mounts`**（可选，`dict[string, string]`，默认空字典）：`{ slot -> target_root_id }`，严格**局部于本 `root_id`** 的跨根槽位映射。每个 `slot` 须匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`，每个 `target_root_id` 必须在 `roots` 中存在（否则报 `E4-10`）。不同挂载根可以将同一局部槽位名（例如 `"pdk"`）各自映射到完全不同的目标挂载根而互不冲突；不同挂载根之间的 `mounts` 允许构成根级环路（只要实际加载的模块依赖图无环，模块级循环依赖按 4.3.3 报 `E4-5`）；
- **`gds_names`**（可选，有序规则数组 `list[{"pattern": string, "template": string}]`，默认空数组 `[]`）：作用于本 `root_id` 自身模块顶层 `@cell` 默认结构名的有序改名规则数组，取代 0.1 的 `use(..., names=...)`（每项仅允许 `"pattern"` 与 `"template"` 两个字符串键，禁止重复 `"pattern"`，详见 4.5 节与第 11 章 11.1.3）。

**无配置单文件运行（隐式单根 `"workspace"`）**：当用户不提供 `eval-config.json` 而直接以命令行运行单个 `.lyk` 文件时，解释器自动建立唯一隐式挂载根，其 `root_id` **固定为 `"workspace"`**（`path` 取命令行显式指定的工作区目录，未指定时取入口 `.lyk` 文件所在目录；CLI 可提供 `--mount slot=dir` 快捷选项，语义上等价于在 `roots` 中新增挂载根并登记到 `"workspace"` 的 `mounts` 表中，相对 `dir` 以当前工作目录为基准）。单文件模式与显式 `roots` 配置遵守完全相同的路径边界与模块语义。

4.1.2 **模块身份、统一物理包含校验、按需加载与单次冻结**：

- **唯一模块身份**：本次求值中，每一个 `.lyk` 模块由二元组 **`(root_id, canonical_rel_path)`** 唯一标识，其中 `canonical_rel_path` 是该文件相对于 `roots[root_id].path` 的规范 POSIX 相对路径（以 `/` 分隔，无前导 `./` 或 `/`、无 `.` 或 `..` 段，以 `.lyk` 结尾）；
- **统一 `.lyk` 物理包含与防符号链接逃逸校验算法**：全部 `.lyk` 定位器——包括 `entry_file`、`single_cell.file`、`single_cell.tech.file` 以及每次 `load(...)` 解析所得目标（含 `load_overrides` 目标）——统一按下列四步校验物理边界：
  1. 将 `roots[target_root].path` 解析为规范物理根目录 `real_root`（必须为存在且可访问目录）；
  2. 校验相对路径为非空 POSIX 相对路径且以 `.lyk` 结尾，不含前导 `/`、空路径段、`\`、盘符前缀、NUL 字符、任何名为 `.git` 的路径段或越出 `target_root` 的 `..`；
  3. 从 `real_root` 起逐段沿文件系统解析 `target_rel` 涉及的每一级路径段（含中间目录与叶文件符号链接）：严禁悬空符号链接、符号链接成环，严禁任意中间段或最终解析路径包含或穿越名为 `.git` 的路径段，且最终真实路径 `real_file` 必须严格位于 `real_root` 目录树之内；
  4. `real_file` 必须指向实际存在的**常规文件**（非目录、FIFO、设备文件等）。
  上述校验用于配置级定位器（`entry_file`、`single_cell.file`、`single_cell.tech.file`）失败时报 **`E4-10`**（4.2.3）；用于 `load(...)` 目标（含 `load_overrides` 触发后的目标）失败时报 **`E4-1`**（4.3.3）；
- **按需加载**：解释器从选定入口模块（`(entry_root, entry_file)`，或单 cell 测试入口按第 5 章 5.7.1 顺序定位的模块）出发，仅加载并执行经 `load(...)`（及 `load_overrides`）实际触及的 `.lyk` 文件，不扫描或执行挂载根内未被依赖树触及的文件，也不计算整目录内容哈希；
- **单次执行与永久冻结**：同一 `(root_id, canonical_rel_path)` 在同一次求值中被多处 `load(...)` 或 `load_overrides` 引用时，只执行一次顶层代码并立即按第 2 章 2.6.2 递归永久冻结全部顶层绑定，所有引用方共享完全相同的已冻结值与唯一类对象（`is` 意义下的同一对象身份）；
- **同物理目录的多根挂载**：若同一物理目录在 `roots` 中以两个不同的 `root_id` 分别挂载（例如为了赋予两套不同的 `gds_names` 前缀或不同的局部 `mounts` 槽位映射），二者具有不同的模块身份 `(root_id_1, rel_path)` 与 `(root_id_2, rel_path)`，各自独立加载、独立冻结、拥有各自的 `cell_source` 与**互不相同的名义类对象**（详见 4.4.2 与 4.5.2）。

4.1.3 **模块导出规则与对称私有边界**：Laylark 0.2 在符号层级与文件路径层级建立对称的两级私有边界：

1. **文件内符号私有（沿用 0.1）**：在任意 `.lyk` 模块中，以 `_` 开头的顶层绑定以及由 `load(...)` 建立的绑定均为**文件内局部绑定**，不随该模块对外导出；模块仅导出本文件在顶层直接定义或赋值（`def`、`@cell`、`@entry`、`class` 与普通顶层赋值）且不以 `_` 开头的名字。门面模块若需显式再导出经 `load(...)` 引入的符号，可先绑定为 `_` 前缀别名再赋给公开名（例如 `load("./nmos.lyk", _NMOS="NMOS"); NMOS = _NMOS`，不违反第 3 章 3.1.7 禁止覆写导入名的规则）。请求目标模块不存在的名字、`_` 开头私有名字或目标模块经 `load(...)` 引入的文件内局部绑定，报基本错误 **`E4-2`**；
2. **根内文件/目录私有（0.2 新增）**：若一个 `.lyk` 模块在其所属挂载根内的规范相对路径中，**任一路径段以 `_` 开头**（例如 `_common.lyk`、`_internal/helper.lyk`、`stages/_priv/lut.lyk`），则该文件属于**本根私有模块**——它**允许**被同一 `root_id` 内的其他模块通过本根内相对路径 `load(...)` 加载，亦允许作为所属根自身的 `entry_file` 或 `single_cell.file`（及同根 `single_cell.tech.file`），但**严禁**被其他挂载根通过跨根逻辑路径 `load("@slot/...", ...)` 加载（未命中 `load_overrides` 时报 **`E4-2`**），亦**严禁**作为 `load_overrides` 的目标文件 `to_path` 或跨根 `single_cell.tech.file`（加载前全量校验报 **`E4-10`**）。

注（资料性——`class` 文件组织约定）：Laylark 0.2 语言本身**不强制**将 `class` 定义拆分到单独的 `.lyk` 文件中，保留单文件自包含示例、局部静态辅助类与快速原型的便利；外层生态工具（例如 TOA 封装校验器）可以在语言之上自行约束业务版图文件不得内嵌工艺类，从而确保跨对象替换与工艺移植点统一落在 `load(...)` 边界上。

## 4.2 装配配置与显式单跳重定向（`load_overrides`）

4.2.1 **装配配置的入口定位与外部输入**：求值配置（`eval-config.json`，第 0 章 0.4.1、附录 E.5）除 4.1.1 的 `roots` 表外，还规定本次运行的入口与可选外部覆盖表：

- **常规入口定位**：`entry_root`（必须在 `roots` 中存在）、`entry_file`（相对 `entry_root` 的合法 `.lyk` POSIX 相对路径，不含 `..`/`.git`/前导 `/`、`\`，符号链接须留在 `entry_root` 内）与可选 `entry_name`（第 5 章 5.6.1）；
- **单 cell 测试入口定位（`single_cell`）**：使用 `(root, file, cell)` 定位目标 `@cell` 并使用 `(root, file, class)` 定位所绑定的具体工艺实现类（第 5 章 5.7.1），不再使用包名与版本坐标；
- **可选单跳符号级重定向表 `load_overrides`**（4.2.2）、**可选生产门禁布尔开关 `production`**（默认 `false`，4.1.1、4.2.3）与**可选外部逻辑网表覆盖表 `netlist_map`**（第 14 章 14.6.1）。

4.2.2 **显式单跳符号级重定向（`load_overrides`）**：求值配置可以提供可选顶层数组 `load_overrides`，在不修改任何不可变库源码的前提下，将特定调用方的某项 `load(...)` 符号请求原地重定向到另一挂载根、模块及导出符号（例如将两个独立模拟 IP 库各自写的 `load("@pdk/tech.lyk", "TechX")` 与顶层的 `load("./fab_binding.lyk", "ChipSky130")` 统一重定向到 `pdk_sky130/sky130.lyk` 的 `Sky130`）。每条规则仅允许包含下列七个键（禁止未知键，可选键省略或为 `null` 表示根级规则）：

```text
{ caller_root, caller_file?, from_path, from_symbol, to_root, to_path, to_symbol }
```

各语义规则如下：

1. **单跳不传递**：`load(...)` 语句中的每一个被请求符号项，至多查询一次 `load_overrides`。一旦命中，直接定位到 `(to_root, to_path, to_symbol)`，**不再**对目标结果二次查表；目标模块 `(to_root, to_path)` 内部自己的 `load(...)` 语句在 `to_root` 的上下文中独立解析（查询 `to_root` 对应的 `load_overrides` 与 `to_root.mounts`）。链式规则、双向交换、多对一汇合及 `to_root == caller_root`（如根级重定向叠加单文件豁免）均合法；
2. **先于 `mounts` 与原目标文件查表**：对一条 `load(path, ...)` 语句的每个符号项，先做 4.3.2 路径词法合法性校验与规范化，再立即查 `load_overrides`：
   - 即使 `from_path` 为跨根路径 `"@pdk/tech.lyk"` 且 `"pdk"` **并未**登记在 `caller_root.mounts` 中，只要该条 `load(...)` 中全部被请求符号均命中 `load_overrides`，该语句完全合法；仅未命中 `load_overrides` 的符号项才继续查询 `caller_root.mounts`（缺失时报 **`E4-9`**）；
   - 即使 `from_path` 为本根相对路径（如 `"./fab_binding.lyk"`）且该原文件不存在于磁盘，只要该条 `load(...)` 中全部被请求符号均命中 `load_overrides`，亦不会去打开原文件；
3. **`from_path`、`caller_file`、`to_path` 规范化与无碰撞匹配键**：
   - **跨根 `from_path`**（以 `@` 开头）：按 `"@<slot>/<canonical_rel>.lyk"` 规范化后匹配（折叠单 `.` 段，拒绝前导 `/`、空段、`..`、`\`、盘符、`.git` 或非 `.lyk` 后缀；首字符恒为 `@`）；
   - **本根相对 `from_path`**（不以 `@` 开头）：相对于 `caller_root` 根目录规范化后**固定保留 `"./"` 前缀**（写作 `"./<canonical_rel>.lyk"`，例如 `"fab_binding.lyk"` 与 `"./fab_binding.lyk"` 均规范化为 `"./fab_binding.lyk"`，`"sub/./tech.lyk"` 规范化为 `"./sub/tech.lyk"`，指向根内名为 `@pdk` 子目录的 `"./@pdk/a.lyk"` 规范化为 `"./@pdk/a.lyk"`）。源码本根 `load(...)` 相对路径按调用文件所在目录解析并规范化到 `caller_root` 后同样加 `"./"` 前缀（子目录模块 `sub/a.lyk` 写 `load("../fab_binding.lyk", ...)` 规范化为 `"./fab_binding.lyk"`）。由此，本根 `canonical_from_path` 首字符恒为 `.`、跨根 `canonical_from_path` 首字符恒为 `@`，二者严格互斥，彻底消除 `load("./@pdk/a.lyk", "X")` 与 `load("@pdk/a.lyk", "X")` 之间的键碰撞；
   - **`caller_file` 与 `to_path` 规范化**：`caller_file`（非 `null` 时）与 `to_path` 均先按相对各自所属挂载根的 POSIX 路径折叠单 `.` 段并去掉可选前导 `"./"`，规范化为无前导 `"./"` 的 `<canonical_rel>.lyk`（分别匹配模块身份的 `canonical_rel_path`）；其中 `to_path` 严禁包含任何以 `_` 开头的路径段，而 `caller_file` 允许含 `_` 路径段；
   - **唯一性与优先级**：每条规则的唯一匹配键为规范化后的四元组 **`(caller_root, canonical_caller_file_or_None, canonical_from_path, from_symbol)`**；任意两条规则规范化后键相同报 **`E4-10`**。若对同一 `(caller_root, canonical_from_path, from_symbol)` 同时存在指定 `caller_file`（文件级）与省略 `caller_file`（根级）两条规则，则**合法共存，且对该 `caller_file` 文件级规则优先于根级规则**；
4. **类身份与冻结值合流**：多处 `load(...)` 或多条 `load_overrides` 指向同一目标 `(to_root, to_path, to_symbol)` 时，依据 4.1.2 只加载并冻结 `(to_root, to_path)` 一次，各方获得的类对象与冻结值严格为同一对象（`is` 为真），从而使不同不可变库中各自引用的工艺类原地合流到同一个工艺接口类或具体实现类；
5. **不改写源码与逐项报告**：`load_overrides` 不修改磁盘源码；若生效的 `load_overrides` 非空，求值报告须按规范化键 `(caller_root, caller_file or "", canonical_from_path, from_symbol)` 升序完整列出全部配置条目（含未触发条目，第 17 章 17.2.1、附录 E.4.1）。

4.2.3 **加载前全量配置校验（`E4-10` 与 `E11-5` 分界）**：在加载任何用户 `.lyk` 模块之前，解释器必须先对装配配置（含拒绝配置文件任意 JSON 对象中的重复成员名，违者报 **`E4-10`**）中的 `roots`、`mounts`、`gds_names`、`load_overrides` 及入口定位（`entry_root`/`entry_file` 或 `single_cell`）执行**全量前置校验（包括本次求值不会触发的挂载根与重定向条目）**：

1. 顶层可选 `"production"` 若提供必须为严格布尔值（写 `null` 或非布尔值报 **`E4-10`**）；`roots` 必须为非空对象；每个 `root_id` 完整匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`；每个值对象仅允许 `path`（必填非空字符串，对应存在且可访问目录，相对路径以配置文件目录为基准、CLI 传入时以当前工作目录为基准）、`label`（可选字符串或 `null`）、`kind`（可选 `"module"` \| `"data"`，不可为 `null`）、`maturity`（可选 `"release"` \| `"placeholder"`，不可为 `null`）、`visibility`（可选 `"public"` \| `"private"`，不可为 `null`）、`allow_overrides`（可选 `"all"` \| `"slots"` \| `"none"`，不可为 `null`）、`mounts`（可选对象或 `null`，省略或 `null` 均规范化为空对象 `{}`）与 `gds_names`（可选规则数组或 `null`，省略或 `null` 均规范化为空数组 `[]`），出现未知键（含已移除的 `md5`、`version`）或非法枚举值报 **`E4-10`**；
2. 每个 `mounts` 的每个槽位键完整匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`，值必须为 `roots` 中已登记的 `root_id`，否则报 **`E4-10`**；
3. 每个 `gds_names` 省略或显式写为 `null` 时均规范化为空数组 `[]`（不报错误）；非 `null` 时必须为有序数组，每个元素仅允许 `"pattern"`（非空字符串）与 `"template"`（字符串）两键，且同一数组内不得出现重复的 `"pattern"`（形状、未知键、非字符串值或重复 `"pattern"` 报 **`E4-10`**），随后每条 `"template"` 必须通过第 11 章 11.1.3 的模板语法校验（仅支持 `{name}` 与 `{{`/`}}`，非法占位符或未配对花括号报 **`E11-5`**）；
4. `load_overrides`（若提供）必须为数组；每项仅允许 4.2.2 所列七键：`caller_root` 与 `to_root` 均必须在 `roots` 中存在；`caller_file`（若给出且非 `null`）须为合法根内 `.lyk` 相对 POSIX 路径（禁前导 `/`、空段、`..`、`\`、盘符、`.git`，允许含 `_` 路径段以便根内私有模块发起的 `load` 也可被重定向）；`from_path` 须为合法的跨根 `"@<slot>/<rel>.lyk"` 或根内相对 `.lyk` 路径（规则同 4.3.2，无 `..` 越出根、无 `.git`）；**`to_path` 须为合法的非 `_` 私有 `.lyk` 相对 POSIX 路径**（禁前导 `/`、空段、`..`、`\`、盘符、`.git` 及**任何以 `_` 开头的路径段**）；`from_symbol` 与 `to_symbol` 均须为合法的 Laylark 非 `_` 开头标识符（不得为保留关键字）；全部规则按 4.2.2 第 3 项规范化后不得存在重复四元组键。任一项违规报 **`E4-10`**（触发重定向时目标文件物理不存在或符号链接越界按 4.3.3 报 `E4-1`，目标符号未导出报 `E4-2`）；
5. 入口与单 cell 定位校验：`entry_root`（常规入口）或 `single_cell.root` 与 `single_cell.tech.root`（单 cell 测试入口）必须在 `roots` 中存在；`entry_file`、`single_cell.file` 与 `single_cell.tech.file` 均须通过 4.1.2 统一 `.lyk` 物理包含与防符号链接逃逸校验（词法非法、越出所属挂载根、触及 `.git`、符号链接悬空/成环/逃逸、文件缺失或非常规文件一律在预检时报 **`E4-10`**）；`entry_file` 与 `single_cell.file` 位于其所属根内，允许包含 `_` 路径段，但当 `single_cell.tech.root != single_cell.root` 时，`single_cell.tech.file` 严禁包含 `_` 开头私有路径段且 `single_cell.tech.class` 须为非 `_` 公开标识符（违者报 **`E4-10`**）；`entry_name`（若有）、`single_cell.cell` 与 `single_cell.tech.class` 均须为合法 Laylark 非关键字标识符（语法非法报 **`E4-10`**；加载后缺失或符号种类不符分别按第 5 章 5.6.1、5.7.1 报 `E4-2` / `E5-5`）；若 `single_cell` 提供可选 `netlist_binding`（非 `null` 时），预检阶段仅检查其外层对象形状与字段类型（仅允许 `netlist`、`subckt`、`netmap`、`devmap` 四键，`netlist` 与 `subckt` 须为非空 `string`，可选 `netmap` 与 `devmap` 须为 `dict[string, string]` 或 `null`，违者报 **`E4-10`**），其逻辑网表/子电路/端口/器件存在性语义校验推迟至第 5 章 5.7.1–5.7.2 合成入口的 `place(...)` 提交步报 **`E14-4`**。

## 4.3 唯一导入原语 `load(...)`

4.3.1 **顶层位置限制与语法**：`load(...)` 是 Laylark 0.2 唯一的模块导入原语，沿用 Starlark 与 Python 调用语法交集（第 0 章 0.3.1、第 1 章 1.4.3）的封闭 `LoadStmt` 语法：

```ebnf
LoadStmt  = 'load' '(' STRING ',' LoadItems [','] ')' NEWLINE
LoadItems = STRING (',' STRING)* (',' LoadAlias)*
          | LoadAlias (',' LoadAlias)*
LoadAlias = IDENT '=' STRING
```

- `path` 与每项中的被导入符号名均必须为直接写出的普通 `string` 字面量（非 f-string、非表达式）；
- **位置项须在别名项之前**：全部裸符号项（`STRING`）必须书写在任何别名绑定项（`IDENT '=' STRING`）之前（与 Python/Starlark 位置实参先于关键字实参规则一致；在别名项之后再写裸符号项在语法分析阶段报 **`E1-3`**）；
- **至少加载一个符号与符号字面量合法性**：不带任何符号项（例如 `load("./b.lyk")`）报 **`E4-1`**；禁止 `*args`/`**kwargs` 展开（报 **`E1-3`**）；裸符号项 `"SYM"` 同时用作本地绑定标识符，其内容必须为合法 Laylark 非保留关键字标识符（空串、含空白/标点、数字开头或保留关键字如 `load("./a.lyk", "123")`、`load("./a.lyk", "def")` 报 **`E1-3`**；合法的 `_` 开头标识符如 `load("./a.lyk", "_x")` 在步骤 6 导出查表时报 **`E4-2`**）；别名项 `alias="SYM"` 中若 `"SYM"` 不是合法标识符字符串，同样在步骤 6 因不存在于目标导出集合报 **`E4-2`**；
- `load(...)` 必须**直接写成模块顶层的一条语句**；写在函数体（`def`、`@cell`、`@entry` 与类的方法）、`class` 类体或任何控制流块（包括模块顶层的 `if`、`for`、`while` 分支）中，一律报主错误码 **`E4-1`**；
- `load(...)` 建立的本地名（裸项 `"SYM"` 绑定为 `SYM`，别名项 `alias="SYM"` 绑定为 `alias`）为当前模块的**文件内局部定义名**：不随当前模块对外导出（4.1.3），不得重复定义或被模块顶层赋值覆写（第 3 章 3.1.7，`E3-3`），亦不得以系统常量 `ABSTRACT`/`DBU`/`GRID` 为绑定名（第 3 章 3.1.9，`E3-12`）。

4.3.2 **两种 `path` 形式与路径规则**：`load(path, ...)` 的首参 `path` 严格区分下列两种字面量形式，任一形式违反词法/路径约束一律报基本错误 **`E4-1`**：

1. **本根内相对路径（不以 `@` 开头）**：
   - 必须是以 `/` 分隔的非空相对 POSIX 路径，以 `.lyk` 结尾（例如 `"./nmos.lyk"`、`"../common/via.lyk"`、`"sub/a.lyk"`、`"./_common.lyk"`；若本根目录下存在名为 `@pdk` 的普通子目录，须写作 `"./@pdk/a.lyk"` 以区别于下述跨根路径）；
   - 禁止以 `/`、`@` 或盘符（如 `C:`）开头，禁止包含反斜杠 `\`、NUL 字符、空路径段（`//`）或任何名为 `.git` 的路径段；
   - 按**当前 `.lyk` 文件所在目录**解析并做词法规范化，结果不得越出当前挂载根 `caller_root`（即规范化后不得残留指向根外的 `..`）；
   - 允许访问同挂载根内路径段以 `_` 开头的私有文件或目录（4.1.3 第 2 项）。
2. **跨根逻辑路径（以 `@` 开头）**：
   - 必须写作 `"@<slot>/<rel_path>.lyk"`，其中 `<slot>` 为当前调用方挂载根 `mounts` 表中的局部槽位名，须完整匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`（非全局包名，禁止 `@` 后为空、无 `/` 或含非法字符）；
   - `/` 之后的 `<rel_path>.lyk` 必须为严格相对 POSIX 路径且以 `.lyk` 结尾，禁止前导 `/`、空路径段（`//`）、`..` 路径段、反斜杠 `\`、盘符、NUL 字符或 `.git` 路径段（单 `.` 路径段在规范化时折叠）；
   - 未命中 `load_overrides` 时，`<rel_path>.lyk` 的任意路径段均不得以 `_` 开头（否则按 4.3.3 报 `E4-2`）。

4.3.3 **执行时机与确定性六步解析流水线**：模块顶层语句按源码书写顺序执行（第 3 章 3.5.1）；每执行到模块 `(caller_root, caller_file)` 中的一条 `load(path, item_1, ..., item_k)` 语句时，解释器按下列确定次序解析，遇首个失败步骤立即报错：

1. **路径词法校验与规范化**：按 4.3.2 校验 `path`（违者报 **`E4-1`**），求得与 4.2.2 第 3 项一致的规范来源路径 `canonical_from_path`（跨根为 `"@<slot>/<canonical_rel>.lyk"`；本根为相对于 `caller_root` 根目录并固定带 `"./"` 前缀的 `"./<canonical_rel>.lyk"`，对应模块相对路径为 `<canonical_rel>.lyk`）；
2. **逐项从左到右决定全部目标三元组 `(target_root_i, target_rel_i, target_symbol_i)`（$i = 1, \dots, k$）**：按源码书写次序从左到右处理全部项 `(local_name_i, req_symbol_i)`：
   - **优先查 `load_overrides`（单跳）**：先查文件级键 `(caller_root, caller_file, canonical_from_path, req_symbol_i)`，未命中再查根级键 `(caller_root, None, canonical_from_path, req_symbol_i)`。命中即取规范化后的 `(to_root, to_path, to_symbol)`，**跳过 `mounts` 查表与跨根 `_` 路径检查**（`to_path` 与 `to_symbol` 已在 4.2.3 保证非私有）；
   - **未命中且为跨根路径 `"@<slot>/<canonical_rel>.lyk"`**：先在 `caller_root.mounts` 中查找 `<slot>`，缺失时报基本错误 **`E4-9`**；再核对 `<canonical_rel>.lyk` 的任一路径段是否以 `_` 开头，若是时报基本错误 **`E4-2`**（禁止跨根加载本根私有文件或目录）；通过后目标为 `(caller_root.mounts[slot], canonical_rel, req_symbol_i)`；
   - **未命中且为本根相对路径 `"./<canonical_rel>.lyk"`**：目标为 `(caller_root, canonical_rel, req_symbol_i)`；
3. **按不同目标模块首次出现的从左到右顺序依次执行第 3–5 步**：由于 `load_overrides` 可使同一 `load(...)` 语句的不同符号项分别指向不同目标模块 `(target_root, target_rel)`，解释器先按 `i = 1, ..., k` 提取去重后的有序目标模块列表 $M_1, M_2, \dots, M_m$（以各模块首次出现的先后次序为准），随后对每个 $M_j = (\text{target\_root}, \text{target\_rel})$ 依次完成：
   - **物理文件存在性与符号链接边界校验**：对 $(\text{target\_root}, \text{target\_rel})$ 执行 4.1.2 统一物理包含与防符号链接逃逸校验；违反任一项报基本错误 **`E4-1`**；
   - **模块级循环依赖检测**（第 4 步）：检查 $M_j$ 是否已位于当前活动模块加载栈中；若是，报基本错误 **`E4-5`**（诊断列出形成环路的 `(root_id, rel_path)` 加载链）；
   - **单次深度优先加载与永久冻结**（第 5 步）：若 $M_j$ 尚未加载，则校验其首句文件标记为 `from __future__ import laylark_0_2`（否则报 `E1-1`，第 1 章 1.5 节），完成词法/语法分析、静态检查、按源码顺序深度优先执行顶层语句并递归永久冻结（第 2 章 2.6.2、第 3 章 3.5.1）；同一 `load(...)` 语句中多个项解析到同一 $M_j$ 时仅加载一次；
4. **逐项从左到右导出符号查表与绑定（第 6 步）**：在 $M_1, \dots, M_m$ 全部加载并冻结后，按源码次序 $i = 1, \dots, k$ 在对应已冻结目标模块 `(target_root_i, target_rel_i)` 的对外导出集合（4.1.3 第 1 项）中查找 `target_symbol_i`；若不存在、以 `_` 开头、非合法标识符或为目标模块经 `load(...)` 引入的文件内局部绑定，报基本错误 **`E4-2`**。查找成功后将 `local_name_i` 绑定为该冻结值。

## 4.4 导入封闭、多版本并存与唯一工艺实现

4.4.1 **导入封闭与不隐式覆盖**：每个 `.lyk` 文件仅在自身、预声明块（含预声明前导库 `BaseTech`，附录 I）与自身显式 `load(...)` 导入的范围内解析名字。导入方的任何定义绝不进入被导入模块；被导入模块的文件内私有绑定与挂载根内 `_` 私有文件绝不向外部泄漏。同一模块顶层范围内，每个定义名只能绑定一次，同名冲突报 `E3-3`（第 3 章 3.1.7）。

4.4.2 **多作者局部槽位隔离与多版本并存**：由于 `mounts` 严格局部于每个 `root_id`，Laylark 0.2 天然支持多作者库零碰撞组合与同一库的多版本并存，无需任何全局包坐标或版本解析机制：

- **同名局部槽位零碰撞**：例如不可变库 `pkg_a` 与 `pkg_b` 可以同时在源码中写 `load("@pdk/tech.lyk", "TechX")`；装配配置只需在 `roots` 中令 `pkg_a.mounts["pdk"] = "pkg_c"`、`pkg_b.mounts["pdk"] = "pkg_d"`，两者即分别加载各自独立的接口模块，绝不发生全局命名冲突；
- **多版本同库并存与 GDS 命名去冲突**：例如 `pkg_a` 挂载 `util_v1`、`pkg_b` 挂载 `util_v2`；两份不同版本的工具库各自作为独立 `root_id` 加载与冻结，互不干扰。若两份版本在输出中生成同名 GDS 结构，一律按第 11 章 11.3 节的合并规则处理（几何等价且对外字段一致则合并，否则报 `E11-1`）；装配配置可在 `roots.util_v1.gds_names` 与 `roots.util_v2.gds_names` 中分别赋予不同前缀（如 `[{"pattern": "*", "template": "u1_{name}"}]` 与 `[{"pattern": "*", "template": "u2_{name}"}]`），无需修改库源码即可彻底避免 `STRNAME` 碰撞；
- **名义类身份、单实现不变量与工艺重定向边界（正反示例）**：Laylark 保留严格的名义类继承（`I in bound_impl.mro`）与单次运行单一工艺实现不变量（4.4.3、第 18 章 18.3–18.4）：
  1. **同物理目录挂成两根产生两份独立名义类（反例与正例）**：若将同一工艺接口目录 `./std_cmos` 分别挂为 `iface_a` 与 `iface_b` 两个 `root_id`，则 `(iface_a, "iface.lyk")` 定义的 `StdCmos` 与 `(iface_b, "iface.lyk")` 定义的 `StdCmos` 是两个互不相同的类对象（`is` 为假）；若实现类继承自 `iface_a` 的 `StdCmos` 而某 `@cell(tech=StdCmos)` 导入自 `iface_b`，入口前兼容性检查将报 **`E18-4`**。正确做法是将共享工艺接口置于唯一挂载根（如 `pdk_iface`），所有库与实现共同挂载该单一根（详见 4.5.2）；
  2. **抽象接口→抽象接口重定向 vs 抽象接口→具体实现类重定向**：
     - *抽象→抽象（推荐跨工艺移植做法）*：库内写 `load("@pdk/iface.lyk", "TechX")` 与 `@cell(tech=TechX) def AMP(): ...`，通过 `load_overrides` 将 `TechX` 重定向到另一共享 `@abstract` 接口类 `OpenCmos`（且绑定实现 `Sky130` 继承 `OpenCmos`）。此时 `AMP` 的 `tech=` 仍是纯抽象接口类：在**进入入口之前**即执行 18.4.3 第 2 项兼容性检查（未满足立刻报 `E18-4`），且 `AMP` 体内经 `tech()` 仅能读取 `OpenCmos` 声明的成员与可见签名（越界报 `E18-12`/`E3-8`），继续守住可移植隔离边界；
     - *抽象→具体（定向适配特例）*：若通过 `load_overrides` 将上述 `TechX` 直接重定向到具体实现类 `Sky130`，则按第 18 章 18.4.3，`AMP` 变为声明含具体实现类的模块顶层 `@cell`——不再参加入口前全量兼容性检查，改为仅在**实际调用 `AMP` 时**核对 `Sky130 in bound_impl.mro`（`E18-4`），且在 `AMP` 体内 `tech()` 可直接访问 `Sky130` 的全部具体成员与完整签名。装配方应按是否需要保留入口前契约守门与接口视野隔离显式选用上述两类重定向。

4.4.3 **一次运行恰好绑定一个工艺实现**：与普通库允许挂载多个不同版本根并存不同，**一次运行恰好绑定一个工艺实现**，即所选入口以 `@entry(tech=...)` 指定的具体实现类（第 5 章 5.6.2、第 18 章 18.4.2；单 cell 测试入口从求值配置取得，第 5 章 5.7.1）。工艺实现模块与普通模块一样经 `load(...)` 导入，例如 `load("@foundry/sky130.lyk", "Sky130")`——实现类可直接导出其真实类名，无须强行使用统一别名；导入只取得类对象，不触发绑定，本次运行的绑定只来自所选入口的 `tech=` 参数（其他未被选中入口的声明不触发绑定）。若需在不改源码的前提下将已有设计的工艺实现原地切换为另一实现类，可在 `load_overrides` 中将对应的工艺类加载项重定向到新实现模块与类名（4.2.2）。

## 4.5 挂载根级结构名改名规则（`gds_names`）

4.5.1 **作用对象与边界**：挂载根配置中的有序规则数组 `roots.<id>.gds_names`（`[{"pattern": ..., "template": ...}]`，4.1.1）取代 0.1 的 `use(..., names=...)`，作用于且**仅作用于**：

- 定义语句实际写在 `root_id` 所属 `.lyk` 源文件内的**模块顶层 `@cell`**，改写其按自身 `@cell(name=...)` 默认模板产生的默认结构名。

下列情形**不受** `roots.<id>.gds_names` 影响：

1. **调用点显式 `name="..."`**：调用点显式提供 `name="..."` 覆盖默认名时，`gds_names` 不得修改该显式结构名（第 5 章 5.2.3、第 11 章 11.1.3）；
2. **下游挂载根（不传递）**：`root_id` 的 `gds_names` **绝不传递**给本根经 `load("@slot/...", ...)` 或 `load_overrides` 导入的其他挂载根；下游根中定义的模块顶层 `@cell` 只受其自身所属 `root_id` 的 `gds_names`（若有）约束；
3. **工艺类内的 `@cell` 方法**：继承 `BaseTech` 的类体内部定义的类内 `@cell` 方法（第 5 章 5.2.7、第 18 章 18.2.4）**不适用** `gds_names` 改名（保留 0.1 既定边界）；同理，若将其他挂载根定义的模块顶层 `@cell` 经 `load(...)` 引入并在本根再导出或作为回调传递，该 `@cell` 始终遵循其**定义语句所在挂载根**的 `gds_names`，与调用栈或再导出根无关。

4.5.2 **静态归属、同目录多前缀挂载边界与缓存键**：`gds_names` 静态归属于每个 `root_id`，在加载前全量校验（4.2.3）后即固定不变，不随运行期调用栈改变。若同一次求值需要对同一物理目录中的**纯版图单元库**赋予两套不同的 GDS 结构名前缀（例如左右两路分别加 `L_` 与 `R_`），只需在 `roots` 中将该单元库目录分别挂为两个不同的 `root_id`（`lib_l`、`lib_r`）并各自配置对应的 `gds_names` 即可（4.1.2）；但按 4.4.2 名义类身份规则，两份挂载根所共享的工艺接口目录**必须置于独立的单一挂载根**（如 `pdk_iface`，同时挂给 `lib_l.mounts["pdk"]`、`lib_r.mounts["pdk"]` 与工艺实现根），绝不得将同一工艺接口目录也复制挂为两个 `root_id`，否则将产生两份名义不同的接口类并导致 `E18-4`（若单元库自身既含工艺接口类又含业务 cell，应先按关注点拆出独立接口根，或经 `load_overrides` 合流到单一接口根）。每个模块顶层 `@cell` 所属 `root_id` 的 `gds_names` 规则数组进入第 5 章 5.4.2 的 `@cell` 复用缓存键与第 11 章 11.6.1 的结构清单（不进入第 11 章 11.1.2 的 `arg_hash()`，改名发生在模板展开之后）。

4.5.3 **匹配次序与模板校验**：`gds_names` 的精确匹配优先、通配规则（`*`）按数组顺序首次命中，以及仅支持 `{name}` 与 `{{`/`}}` 的模板语法，均详见第 11 章 11.1.3；配置数组形状、未知键、非字符串键值、重复 `"pattern"` 或 JSON 重复键名报 **`E4-10`**（4.2.3），模板语法错误报 **`E11-5`**，改名后得到的最终结构名照常接受第 11 章 11.2.1 的字符集与长度校验（`E11-3`）及 11.3 节的合并/冲突判定（`E11-1`/`E11-2`）。

## 4.6 本章基本错误

本章规定下列基本错误（第 20 章统一编号；遵循第 20 章 20.2.1 错误码稳定性承诺，0.2 严格保留全部既有编号位不顺移、不复用旧义：原 0.1 已废弃的包机制错误码 `E4-3`、`E4-4`、`E4-6`、`E4-7`、`E4-8` 全部就地标记为保留退役，0.2 新增的跨根槽位未挂载与外部装配配置非法向后追加编号为 `E4-9`、`E4-10`）：

- **E4-1（`load` 位置非法、路径非法或目标文件缺失/越界）**：`load(...)` 不是直接位于模块顶层的语句（写在函数体、方法体、类体或任何控制流块中，包括模块顶层的 `if`/`for`/`while`）、未提供任何加载符号（如 `load("./b.lyk")`）；`load` 的 `path` 参数不符合 4.3.2 任一合法形式（本根相对路径含前导 `/`、`@`、盘符、`\`、NUL、空段、`..` 越出当前挂载根、`.git` 段或未以 `.lyk` 结尾；跨根路径不符合 `@<slot>/<rel_path>.lyk` 或含非法槽位名、前导 `/`、空段、`..`、`\`、盘符、NUL、`.git` 段或未以 `.lyk` 结尾）；或经 `load_overrides`/`mounts` 解析后的最终目标 `.lyk` 文件未通过 4.1.2 统一物理包含校验（不存在、非常规文件、符号链接悬空/成环/越出目标挂载根，或包含/穿越 `.git` 路径段）（4.1.2、4.3.1–4.3.3）。
- **E4-2（导入符号不存在/不可见或跨根访问私有路径）**：`load`（含经 `load_overrides` 重定向后的目标）或 `single_cell` 目标/工艺符号请求目标模块不存在的名字、`_` 开头私有名字（`single_cell.cell` 及同根 `single_cell.tech.class` 允许同根 `_` 名，第 5 章 5.7.1）、非合法标识符字符串或目标模块经 `load(...)` 引入的文件内局部绑定；或未命中 `load_overrides` 的跨根 `load("@slot/...", ...)` 或跨根 `waiver(target="@slot/...")` 访问目标挂载根中任意路径段以 `_` 开头的私有 `.lyk` 文件或目录（4.1.3、4.3.3；第 5 章 5.7.1；第 16 章 16.2.4）。
- **E4-3（［0.2 保留（已退役）］原“未找到指定的包与版本”）**：保留原编号位不顺移、不复用旧义，不再触发；Laylark 0.2 已移除 `use(name, version=...)` 与包版本查找机制（4.1.1），跨根局部槽位未挂载新编为 `E4-9`。
- **E4-4（［0.2 保留（已退役）］原“同名同版本包内容冲突或包根结构非法”）**：保留原编号位不顺移、不复用旧义，不再触发；Laylark 0.2 已移除 `package(...)`、全局包搜索路径与整目录包内容哈希（4.1.1），`load` 模块符号链接越界/悬空/成环归 `E4-1`，外部装配配置非法归 `E4-10`。
- **E4-5（模块循环依赖）**：按实际解析后的 `(root_id, canonical_rel_path)`（含 `mounts` 与 `load_overrides` 生效后的目标）形成模块加载循环依赖（4.1.2、4.3.3）。
- **E4-6（［0.2 保留（已退役）］原“非法的包声明或 `use` 参数”）**：保留原编号位不顺移、不复用旧义，不再触发；Laylark 0.2 已移除 `package(...)`、`use(...)` 与 `package_map`（4.1.1），0.2 外部装配配置非法新编为 `E4-10`。
- **E4-7（［0.2 保留（已退役）］原“派生包替换非法”）**：保留原编号位不顺移、不复用旧义，不再触发；Laylark 0.2 已移除派生包 `extends`/`replaces` 机制（4.1.1）。
- **E4-8（［0.2 保留（已退役）］原“锁定文件校验失败”）**：保留原编号位不顺移、不复用旧义，不再触发；Laylark 0.2 已移除 `laylark.lock.json` 与整包哈希锁定机制（4.1.1）。
- **E4-9（跨根局部槽位未挂载）**：跨根 `load("@<slot>/<rel_path>.lyk", ...)` 或跨根 `waiver(target="@<slot>/<rel_path>:<CellName>:<assert_name>")` 未命中 `load_overrides` 时，局部槽位 `<slot>` 未在当前调用方挂载根的 `mounts` 表中挂载（4.3.3；第 16 章 16.2.4）。
- **E4-10（非法的外部装配配置或纯数据/生产门禁违规）**：求值配置 `eval-config.json` 存在重复 JSON 对象成员名，或其 `production`、`roots`（含 `kind`/`maturity`/`visibility`/`allow_overrides`）、`mounts`、`gds_names` 形状、`load_overrides`、`entry_root`/`entry_file` 或 `single_cell` 根与文件/符号定位在加载前全量校验中不合法，或违反 OpenPDK 纯数据挂载根与生产门禁约束，包括：`root_id` 或 `slot` 不匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`、挂载根或重定向规则含未知键（如已移除的 `md5`、`version`）或非法枚举值、`path` 非存在可访问目录、`mounts` 或 `load_overrides` 引用的目标根不在 `roots` 中、`load_overrides` 违反调用方挂载根 `allow_overrides`（`"none"` 或 `"slots"`，以及 `laylark deliver` 有效公开根默认 `@slot` 限制）或将 `"data"` 根导入重定向到 `"module"` 根、`load_overrides` 的 `to_path` 含 `_` 开头私有路径段/`..`/`.git`/前导 `/`、`\` 或非 `.lyk` 结尾、`from_symbol`/`to_symbol` 非合法非 `_` 标识符、规范化后重复的 `(caller_root, caller_file, canonical_from_path, from_symbol)` 规则、`gds_names` 非规则对象数组/含未知键/键值非字符串或重复 `"pattern"`（`gds_names` 模板语法错误报 `E11-5`）、将 `"data"` 根选作 `entry_root`/`single_cell.root`/`single_cell.tech.root`、`"data"` 根模块含非纯数据语法/非纯数据绑定值或从非 `"data"` 根导入、`production` 模式下入口或加载传递闭包触及 `"maturity": "placeholder"` 挂载根，或 `entry_file`/`single_cell.file`/`single_cell.tech.file` 未通过 4.1.2 统一物理包含校验（缺失、非常规文件、越界、符号链接悬空/成环/逃逸、触及 `.git`）及跨根 `single_cell.tech` 访问 `_` 私有路径或私有类名（4.1.1–4.1.3、4.2.1–4.2.3、4.5.3；第 5 章 5.7.1）。
