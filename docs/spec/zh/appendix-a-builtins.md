# 附录 A　内置函数、常数与类型方法清单（规范性汇总）

本附录按第 2 章 2.7 节，完整汇总 Laylark 0.2 预声明块中的全部常量、命名空间、内置类型对象、内置函数，以及所有核心与领域值类型的方法、属性与运算符，逐项列出参数签名、返回值类型与定义条号。凡直接继承自上游 Starlark 规范（`bazelbuild/starlark` `spec.md` 提交 `c0af0ea03dc90d3bbc021394b693e6957cc15030`，第 0 章 0.3.1）的内置函数与基础类型方法，本附录按类列名并标注 Laylark 覆写点，其余语义规范性引用该提交的 Starlark 规范。

## A.1 约定、预声明常量、命名空间与顶层特殊形式

A.1.1 **签名说明记法与跨批类型表注记**：

- **文档记法 `/`、`*` 与 `[...]`（与用户 `def`/`@cell` 语法区分）**：
  - Laylark 自有的内置函数、特殊形式与用户编写的普通函数、`@cell` 一律按第 3 章 3.4.3 的 Starlark 规则绑定实参：普通形参可按位置或按名字传入，不设只能按位置传入的形参（例如 `place(obj=s)`、`gds_file(path="adc.gds", layers=m)` 合法）；
  - 本附录仅在描述**继承自上游 Starlark 的内置函数**时借用 **`/`** 作为签名说明记法，标示 `/` 之前的形参为上游原签名中的仅限位置参数（例如 `len(x, /)` 拒绝 `len(x=[1])`）；
  - 签名中 `*` 之后的形参为**仅限关键字参数**；
  - 方括号 **`[...]`** 作为**省略与显式值区隔记法**，表示该参数可省略且“省略”与“显式传入 `None`”语义不同，或该可选位置参数不可用关键字默认值形式直接改写；具体以各定义条为准。
- **返回值类型名**：除 `Any`、联合记法 `T1 | T2` 与容器泛型记法 `list[T]`/`dict[K, V]`/`tuple[...]` 外，类型名与第 2 章 2.7.1 `type(x)` 保持一致。

A.1.2 **预声明常量与预声明命名空间**：

| 名称 | 类型 | 取值或用途 | 定义条号 |
| --- | --- | --- | --- |
| `None` | `"NoneType"` | 空值单例（支持 `x is None` / `x is not None`） | 1.3.3、2.1.1、2.5.2 |
| `True` / `False` | `"bool"` | 布尔真/假（不等于 `1`/`0`，不能参与数值算术） | 2.1.1、2.1.6 |
| `um` | `"num"` | 精确有理纯数 `1`（微米基准换算常数） | 2.2.3 |
| `nm` | `"num"` | 精确有理纯数 `1 / 1000`（纳米换算常数；0.2 不提供 `pm`） | 2.2.3 |
| `mm` | `"num"` | 精确有理纯数 `1000`（毫米换算常数） | 2.2.3 |
| `DBU` | `"num"` | 系统常量：本次输出的数据库单位（μm），取自所选入口的 `dbu=`（单 cell 测试取自求值配置）；只管 `UNITS`、整数编码、32 位范围与外部 GDS 单位换算；加载阶段读取报 `E3-11`；不许重新绑定（`E3-12`） | 3.1.9、5.6.2、8.2.1、10.2.6 |
| `GRID` | `"num"` | 系统常量：离网判定所用的网格（μm），取自所选入口的 `grid=`，是 `DBU` 的正整数倍；放置时与 cell 结束时的离网判定、宽松模式舍入、显式 `set_bbox` 外框与缺省隐式结构外框向外取整都按它；加载阶段读取报 `E3-11`；不许重新绑定（`E3-12`） | 3.1.9、5.6.2、8.2、8.5.1–8.5.2 |
| `ABSTRACT` | 系统占位常量（不能作为普通值读取） | 仅允许写在 `@abstract class` 类体内的抽象属性赋值整个右侧（`x: T = ABSTRACT` 或 `x = ABSTRACT`）与非初始化方法/类内 `@cell` 方法体的唯一语句（前面可带一条 docstring）；在其他位置出现（含未标 `@abstract` 的类体）、非 `@abstract` 具体类沿 MRO 残留未覆盖的 `ABSTRACT` 成员，或经 `@abstract` 类读取未实现成员，一律报 `E2-12`；系统常量，不许重新绑定（`E3-12`）；取代原 `REQUIRED` | 3.1.1、3.1.9、3.7.5–3.7.6 |
| `BaseTech` | `"class"` | 预声明前导库公开的抽象工艺基类（`@abstract class BaseTech`），源码逐字见附录 I；全部工艺接口类与实现类都必须继承它（`E18-7`）；`dbu`、`grid` 为 `ABSTRACT`（语言不读，由其初始化方法检查正精确数与整数倍关系，附录 I I.2），四项标准成员有缺省值（A.10.2）；不需要工艺数据的顶层 cell 写 `@cell(tech=BaseTech)` | 附录 I；18.1.2–18.1.3 |
| `sel` | `"selection_namespace"` | 0.2 规范性的预声明只读选择条件命名空间（A.9.2）：`str(sel) == repr(sel) == "<sel>"`，布尔上下文恒为 `True`，不可比较、不可哈希（`E2-5`），禁止传入 `@cell` 实参（`E5-1`）；仅公开 8 个基本构造器与 4 个转换函数共 12 个只读成员（读其他属性报 `E2-11`，写属性报 `E2-6`），各成员调用返回 `"selection"` 值（16.3） | 2.1.3、2.3.4、2.5.2、5.2.2、16.3 |

A.1.3 **模块顶层特殊语法形式（非普通运行期函数）**：下列语法形式仅在模块顶层指定位置有效，不可作为普通函数值传递、解包或动态调用：

| 语法形式 | 签名结构与关键参数（严格区分省略、空容器与必填项） | 作用 | 定义条号 |
| --- | --- | --- | --- |
| 类定义与 `@abstract` | `[@abstract]` + `class Name[(Base, ...)]:` 后接类体 | 仅限模块顶层；类不可实例化、禁止继承内置值类型（`E2-2`），方法解析顺序为 C3；标 `@abstract` 的类是抽象类（可含 `ABSTRACT` 属性与抽象方法/类内 `@cell` 方法，不单独初始化，不可绑 `@entry(tech=...)`），未标 `@abstract` 的类是具体类（加载收尾核对无残留 `ABSTRACT`、MRO 属性类型与覆盖签名兼容，再执行同名初始化方法并递归冻结全部类，写类属性报 `E3-10`） | 1.3.6、3.7 |
| 文件标记 | `from __future__ import laylark_<major>_<minor>`（0.2 为 `from __future__ import laylark_0_2`） | 强制位于每个 `.lyk` 文件首条语句（注释与 docstring 后），声明语言版本（0.2 解释器支持 `(0, 2)`，不支持版本如历史 `laylark_0_1` 与旧草案 `laylark_1_0` 报 `E1-1`） | 1.1.2、1.5.1–1.5.2 |
| 统一模块加载 | `load(path, item1[, item2, ...])`，其中 `path` 为本根相对路径 `"rel_path.lyk"` 或跨根逻辑路径 `"@<slot>/<rel_path>.lyk"`，每个 `item` 为一个裸符号名 `"sym"` 或一组别名绑定 `local_alias="sym"` | 唯一模块导入原语（0.2 已移除 `package(...)`、`use(...)` 与 `"package"` 命名空间），仅限直接模块顶层（否则报 `E4-1`）；支持外部 `load_overrides` 单跳重定向（4.2.2）与对称私有边界（4.1.3：文件级 `_`/导入绑定不导出，根级 `_` 目录/文件仅同根可见、跨根访问报 `E4-2`、`to_path` 禁止报 `E4-10`）；路径与全部目标符号名须为**字符串字面量**，**至少加载一个符号**（`load("a.lyk")` 报 `E4-1`），**全部裸符号项须位于别名绑定项之前**（第一项允许直接写别名绑定；别名项后写裸符号项、非法裸符号字面量或使用 `*`/`**` 解包均报 `E1-3`；合法 `_` 裸符号或非法别名目标符号字面量在导出查表时报 `E4-2`） | 4.1.3、4.2.2、4.3.1–4.3.3 |
| cell 装饰器 | 模块顶层：`@cell(*, tech, name=template, check_flatten=False)`；<br>`BaseTech` 子类体内：`@cell` 或 `@cell(*, name=template, check_flatten=False)` | 声明 GDS 结构生成器；装饰器传入位置实参、未知关键字或重复关键字（含重复 `name=`/`tech=`/`check_flatten=`）均报 `E3-8`；**模块顶层** `def` 上 `tech` 必填（裸写无括号 `@cell` 在语法阶段报 `E18-7`，值为继承 `BaseTech` 的类或非空元组，声明全是 `@abstract` 接口类的在进入入口前核对，含具体实现类的在调用时核对，18.4.1、18.4.3）；**继承 `BaseTech` 的类体方法**上省略且禁止写 `tech`（首参为无默认值隐式接收者 `self`，调用期核对 `self` 为本次绑定实现类，否则 `E18-4`，5.2.7、18.2.4）；`check_flatten` 可选（定义时求值一次，严格要求 `bool`，非 `bool` 报 `E2-2`；类内覆盖取实际生效方法的值、省略为 `False`，抽象祖先不约束覆盖；控制有界 `check_level` 下的逐边 `0` 代价展开，不进 `arg_hash()` 与 11.4 合并对外字段，计入 11.5.1 标注语义等价 `E11-6` 与检查证据必填字段，5.2.3、16.5.1）；`name` 可省略；调用点自动支持保留关键字 `name="..."`（`check_flatten` 不是调用点保留名） | 1.3.1、1.3.6、5.2.1–5.2.7、11.3.3、11.5.1、16.5.1、18.2.4、18.4.1 |
| entry 装饰器 | `@entry(*, tech, dbu, grid[, libname=...][, units=...][, gds_header={}][, netlists={}])` | 仅限模块顶层无形参 `def`（声明形参报 `E5-4`），声明求值入口、库头、所绑定的工艺实现与网表输入；只接受上列关键字，传入其他关键字（含已取消的 `gds_roots`、`impl_tech`）报 `E5-4`，外部 GDS 的搜索路径由解释器给出（12.2.1）；`tech` 必填，须为继承 `BaseTech` 的类（否则 `E18-7`）且为未标 `@abstract` 的具体实现类（兼容性检查第 1 步对每个已加载入口检查，不论是否被选中，绑定 `@abstract` 类报 `E18-11`），每次运行只绑定所选入口的 `tech`（A.10.1）；`libname` 省略时取入口函数名；`dbu`、`grid` 必填，给出本次的 `DBU`、`GRID`，须为正精确数（`int` 或 `num`）且 `grid / dbu` 为正整数，否则 `E5-4`（语言不读也不核对所绑定实现的 `dbu`、`grid`）；`units` 的隐含物理 dbu 与入口的 `dbu` 不一致报 `E5-4`；`gds_header`/`netlists` 缺省空字典，`netlists` 的值为路径字符串或配置字典（A.8.1）；各声明参数在执行该定义语句时求值并立即取冻结快照（5.6.2） | 1.3.1、5.6.1–5.6.3、14.6.1、18.4.2 |

A.1.4 **预声明内置类型名与官方只读声明桩（第 2 章 2.1.7、2.7.2）**：

- **内置类型对象**：预声明块同时提供全部内置类型名供类型标注（`: T`、`-> T`、`T1 | T2`）及带类型容器参数化（`list[T]`、`set[T]`、`dict[K, V]`、`tuple[...]`）使用，无需任何导入：
  - 基础核心类型（小写）：`bool`、`int`、`num`、`str`、`bytes`、`list`、`tuple`、`dict`、`set`、`range`（以及空值关键字 `None`）；其中 `str` 在值上下文中即 `str(x)` 转换器，在类型标注中表示字符串（`type(x) == "string"`）；`list[T]([iterable])`、`set[T]([iterable])`、`dict[K, V](...)` 可在值上下文直接调用以构造带类型标签的容器（第 2 章 2.4.6）；
  - 领域内置类型（大驼峰，`type(T)` 为 `"type"`，不可直接调用构造或被 `class` 继承，违者报 `E2-2`）：`Layer`（构造器 `layer`）、`Shape`（`Box`/`Polygon`/`Path`/`Text`/`Region` 的公共抽象父类型）、`Box`、`Polygon`、`Path`、`Text`、`Region`、`RecordShape`、`Structure`、`Placement`、`Pin`、`LayerMap`、`NetlistView`、`Connectivity`、`DerivedLayer`、`ConnectRule`、`Selection`。
- **官方只读内置声明桩 [`docs/spec/laylark_builtins.pyi`](../laylark_builtins.pyi) 与普通标准库的分界**：工具链配套维护只读 Python 类型桩文件 [`docs/spec/laylark_builtins.pyi`](../laylark_builtins.pyi)，完整镜像本附录与附录 I 的全部预声明常量、类型名、内置函数签名、方法属性及装饰器形状，专供文档查阅、LSP/编辑器补全与大模型提示词参考；`.lyk` 运行时解释器不加载该 `.pyi` 文件，桩文件签名与本规范正文及本附录必须保持严格一致，如有出入以规范正文为准（第 0 章 0.2.4、第 2 章 2.7.2）。工具发行版随附的普通标准库（如 `stdlib/geometry`，按 `load("@geometry/...", ...)` 经挂载根显式导入，第 4 章 4.3、第 6 章 6.6.3 注）不属于预声明块，不在本附录或 [`laylark_builtins.pyi`](../laylark_builtins.pyi) 中定义。

## A.2 继承与移除的 Starlark 内置函数及核心类型方法

A.2.1 **保留的 24 个 Starlark 内置函数**：以下 24 个函数全部保留，基本签名与语义规范性引用上游 Starlark 规范（0.3.1，`c0af0ea`）。按上游 `c0af0ea` `Built-in functions` 通则，凡未明确声明为关键字参数的内置函数形参**默认仅限位置传入**（下表以 `/` 显式标明，例如 `len(x=[1])` 必须拒绝，`dict(pairs=1)` 产出 `{"pairs": 1}`，`int(x[, base], /)` 与 `bytes(x, /)` 均无零参形式）；Laylark 特有覆盖列于右栏：

| 函数（`/` 标示仅限位置形参） | 返回类型 | Laylark 覆盖与精化说明 | 定义条号 |
| --- | --- | --- | --- |
| `abs(x, /)` | `"int"` 或 `"num"` | 保型绝对值：`x` 为 `int` 时返 `"int"`，`x` 为 `num` 时返 `"num"` | 2.2.5、2.7.2 |
| `all(x, /)` | `"bool"` | 沿用 Starlark；按 2.1.5 真值表 | 2.1.5、2.7.2 |
| `any(x, /)` | `"bool"` | 沿用 Starlark；按 2.1.5 真值表 | 2.1.5、2.7.2 |
| `bool([x], /)` | `"bool"` | 省略 `x` 返回 `False`；**空 `Region` 为 `False`**，非空 `Region` 为 `True`；没有条目的 `layer_map` 为 `False`、否则为 `True`（同 `dict`）；所有基本图形（含零面积 `Box` 及退化图形）与其余领域值（含 pin 对象、网表视图与类对象）恒为 `True`（例：`b = box((0, 0), (0, 1))` 时 `bool(b) == True`、`bool(region(b)) == False`） | 2.1.5、2.7.2、6.2.1、12.4.2 |
| `bytes(x, /)` | `"bytes"` | 沿用 Starlark `c0af0ea`：`x` **必填**（无零参形式） | 2.1.2、2.7.2 |
| `dict([pairs], /, **kwargs)` | `"dict"` | 沿用 Starlark `c0af0ea`：至多一个仅限位置实参 `pairs`，**全部关键字实参均作为结果字典的键值项**（如 `dict(pairs=1)` 得 `{"pairs": 1}`）；保留键插入序与首次代表键（2.4.4） | 2.4.3–2.4.4、2.7.2 |
| `enumerate(x[, start], /)` | `"list"` | 沿用 Starlark `c0af0ea`（`start` 须为 `int`，省略时从 `0` 起，返回 `(index: int, elem)` 列表） | 2.7.2、3.3.2 |
| `fail(*args)` | 无返回（中止） | 仅限位置参数；以基本错误 `E2-9` 中止求值，消息仅作诊断 | 1.4.1、2.7.1、2.8 |
| `hash(x, /)` | `"int"` | 继承上游 `c0af0ea` 范围与算法：仅接受 `string`（UTF-16 Java `String.hashCode`）或 `bytes`（32 位 FNV-1a）；两者结果都按有符号 32 位整数（运行时 `"int"`）解释；其余报 `E2-2` | 2.7.1 |
| `int(x[, base], /)` | `"int"` | `x` **必填**（无零参形式）；接受 `int`、`bool` 或整数字符串（不告警；字符串省略 `base` 时默认十进制 `10`，`base=0` 支持 `0x`/`0o`/`0b` 前缀如 `int("0b10", 0) == 2`，非法串报 `E2-10`）；**收到非整数有理数 `num` 报 `E2-3`**（禁止隐式截断，且不发告警）；**收到分母为 1 的整值 `num`（如 `int(4.0)`、`int(4 / 2)`）返回 `"int"` 并触发运行期警告 `warning:int-from-num`**（17.2.7）；给出 `base` 时 `x` 必须是字符串且 `base` 为 `int`，否则报 `E2-2` | 2.2.9、2.7.2、17.2.7 |
| `len(x, /)` | `"int"` | `x` 仅限位置（`len(x=[1])` 拒绝）；`string` 按 Unicode 码点数（2.3.1）；亦支持 `bytes`/`list`/`tuple`/`dict`/`set`/`range`、`layer_map`（条目数，12.4.2）、网表只读集合与阵列实例组视图（14.2.2–14.2.3） | 2.3.1、2.7.2、12.4.2、14.2.2–14.2.3 |
| `list([x], /)` | `"list"` | 沿用 Starlark（省略 `x` 返回无标签空列表 `[]`）；另支持参数化构造 `list[T]([x])` 返回带元素标签 `T` 的列表（逐元素校验与 `int -> num` 提升，2.4.6） | 2.4.1、2.4.6、2.7.2 |
| `max(x, /, *args, key=None)` | `Any` | 沿用 Starlark `c0af0ea`：值参数仅限位置，`key` 为仅限关键字可选参数；消费输入与 `key` 回调期间输入容器受遍历保护（`E3-5`） | 2.7.2、3.3.2 |
| `min(x, /, *args, key=None)` | `Any` | 沿用 Starlark `c0af0ea`：值参数仅限位置，`key` 为仅限关键字可选参数；同上受 `E3-5` 遍历保护 | 2.7.2、3.3.2 |
| `print(*args)` | `"NoneType"` | **去掉上游 `sep=` 关键字参数**，固定以单个空格连接；仅写入实现诊断日志，不可被程序读取，不影响 GDS、断言与冷热缓存等价 | 2.7.1、5.4.3 |
| `range(stop, /)` / `range(start, stop[, step], /)` | `"range"` | 参数仅限位置（省略 `step` 默认为 `1`）；各参数运行时类型必须为 `"int"`（传入 `num`——即使 `4.0`——或其他非 `int` 类型均报 `E2-2`；`step == 0` 报 `E2-10`）；产出的元素均为 `"int"` | 2.1.1、2.2.1、2.7.2 |
| `repr(x, /)` | `"string"` | 采用 2.3.2 与 2.3.4 字符级钉死格式（十进制写不尽的有理数输出 `p/q`） | 2.3.2、2.3.4、2.7.1 |
| `reversed(x, /)` | `"list"` | 沿用 Starlark | 2.7.2、3.3.2 |
| `set([x], /)` | `"set"` | 沿用 Starlark（省略 `x` 返回无标签空集合）；另支持 `set[T]([x])` 构造带标签集合（2.4.6）；按 2.4.5 保留元素插入顺序与首次代表元素及其运行时类型 | 2.4.5–2.4.6、2.7.2 |
| `sorted(x, /, *, key=None, reverse=False)` | `"list"` | 沿用 Starlark `c0af0ea`：`x` 仅限位置，`key`/`reverse` 仅限关键字；稳定排序；输入与 `key` 回调期受 `E3-5` 遍历保护 | 2.7.2、3.3.2 |
| `str(x, /)` | `"string"` | 采用 2.3.2 与 2.3.4 字符级钉死格式（层值写作 `layer(L, D)` 等构造表达式；不写内存地址）；在类型标注位置 `str` 表示字符串类型 | 2.1.7、2.3.2、2.3.4、2.7.2 |
| `tuple([x], /)` | `"tuple"` | 沿用 Starlark（省略 `x` 返回空元组 `()`）；在类型标注位置支持 `tuple`、`tuple[T, ...]` 与 `tuple[T1, ..., Tn]` | 2.1.7、2.4.2、2.7.2 |
| `type(x, /)` | `"string"` | 返回 2.7.1 固定的核心与领域运行时类型名（严格区分 `"int"` 与 `"num"`；带标签与无标签列表均为 `"list"`；内置类型对象为 `"type"`） | 2.1.3、2.7.1 |
| `zip(*args)` | `"list"` | 沿用 Starlark（所有参数仅限位置） | 2.7.2、3.3.2 |

A.2.2 **已移除的 4 个 Starlark 内置函数（哨兵表）**：以下四个名字在预声明块中登记为已移除内置哨兵；允许被用户同名绑定遮蔽，未遮蔽静态引用或调用一律在求值开始前报 `E2-8` 并附替代建议：

| 已移除名字 | 类别 | 标准替代写法 | 定义条号 |
| --- | --- | --- | --- |
| `float` | 浮点构造 | 直接使用精确有理字面量或精确除法 `/` | 1.4.2、2.2.1、2.7.1、2.7.3 |
| `dir` | 运行期反射 | 使用字典 `.keys()` 或显式列出接口/字段名 | 1.4.2、2.7.1、2.7.3 |
| `getattr` | 运行期反射 | 对字典使用 `d[k]` / `d.get(k, default)`；对领域对象使用静态点访问 | 1.4.2、2.7.1、2.7.3 |
| `hasattr` | 运行期反射 | 对字典使用 `k in d`；对已知领域对象按规范文档静态访问 | 1.4.2、2.7.1、2.7.3 |

A.2.3 **核心内置类型的继承方法与 Laylark 精确口径**：下列核心类型方法全部继承自上游 Starlark 规范（0.3.1，`c0af0ea`），仅列明类名、保留方法清单及 Laylark 精化点：

- **`string`（32 个方法，不含上游 `c0af0ea` 未纳入规范的 `codepoints`）**：`capitalize`、`count`、`elems`、`endswith`、`find`、`format`、`index`、`isalnum`、`isalpha`、`isdigit`、`islower`、`isspace`、`istitle`、`isupper`、`join`、`lower`、`lstrip`、`partition`、`removeprefix`、`removesuffix`、`replace`、`rfind`、`rindex`、`rpartition`、`rsplit`、`rstrip`、`split`、`splitlines`、`startswith`、`strip`、`title`、`upper`。精化点：（1）所有索引、切片、长度、`.elems()`、`.find()`、`.index()` 与排序均严格按 **Unicode 标量值（码点）** 定义（2.3.1，因此 `.elems()` 本身即按码点遍历）；（2）`.format()` 与 `%` 插值均按 2.3.2–2.3.4 格式化精确有理数，`%` 移除浮点说明符 `%e`/`%E`/`%f`/`%F`/`%g`/`%G`（报 `E2-8`，2.3.3），`%c`、`%i`、`%(key)s` 与未知转换符报 `E2-10`；`.format()` 只支持 `{}` 与 `{field}`，`!r`/`!s`/`:spec`、非法字段名或缺少的关键字实参报 `E2-10`（2.3.3）；`.elems()` 视图只能迭代，下标或 `len` 报 `E2-2`（2.3.1）；
- **`bytes`**：`elems()`（返回 `"bytes.elems"` 视图，逐字节生成 `0..255` 整数，2.1.2、2.3.4、2.7.1）及上游 Starlark `bytes` 索引、切片、拼接与比较操作；
- **`list`**：`append`、`clear`、`extend`、`index`、`insert`、`pop`、`remove`（`pop(i)` 的下标越界与空列表 `pop()` 报 `E2-7`；其中 `append`/`clear`/`extend`/`insert`/`pop`/`remove` 以及**单下标赋值 `xs[i] = v`**、`+=` 均为 3.2.7 原地修改操作，冻结时报 `E2-6`，遍历期间报 `E3-5`；**切片赋值如 `a[0:1] = [4]` 在 Laylark 中并非合法原地操作，而依第 1 章 1.4.1 与第 3 章 3.2.7 在解析期直接报 `E1-5`**）；
- **`dict`**：`clear`、`get`、`items`、`keys`、`pop`、`popitem`、`setdefault`、`update`、`values`（按 2.4.4 保留键插入序与首次代表键；以点访问键如 `d.k` 报 `E2-2`，调用上述内置方法如 `d.get("k")` 合法；原地修改清单见 3.2.7）；
- **`set`**：`add`、`clear`、`difference`、`difference_update`、`discard`、`intersection`、`intersection_update`、`isdisjoint`、`issubset`、`issuperset`、`pop`、`remove`、`symmetric_difference`、`symmetric_difference_update`、`union`、`update`（按 2.4.5 保留元素插入序；原地修改清单见 3.2.7；位运算 `&`/`|`/`-`/`^` 同 Starlark 规范）。

## A.3 数值、显式取整与定点十进制格式化内置函数

| 函数签名 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- |
| `num(x)` | `"num"` | 显式构造精确有理数 `num`（`x` 可按位置或按名传入）：接受 `num`（原样返回）、`int`（提升为 `num`）或十进制整数/定点小数/科学计数法/精确有理分数 `p/q` 字符串（首尾允许空白，非法串或分母为 0 报 `E2-10`；**传入 `bool` 如 `num(True)`/`num(False)` 或其他非支持类型一律报 `E2-2`**） | 2.2.9 |
| `floor(x, grid=1)` | 省略 `grid` 返 `"int"`；显式传 `grid` 返 `"num"` | 返回满足 $k \cdot \text{grid} \le x$ 的最大网格点 $k \cdot \text{grid}$（`grid <= 0` 报 `E2-3`；省略 `grid` 时返回精确整数 `"int"`，显式给出 `grid`——含 `grid=1`——返回 `"num"`） | 2.2.8 |
| `ceil(x, grid=1)` | 省略 `grid` 返 `"int"`；显式传 `grid` 返 `"num"` | 返回满足 $k \cdot \text{grid} \ge x$ 的最小网格点 $k \cdot \text{grid}$（`grid <= 0` 报 `E2-3`；返回类型规则同 `floor`） | 2.2.8 |
| `round(x, grid=1)` | 省略 `grid` 返 `"int"`；显式传 `grid` 返 `"num"` | 按 2.2.8 定义为 `floor(x / grid + 1/2) * grid`（恰好半格时**向正无穷方向**取整；`grid <= 0` 报 `E2-3`；返回类型规则同 `floor`；例：`round(1/2) == 1`、`round(-1/2) == 0`、`round(-3/2) == -1`） | 2.2.8 |
| `trunc(x, grid=1)` | 省略 `grid` 返 `"int"`；显式传 `grid` 返 `"num"` | 向零取整：定义为 `floor(x, grid) if x >= 0 else ceil(x, grid)`（恒满足 `trunc(-x, g) == -trunc(x, g)`；实参绑定错报 `E3-8`，`x` 或显式 `grid` 非 `int \| num`——含 `bool` 或 `None`——报 `E2-2`，`grid <= 0` 报 `E2-3`，结果超有理数位宽上限触发资源中止；返回类型规则同 `floor`；不扩展 `Region` 测量方法 `rounding` 枚举，6.5.7） | 2.2.8 |
| `sqrt_floor(x, grid=1)` | 省略 `grid` 返 `"int"`；显式传 `grid` 返 `"num"` | 返回满足 $k \cdot \text{grid} \le \sqrt{x} < (k+1)\cdot \text{grid}$ 的网格点（`grid` 可省略且默认为 `1`；`x < 0` 或 `grid <= 0` 报 `E2-3`） | 6.4.6 |
| `sqrt_ceil(x, grid=1)` | 省略 `grid` 返 `"int"`；显式传 `grid` 返 `"num"` | 返回满足 $(k-1) \cdot \text{grid} < \sqrt{x} \le k \cdot \text{grid}$ 的网格点（`grid` 可省略且默认为 `1`；`x < 0` 或 `grid <= 0` 报 `E2-3`） | 6.4.6 |
| `fixed_num_str(x, digits)` | `"string"` | 精确十进制无指数定点字符串格式化（参数可按位置或按名传入）：`x` 接受 `int \| num`（传入 `bool` 报 `E2-2`），`digits` 严格要求运行时 `int`（传入 `bool` 或 `num` 如 `2.0` 报 `E2-2`）且取值落在固定闭区间 `0..1000`（越界报 `E2-3`）；按向正无穷半格舍入 $m = \lfloor x \cdot 10^{\text{digits}} + 1/2 \rfloor$（$m == 0$ 不带负号，如 `fixed_num_str(-0.005, 2) == "0.00"`；`digits == 0` 不输出小数点，如 `(2.5, 0) -> "3"`、`(-1.5, 0) -> "-1"`；`digits > 0` 补足末尾零、无指数/千位分隔/本地化，如 `(1 / 3, 4) -> "0.3333"`、`(-2 / 3, 4) -> "-0.6667"`、`(12, 3) -> "12.000"`）；分配结果字符串前检查内存/长度预算，内部精确中间值允许超过普通数值默认位宽上限；不改变 `str`/`repr`/`name_num`/`arg_hash()` 与 `%f` 禁令 | 2.3.3 |
| `name_num(x)` | `"string"` | 把数写成能放进结构名的片段：`str(x)` 中的 `-`、`.`、`/` 分别换成 `m`、`p`、`_`，例如 `name_num(-4/3) == "m4_3"`；`x` 接受 `int` 或 `num`，可按位置或按名字传（`name_num(x=1.5) == "1p5"`）；`x` 不是数（含布尔值）报 `E2-2` | 11.1.2 |
| `name_layer(layer)` | `"string"` | 把 `Layer` 值确定性写成合法结构名片段（仅含 `[A-Za-z0-9_]`）：普通正片层 `layer(L, D)` 为 `"L{L}_{D}"`，普通负片层 `layer(L, d).neg`（全 `0 <= d <= 65535`）为 `"L{L}_{d}_neg"`，非输出特殊层 `layer(L, D)`（`L <= -1`）为 `"Lm{-L}_{D}"`；参数可按位置或按名传入，传入非 `Layer` 值报 `E2-2`，实参个数/关键字错报 `E3-8` | 11.1.2 |
| `arg_hash()` | `"string"` | 只在求值 `@cell` 默认名字模板时可调用（含经模板调用的普通函数），返回正在命名的那次调用按**方案 H2**（不含 `root_id`）编码的 UTF-8 文本 `<定义身份>(<形参名>=<h(值)>, ...)` 的 MD5 前 12 位小写十六进制；定义身份仅含规范模块相对路径 `rel_path` 与函数名（模块顶层 `@cell` 为 `cell(rel_path, name)`，类内 `@cell` 方法为 `cell(rel_path, "<定义类名>.<方法名>")` 且首槽为接收实现类 `self=class(rel_path, cls)`，前导库类为 `class(cls)`），实参按形参声明槽次序排列完成绑定、缺省值填充、调用点容器标签传播与 `int -> num` 提升后的最终值（`**kwargs` 作为单槽字典保持调用点插入序，`dict`/`set` 保持语言可观察插入序与首次代表键运行时种类，`int` 写作十进制整数而 `num` 写作 `num(<最短十进制或分数>)`，带标签容器写出显式标签如 `list[int]([...])`，结构写作 `structure(<repr(候选结构名)>)`）；**不含挂载根标识 `root_id`**、纯展示 `label`、`gds_names`、`DBU`/`GRID` 与求值模式。传入实参报 `E3-8`，在别处调用报 `E11-8`，实参含 `string.elems`、`bytes.elems`、`layer_map`、非根 `netlist_view` 或环容器报 `E11-9` | 11.1.2 |

## A.4 几何构造、距离谓词、网格候选与几何值方法

A.4.1 **几何基本图形、区域与记录级构造函数**：

| 函数签名 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- |
| `box(p0, p1)` | `"box"` | 由对角两点 `(x0, y0)`、`(x1, y1)` 构造规范化轴对齐闭矩形（允许零面积退化） | 6.2.1 |
| `polygon(pts)` | `"polygon"` | 构造开放顶点序列多边形；剥去至多一个闭合尾哨兵后须 $\ge 3$ 点（否则 `E6-3`），保留原始顶点序 | 6.2.2 |
| `path(pts, width, pathtype=0, bgnext=0, endext=0)` | `"path"` | 构造路径；`len(pts) >= 2`、`width >= 0`、`pathtype ∈ {0,1,2,4}`、非 type 4 禁传非零延伸（否则 `E6-3`） | 6.2.4 |
| `text(pos, string, *, height=None, angle=None, align=None, reflect=False)` | `"text"` | 构造无面积文字元素（`pos` 为注册点；4 个可选参数仅限关键字，传超过 2 个位置实参报 `E3-8`）：`string` 含 NUL 或按 UTF-8 偶数填充后超出单条记录 `65530` 字节报 `E6-6`（写出期报 `E10-6`）；`height` 为 `None` 或正有理数（`<= 0` 报 `E6-3`，非正规 `REAL8` 报 `E6-6`，写出 `MAG`）；`angle` 为 `None` 或有理数（按模 `360` 归一化至 `[0, 360)`，非正规 `REAL8` 报 `E6-6`，归一化为 `0` 时存为 `None`，非零写出 `ANGLE`）；`align` 为 `None` 或 `"tl"\|"tc"\|"tr"\|"ml"\|"mc"\|"mr"\|"bl"\|"bc"\|"br"`（非法值报 `E6-3`，映射 `PRESENTATION` `0x0000`–`0x000a`）；`reflect` 为 `bool`（`True` 置 `STRANS` `0x8000`）；全缺省时省略 `PRESENTATION`/`STRANS`/`MAG`/`ANGLE`；类型不符报 `E2-2`；不能转为区域或参与区域运算、面积查询与测量（`E6-4`） | 6.2.6、6.2.8、6.4.3、6.8、10.3.5、10.4.3 |
| `region()` / `region(components)` / `region(geom)` | `"region"` | 纯几何构造重载（不要求活动 `@cell`，禁传 `window` 否则 `E3-8`）：无参或 `[]` 得空区域；合法 `(outer, holes)` 列表按 6.3.7 重建区域：每项先按 6.2.3 做绕数检查再按非零规则填充，各项求并，不检查洞的绕向（不足 3 点的环报 `E6-3`，绕数不合报 `E6-1`）；可区域化面积图形转规范 `Region`（自相交 `E6-1`、P1/P2/P6/P7 `E6-2`、无面积 `E6-4`）。首参为 `layer` 时见 A.6.2 回读重载 | 6.3.7、9.1.4 |
| `boundary_rec(pts, elflags=None, plex=None, props=None)` | `"record_shape"` | 精确记录级闭合 `BOUNDARY`（`4..8191` 点且首尾相同，非法报 `E6-6`） | 6.2.7 |
| `box_rec(pts, elflags=None, plex=None, props=None)` | `"record_shape"` | 精确记录级透传 `BOX`（5 点闭合轴对齐矩形，非法报 `E6-6`） | 6.2.7 |
| `node_rec(pts, elflags=None, plex=None, props=None)` | `"record_shape"` | 精确记录级透传 `NODE`（`1..50` 点，非法报 `E6-6`） | 6.2.7 |
| `path_rec(pts, width=None, pathtype=None, bgnext=None, endext=None, elflags=None, plex=None, props=None)` | `"record_shape"` | 精确记录级 `PATH`（`2..8191` 点；`width` 可省且允许负绝对宽度；非法报 `E6-6`） | 6.2.7 |
| `text_rec(pos, string, presentation=None, pathtype=None, width=None, reflect=False, abs_mag=False, abs_angle=False, mag=None, angle=None, elflags=None, plex=None, props=None)` | `"record_shape"` | 精确记录级 `TEXT`（`string` 支持 `string` 或合法 `bytes`；`mag`/`angle` 须为正规 `REAL8`；非法报 `E6-6`） | 6.2.7 |

A.4.2 **包围量谓词与网格候选函数**：

| 函数签名 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- |
| `encloses(a, b, d)` | `"bool"` | 当且仅当 `a.contains(b)` 且两区域全部规范边间欧氏平方距离 $\ge d^2$（`d` 非非负精确有理数报 `E6-5`；`b` 为空返回 `True`；只比较有理平方距离，不产生无理数） | 6.5.3、6.5.6 |
| `grid_sites(region, size, pitch, origin=(0, 0))` | `"list"`（带标签 `list[Box]`） | 枚举闭包含于 `region`（区域或可转为精确区域的面积基本图形）的全部轴对齐候选 `Box`（返回值携带 `list[Box]` 容器类型标签，可直接赋给 `: list[Box]`）：候选左下角锚定在格点 `(x0 + i * px, y0 + j * py)`，贴边相接也算放得下；外层 $y$ 升序、内层 $x$ 升序；空区域返回空的 `list[Box]()`；`size`/`pitch` 分量 $\le 0$ 或非法报 `E6-5` | 6.6.3 |

注：两区域最小距离、区域最小宽度与最小间隙由区域测量方法 `min_distance`、`min_width`、`min_space` 提供（A.4.3；第 6 章 6.5.4–6.5.7），返回测量值本身而非布尔判定，比较写作例如 `left.min_distance(right) >= 2`。

A.4.3 **几何值的属性、运算符与方法**：

- **`Box` 只读属性（6.2.1）**：`.x0`、`.y0`、`.x1`、`.y1`（恒为 `"num"`，即使数学值分母为 1）、`.lower_left`、`.upper_right`（`tuple[num, num]`）、`.width`、`.height`、`.cx`、`.cy`（恒为 `"num"`）、`.center`（`tuple[num, num]`）；几何值与结构的 `bbox()` 返回的 `Box` 具备相同属性；
- **`Polygon` 与 `Path` 只读顶点序列属性 `.points`（6.2.2、6.2.4）**：`.points` -> `tuple[tuple[num, num], ...]`（`Polygon` 返回**仅在构造时**剥去至多一个闭合尾哨兵后的开放顶点元组，保留其余全部重复点、共线点、原始起点与绕向；`Path`——含 P3 零宽中心线 `Path`——按原构造点序逐个返回全部折点元组，保留首中末连续重合点与闭合末点；各点坐标分量恒为 `"num"`；随 `.moved`/`.oriented`/`.to_local` 及放置句柄 `p.anchors[name]` 做逐点刚体映射且**变换后绝不再次剥离尾点**；P3 零宽 `Path` 的 `.bbox()` 仍为 `None`、区域贡献仍为空集）；
- **内置父类型 `Shape`（`Box`/`Polygon`/`Path`/`Text`/`Region`）及 `RecordShape` 共有的刚体变换与外框方法**：
  - `.moved(dx, dy)` -> 同类型几何值（保型平移，6.4.2）；
  - `.oriented(orient)` -> 同类型几何值（8 种正交姿态 `"R0"`/`"R90"`/`"R180"`/`"R270"`/`"MX"`/`"MXR90"`/`"MY"`/`"MYR90"`，非法报 `E6-3`，6.4.3）；
  - `.to_local(x, y, orient="R0")` -> 同类型几何值（等价于 `.moved(-x, -y).oriented(O_inv)`，6.4.4）；
  - `.bbox()` -> `"box"` 或 `None`（返回精确有理 `Box`，不按网格取整；空区域返回 `None`；基本图形的 `bbox()` 不经转区域，例如零宽矩形返回其自身；仅 P6 未耗尽无理斜向路径按 6.2.5 向外取整到网格 `GRID`；`Text`/`text_rec` 返回位置处的零面积 `Box`，`Polygon`/`boundary_rec`/`box_rec`/`node_rec` 取顶点极值，路径 P3/P4 返回 `None`、P1/P7 报 `E6-2`，6.5.1）；
- **区域及可区域化面积基本图形（`Region`/`Box`/`Polygon`/`Path`）共有的布尔运算与扩缩方法（6.1.4、6.4.1、6.4.5、6.8）**：
  - `a & b`（正则交）、`a | b`（正则并）、`a - b`（正则差） -> 均返回 `"region"`（自相交报 `E6-1`、P1/P2/P6/P7 路径报 `E6-2`、无面积 `Text`/`NODE`/透传 `BOX` 报 `E6-4`）；
  - `.grow(dx, dy=None)` / `.shrink(dx, dy=None)` -> 非退化 `Box` 上为 `"box"`，其余为 `"region"`（按矩形 $[-dx, dx] \times [-dy, dy]$ 扩缩，`dy` 省略时等于 `dx`；`dx`、`dy` 非非负精确有理数报 `E6-5`，6.1.4、6.4.5；在可区域化非退化基本图形上调用，点集与先转 `Region` 一致，例如 `region(box((0, 0), (2, 2)).grow(1)) == region(box((0, 0), (2, 2))).grow(1)`；非退化 `Box` 保型，例如 `box((0, 0), (2, 2)).grow(1) == box((-1, -1), (3, 3))`，`dx`、`dy` 都为 0 时返回原 `Box`；`Box` 缩没了或对零面积 `Box` 调用报 `E6-8`，允许缩没时写 `region(b).shrink(...)`；对自相交多边形报 `E6-1`、P1/P2/P6/P7 路径报 `E6-2`、无面积 `Text`/`NODE`/透传 `BOX` 报 `E6-4`，6.8）；
- **`Region` 几何查询、拆分、测量与填洞方法（6.4.7、6.5.1–6.5.7、6.6.1–6.6.2；除 `fill_holes` 外也可在 `Box`、`Polygon`、`Path` 上直接调用，见下一项）**：
  - `.is_empty()` -> `"bool"`（6.5.1）；
  - `.area()` -> `"num"`（精确有理面积 μm²，空区域返 `0`，6.5.1）；
  - `.contains_point(p)` -> `"bool"`（闭集包含点 `(x, y)`，6.5.2）；
  - `.contains(other)` -> `"bool"`（闭集包含，6.5.2）；
  - `.intersects(other)` -> `"bool"`（内部相交，仅共边/共点为 `False`，6.5.2）；
  - `.touches(other)` -> `"bool"`（不相交且边界有公共点，6.5.2）；
  - `.components()` -> `list[region]`（按 6.3.5 规范序返回各几何连通块，6.6.1）；
  - `.contours()` -> `list[tuple[tuple, tuple]]`（每连通块 `(outer_pts, holes_pts)`，6.6.2）；
  - `.edges()` -> `list[tuple[tuple, tuple]]`（全部规范有向边 `(p, q)`，内部在左侧，6.6.2）；
  - `a.min_distance(b, *, grid=None, rounding=None)` -> `"num"` 或 `None`（两闭点集之间的最小欧氏距离，`b` 也可为可转为区域的基本图形；任一方为空返回 `None`，相交或相接返回 `0`，6.5.4）；
  - `.min_width(*, grid=None, rounding=None)` -> `"num"` 或 `None`（全部内侧相向规范边对的最小欧氏距离；没有可测边对时返回 `None`，空区域亦然，6.5.5）；
  - `.min_space(*, grid=None, rounding=None)` -> `"num"` 或 `None`（全部外侧相向规范边对，即同一连通块的凹口与不同连通块之间间隙的最小欧氏距离；没有可测边对时返回 `None`，例如单个矩形，6.5.5）；
  - **测量值的精确性与取整（6.5.7）**：保守模式省略 `grid` 时返回数学上的精确值，精确值为无理数报 `E6-7`；同时给出 `grid`（正精确有理数）与 `rounding`（`"floor"`、`"ceil"` 或 `"round"`，不含 `"trunc"`）时，两种模式都按第 2 章 2.2.8 同名取整函数把精确值取整到 `grid` 的整数倍（参数非法报 `E6-5`）；只给 `grid` 不给 `rounding` 报 `E3-8`，保守模式只给 `rounding` 同样报 `E3-8`；宽松模式省略 `grid` 时可以使用解释器的全局网格与取整方向并记入求值报告，只给 `rounding` 时以它覆盖全局取整方向；没有可测对象一律返回 `None`，返回值为 `None` 时直接参与数值比较报 `E2-2`；
  - `.fill_holes()` -> `"region"`（填充每个几何连通块的全部封闭孔洞：取各连通块规范外轮廓围成的区域之正则并；落在洞内的其他连通块随之填入，有缺口的环不构成洞，空区域返回空区域；只在单点相接的几个连通块不连通，它们合围出的区域不是洞，不被填上，与 Calibre 的缺省行为一致（6.3.4）；只计算几何值，不放置图形，6.4.7）；`fill_holes` 只是 `Region` 的方法；
- **基本图形直接调用区域方法（6.6.4）**：`Box`、`Polygon` 与 `Path` 可以直接调用上一项中除 `fill_holes` 外的全部方法（`is_empty`、`area`、`contains_point`、`contains`、`intersects`、`touches`、`components`、`contours`、`edges`、`min_distance`、`min_width`、`min_space`），效果等同于先把参与运算的基本图形（含作为参数传入的基本图形）按第 6 章 6.2 节转为 `Region` 再调用同名方法；无法转为区域时给出与显式转换相同的错误（自相交多边形 `E6-1`，6.2.5 类别 P1/P2/P6/P7 路径 `E6-2`）；`Text` 与透传的 `node_rec`、`box_rec` 调用这些方法报 `E6-4`；其余记录级构造须先用 `region(...)` 显式转换。基本图形自身的 `.bbox()` 保留 6.5.1 语义：例如 `z = box((0, 0), (0, 5))` 时 `z.bbox()` 返回 `z`，`z.is_empty()` 为 `True`，`region(z).bbox()` 返回 `None`。

## A.5 层、层映射与外部 GDS

| 名称 / 签名 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- |
| `layer(L, D)` | `"layer"` | 按编号直接构造层值（取代原 `gds(L, D)`）：`L`、`D` 均须为 `"int"`（传入 `num` 如 `10.0` 报 `E7-1`）；`0 <= L, D <= 65535` 得普通层；`L <= -1` 且 `0 <= D <= 65535` 得非输出特殊层（默认不写进 GDS；随移除 `BOUNDARY`，`(-1, 0)` 已释放为一般非输出特殊层）；参数非 `int`、`L > 65535` 或 `D` 不在 `0..65535` 范围内报 `E7-1`，因此不能直接用负数 `D` 伪造负片层 | 7.1.2、7.1.4–7.1.5 |
| `layer.neg`（属性） | `"layer"` | 对普通层 `(L, D)`（全 `0 <= D <= 65535`）返回其负片层 `(L, ~D)`；对负片层或非输出特殊层（`L <= -1`）取 `.neg` 报 `E7-2` | 7.2.1–7.2.3 |
| `L1 == L2` / `L1 != L2`；哈希；`str(L)` / `repr(L)` | `"bool"`；—；`"string"` | 同一次求值内按底层 `(L, D)` 编号比较（别名相等），有序比较报 `E2-5`；按编号哈希，别名是同一个字典键；层值不携带来源名，`str`/`repr` 写作 `layer(L, D)`，负片层为 `layer(L, d).neg`（如 `layer(68, 20)`、`layer(68, 20).neg`、`layer(-1, 0)`） | 2.3.4、2.5.3、2.5.5、7.3.3、7.5.1 |
| `layer_map(d)` | `"layer_map"` | 按 12.4.3 校验手写字典 `{(src_L, src_D): target, ...}` 并构造只读层映射：键为 `0..65535` 的 `(int, int)` 二元组（传入 `num` 分量报 `E12-5`），目标为普通层、非输出特殊层（`L <= -1`）或 `None`（显式丢弃）；非法键、非法目标或映射到负片层报 `E12-5`。`tech().layer_map`（A.10.2）与并集结果是同一类型 | 12.4.2–12.4.3 |
| `m[(L, D)]`、`(L, D) in m`、`len(m)` | 目标层或 `None`、`"bool"`、`"int"` | 查询源编号的目标（键须为 `(int, int)`，键不存在报 `E2-7`）、判断有无该条目、条目数；没有条目的映射在布尔上下文中为假；值只读，对其下标赋值报 `E2-2` | 12.4.2 |
| `for k in m`、`m.keys()`、`m.values()`、`m.items()` | 源编号 `(int, int)`；`"list"` | 按键升序（先比 `L`、再比 `D`）遍历源编号 `(int, int)`；三个方法按同一顺序分别返回键、目标与 `((L, D), 目标)` 二元组的列表 | 12.4.2 |
| `str(m)` / `repr(m)` | `"string"` | 两者相同，写作 `layer_map({k1: v1, ...})`，条目按键升序，目标按层的文字写出或写作 `None`，例如 `layer_map({(91, 0): layer(91, 0), (99, 0): None})` | 7.5.1、12.4.2 |
| `m1 == m2` / `m1 != m2`；哈希；传参 | `"bool"`；—；— | 按内容比较：键集合相同且每个键的目标相等（层按底层编号比较，或同为 `None`）；与其他类型的值比较恒不相等；有序比较报 `E2-5`；不可哈希，作字典键或集合元素报 `E2-5`；可以作为 `@cell` 实参，也可以写进配置字典 | 2.5.2、2.5.5、5.2.2、12.4.2 |
| `A \| B`（层映射并集） | `"layer_map"` | 至少一方为 `layer_map`，另一方为 `layer_map` 或符合 12.4.3 的手写字典，可交换、可链式（如 `tech().layer_map \| {(199, 1): tech().blk_m1}`）；手写字典先按 12.4.3 校验；同键同目标合并为一条，同键不同目标（含一方为 `None`）报 `E12-5`；两方都是 `dict` 时为普通字典并集，结果仍是 `dict`，不做冲突检查 | 12.4.2 |
| `gds_file(path, *, config=None, root=None, rename=None, prefix=None, layers=None, dbu=None, md5=None)` | `"structure"` | 读入一个外部 GDS 文件，得到所选根结构及其可达子结构，可放置、查询外框、回读与回读再放置（不能摊平放置，`E9-5`），或在入口写出为输出根；只能在入口求值阶段调用（模块加载阶段报 `E3-7`）。`path` 是必填的普通形参，可按位置或按名传入，须为非空相对 POSIX 路径 `string`（传入列表等其他类型报 `E2-2`）：先相对写下该调用的 `.lyk` 文件所在目录查找，再按解释器的 GDS 搜索路径逐个查找，首个命中生效（路径非法或全部未命中报 `E12-1`）。其余参数只能按名传入（`gds_file("adc.gds", m)` 报 `E3-8`）；显式参数整项替换 `config` 字典中的同名项，显式传入 `None` 等同省略，`config` 不是 `dict` 或含未知键报 `E12-9`。`layers` 为 `layer_map` 或普通 `dict`（其他类型或非法条目报 `E12-5`），省略即空映射；保守模式下实际用到的源编号缺条目报 `E12-4`（宽松模式可自动丢弃并记入报告）；`root` 按原始 `STRNAME` 选根（`E12-3`）；`rename` 键未命中报 `E12-9`，改写后的名字按第 11 章检查（`E11-3`）；`prefix` 附加在全部可达结构名之前；`dbu` 不是正数报 `E12-9`、不是数值报 `E2-2`，与源库 `UNITS` 第二字段精确值 × $10^6$ 的相对差超过 $2^{-50}$ 报 `E12-6`（12.5.1）；参数检查先于文件查找；`md5` 为 32 个十六进制数字（格式非法报 `E12-9`，不符报 `E12-7`） | 12.1.1、12.2.1–12.2.3、12.3.2–12.3.3、12.4.1、12.6.1 |

## A.6 放置、回读、结构与放置句柄成员

A.6.1 **内置函数 `place(...)` 的四种调用形式（第 8 章 8.1.2、第 5 章 5.6.3、第 13 章 13.4.2、第 14 章 14.6.2）**：`place(...)` 按 Starlark 规则绑定实参（第 3 章 3.4.3）：首参 `obj` 是普通形参，可按位置或按名传入（`place(s, x=1)` 与 `place(obj=s, x=1)` 等价），`*` 之后的选项只能按名传入。解释器先绑定 `obj`，按其类别与所处上下文选定下列一种形式，再按该形式绑定其余实参：

```python
# 1. 活动 @cell 内 — 几何值放置（返回 None；orient 默认 "R0"）
place(obj, *, layer, x=0, y=0, orient="R0", props=None, net=None)

# 2. 活动 @cell 内 — 结构与阵列放置 SREF / AREF（返回 placement 句柄；orient 默认 None；flatten=True 时摊平，返回 None）
place(
    obj, *,
    x=0, y=0, orient=None,
    reflect=False, abs_mag=False, abs_angle=False, mag=1, angle=0,
    cols=None, rows=None, col_step=None, row_step=None,
    elflags=None, plex=None, props=None,
    inst=None, netmap=None, devmap=None,
    flatten=False,
)

# 3. 活动 @cell 内 — 引脚放置（obj 为 pin 对象；返回 None）
place(obj, *, render_pin=True)

# 4. @entry 定义体（无活动 @cell 时）— 写出输出根并可选绑定顶层网表（返回 None）
place(obj, *, subckt=None, netmap=None, devmap=None)
```

- **形式 1**：`obj` 为几何值（基本图形、区域或记录级构造），`layer` 必须显式给出；`x`、`y`、`orient` 等价于先施加 `obj.oriented(orient).moved(x, y)` 再放置；可选 `net="..."` 网络声明（非法报 `E13-1`，13.2.1）与 `props`（构造时已带 `props` 的记录级图形不得再传，`E8-10`）；
- **形式 2 姿态默认值与互斥规则（8.1.2、8.1.5）**：结构放置的 `orient` 默认为 **`None`**（而非 `"R0"`）；**仅当既未指定 `orient` 也未指定任何一项原生变换字段（`reflect`/`abs_mag`/`abs_angle`/`mag`/`angle`）时**，采用恒等姿态 `"R0"`。验收例：`place(s, reflect=True)` 与 `place(obj=s, reflect=True)` 均合法；`place(s, orient="R0", reflect=True)` 因同时显式给出 `orient` 与原生变换字段而报 **`E8-10`**；`cols`/`rows`/`col_step`/`row_step` 按非 `None` 计，须全部给出或全部省略（部分给出报 `E8-10`；显式传 `None` 与省略相同）；`inst`/`netmap`/`devmap` 声明放置的网表对应（13.2.3、13.3.4）；
- **形式 2 的摊平放置（9.4）**：`flatten=True` 时不写出引用，把 `obj` 封口后的元素逐个拷进当前 cell，保留元素类型，施加这次放置的姿态与平移；`obj` 中的引用只拷引用、不往下摊；负片层上的图形不拷（已作用过）；被摊平结构的显式 `set_bbox` 外框、引脚、锚点、网络、器件、断言、豁免与 `props` 不跟随；返回 `None`。只接受 `x`、`y` 与有效正交单位缩放的姿态（`orient` 或等价原生字段）；其余参数给出非 `None` 的值报 `E8-10`；外部 GDS 结构或含带绝对变换位引用的结构报 `E9-5`；只被摊平的结构是试生成，不写进 GDS；
- **形式 3（引脚放置）**：`obj` 为 pin 对象（A.7.2），仅接受可选关键字 `render_pin: bool = True`（非 `bool` 含 `None` 报 `E2-2`，其他关键字报 `E8-10`）。先把 `obj` 作为当前 cell 名为 `obj.name` 的逻辑引脚接入点登记，追加到 `.pins[obj.name]` 元组末尾（同名 pin 的 `direction`/`use` 不一致或在 `render_pin` 回调期内放置 pin 报 `E13-2`）；当 `render_pin=True`（默认）时调用所绑定实现的 `render_pin(self, p)`（A.10.2），实现没有覆盖时用 `BaseTech` 的缺省画法（有 `shape` 则放到 `layer`，有 `label_pos` 则在 `layer` 上放内容为 `name` 的 `Text`，附录 I I.3）；当 `render_pin=False` 时仅跳过本次 `render_pin` 调用（不写出物理图形/文字，证据记录 `"rendered": false`）。pin 的坐标按当前 cell 局部坐标使用，不再变换；渲染出的图形与标签照常判网格（离网报 `E8-1`）、受同层负片裁剪，被切或切空不是错误，也不触发 `E8-6`；
- **形式 4（入口级）**：`obj` 须为 `structure`；只接受 `subckt`/`netmap`/`devmap`，表示把 `obj` 及其可达子结构写出并加入输出根集合；同一次入口执行中对同一逻辑生成只能提交一次（第二次报 `E5-6`）；入口执行完毕输出根集合为空报 `E5-5`；
- **错误归属**：活动 `@cell` 内缺少 `obj`、传入多余位置实参、传入任何形式都没有的关键字、对非 pin 对象传入 `render_pin` 或缺少几何放置必选 `layer` 报 `E3-8`；`obj` 既非几何值、结构也非 pin 对象，或对 pin 对象传非 `bool` 的 `render_pin` 报 `E2-2`；传入只属于其他形式的关键字（如对几何值传 `cols`/`mag`/`inst`/`flatten`，不论取值，`flatten=False` 也算；对结构传 `layer`/`net`；对 pin 对象传 `render_pin` 以外的任何关键字）或违反互斥/组合约束（含摊平放置的参数限制，9.4.4）报 `E8-10`；在 `@entry` 定义体（无活动 `@cell`）中传入非结构值（含 pin 对象）或任何几何/实例放置参数报 `E5-5`，`subckt`/`netmap`/`devmap` 取值或组合非法报 `E14-4`；其他无活动 `@cell` 的上下文中调用报 `E3-6`；指向同一最终输出结构名的不同放置对应不同网表子电路定义时按 11.6.2、14.6.2 报 `E11-7`。

A.6.2 **回读内置函数与 `structure`/`placement` 全部成员**：

| 名称 / 签名 | 适用接收者 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- | --- |
| `region(layer, window=None)` | 活动 `@cell` 全局调用 | `"region"` | 回读截至当前语句的本 cell 在 `layer` 与 `window` 交集上的逻辑运行时视图（非活动 `@cell` 报 `E3-6`，负片层报 `E9-4`，非法窗口 `E9-3`，看不透 `E9-1`/`E9-2`） | 9.1.2–9.1.4 |
| `texts(layer, window=None)` | 活动 `@cell` 全局调用 | `list[tuple[tuple[num, num], string \| bytes]]` | 回读截至当前语句的本 cell 在 `layer` 上全部文字；条目格式与合法 UTF-8 统一返 `string` 见 9.2.3，按位置、UTF-8 字节与放置路径规范排序且保留重复多重性见 9.2.4（非活动 `@cell` 报 `E3-6`） | 9.2.1–9.2.4 |
| `.bbox()` | `structure` / `placement` | `"box"` 或 `None` | 显式 `set_bbox(box)` 最后一次有效声明优先（向外取整到网格 `GRID`），未调用 `set_bbox` 时取本 cell 图形与子放置外框之并（向外取整到网格 `GRID`）；不可算报 `E8-9`；空返回 `None` | 8.5.1–8.5.3 |
| `.region(layer, window=None)` | `structure` / `placement`（含整个阵列句柄与元素句柄） | `"region"` | 展开回读目标结构（结构局部坐标，与语句先后无关）或放置（父 cell 坐标）在该层上的精确区域；透传放置按 9.3.2 精确计算，结果不能精确表示时保守模式报 `E9-1`、宽松模式按配置取整；首参非层值或为负片层报 `E9-4`，非法窗口报 `E9-3` | 9.1.2–9.1.4、9.3.2 |
| `.texts(layer, window=None)` | `structure` / `placement` | `list[tuple[tuple[num, num], string \| bytes]]` | 展开回读目标结构或放置的文字列表；条目类型见 9.2.3，规范排序与重复项保留见 9.2.4 | 9.2.1–9.2.4 |
| `.pos` / `.x` / `.y` | `placement`（含整个阵列句柄与元素句柄） | `tuple[num, num]` / `"num"` / `"num"` | 放置原点在父 cell 坐标系中的精确有理坐标及其横、纵分量（例如原点放在 `(100, 20)` 时依次为 `(100, 20)`、`100`、`20`）；整个阵列句柄为阵列原点 $P_0$，元素句柄 `arr[col, row]` 为 $P_0 + \text{col} \cdot \text{col\_step} + \text{row} \cdot \text{row\_step}$ | 8.1.4、8.1.7 |
| `.pins` | `structure` / 单个放置句柄（`SREF` 句柄或元素句柄 `arr[col, row]`） | 已冻结 `dict[string, tuple[pin, ...]]` | 键为该 cell 中显式 `place` 过的引脚名，按首次放置的顺序；值为按 `place` 顺序列出同名 pin 对象的只读元组（只放置一次也返回单元素元组）；只含本 cell 显式放置的 pin，子结构的引脚不自动进入，外部 GDS 结构为空；`s.pins` 中是结构局部坐标的声明值，`p.pins` 中每个 pin 的 `shape` 与 `label_pos` 已按该次放置的有效变换精确换算到父 cell 坐标（只换算一次），其余属性不变；支持 `c[name]`、`name in c`、`len(c)`、`c.keys()`、`for name in c`；名字不存在报 `E2-7`，修改报 `E2-6`；对整个阵列句柄查询报 `E13-5`；透传放置的换算结果不能精确表示时保守模式报 `E9-1`。集合形式 | 8.1.7、13.4.6 |
| `.anchors` | `structure` / 单个放置句柄 | 已冻结 `dict[string, tuple[num, num] \| Shape]` | 键为该 cell 用 `anchor(name, target)` 公开的锚点名（按声明顺序），值为二维点 `(num, num)` 或任意 `Shape`（`Box`、`Polygon`、`Path`、`Text`、`Region`）；`s.anchors[name]` 为结构局部坐标，`p.anchors[name]` 为经该次放置变换的父 cell 坐标；名字不存在报 `E2-7`；对整个阵列句柄查询报 `E13-5`；透传放置的处理同 `.pins` | 8.1.7、13.6.2 |
| `arr[col, row]` | `AREF` `placement` | `"placement"` | 零基二维下标查询单元素虚拟放置句柄（`0 <= col < cols`, `0 <= row < rows`；`col`/`row` 非 `int`——含 `num` 如 `0.0`——报 `E2-2`；负索引或越界 `E2-7`；0.2 不设 `.at()`） | 8.1.4 |

## A.7 电气声明、对外接口声明与 pin 对象

A.7.1 **活动 `@cell` 内的器件与对外接口声明函数**：下列函数只能在调用栈上存在活动 `@cell` 帧且不处于默认参数、断言参数或豁免参数求值期时执行（否则报 `E3-6`）；它们只登记信息，成功后返回 `None`（13.1.2）。网络声明附着在几何值放置上（`place(..., net="...")`，A.6.1 形式 1），放置的网表对应由结构放置的 `inst`/`netmap`/`devmap` 给出（A.6.1 形式 2），引脚以 pin 对象表达、`place(p)` 才登记（A.7.2）：

| 函数签名 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- |
| `set_bbox(box)` | 声明当前活动 `@cell` 的显式逻辑结构外框（`box` 须为正面积 `Box`，传入非 `Box` 或零面积退化 `Box` 报 `E13-2`；只决定逻辑 `s.bbox()`，不写出任何 GDS 图形，允许物理图形伸出该外框，坐标向外取整到网格 `GRID` 且不触发 `E8-1`；同次生成内允许重复有效调用，以最后一次有效声明为准，从第二次起每次发出 `warning:bbox-redefined` 告警） | 8.5.1、13.1.2、13.6.1、17.2.7 |
| `device(name, cls, region=None, terminals=None, body=None, params=None, netlist_dev=None)` | 声明本地器件标注及可选器件区域、端子网络、体端、参数快照与网表器件关联（`params` 在调用时按对象图取快照，不冻结调用方原字典；`name`/`cls` 非非空 `string`、同一逻辑生成内重名、`body` 与 `terminals["b"]` 冲突或 `params` 含函数报 `E13-3`；多层映射按外层最近显式 `devmap` 优先解析，13.3.4） | 13.3.2、13.3.4 |
| `obstruction(layer, shape)` | 声明阻挡区：`layer` 为普通层或非输出特殊层（`L <= -1`），`shape` 为非空可区域化几何（非法报 `E13-2`）；与直接放在非输出特殊层上的图形一起汇总为按底层 `(L, D)` 编号索引的对外接口字段 | 13.6.1 |
| `anchor(name, target)` | 公开结构锚点：`name` 为非空 `string`，`target` 为二维点 `(x, y)`（分量接受 `int` 或 `num`，统一提升存为 `tuple[num, num]`）或任意内置图形 `Shape`（`Box`、`Polygon`、`Path`、`Text`、`Region`；空 `Region` 仍报 `E13-2`；注意 `anchor` 放宽至 `Shape` 不改变 `pin`、`obstruction` 与 `set_bbox` 的有面积要求，`Path`/`Polygon` 锚点可经 `.points` 读取变换后折点）；同一 cell 内重复公开同名锚点、名字或目标类型非法报 `E13-2`；上层经 `.anchors[name]` 读取（A.6.2） | 13.6.2 |

注：LEF 的 `PORT` 分组、`CLASS`、`SITE`、`SYMMETRY`、`ORIGIN` 与 `FOREIGN` 由 LEF 导出器或导出配置决定，不是语言内置函数（13.6.3）；原草案的 `symmetry(*flags)` 已删去。

A.7.2 **pin 对象（`"pin"`）与构造器 `pin(...)`（第 13 章 13.4）**：

```python
pin(name, *, layer=None, shape=None, label_pos=None, direction=None, use=None, from_pin=None)
```

- **构造只计算值**：返回只读 pin 对象（`type()` 为 `"pin"`）；`name` 可按位置或按名传入，其余参数只能按名传入；构造不是声明，不放置图形、不登记端口，可在任何上下文执行，构造时不判网格；
- **同名只读属性**：pin 对象提供与前六个参数同名的属性，未给出且未从 `from_pin` 继承的项为 `None`：`.name`（非空 `string`，必填，即逻辑端口名与本地网络名）、`.layer`（引脚所属的逻辑层，必须为普通层；构造完成时含经 `from_pin` 继承须非 `None`）、`.shape`（正面积 `Box`、非自相交正面积 `Polygon`、非空 `Region` 或 `None`，可含多块互不相连的几何）、`.label_pos`（`tuple[num, num]` 或 `None`，传入 `int` 分量时提升存为 `num`；与 `shape` 同时存在时须落在闭集 `shape` 内）、`.direction`（`None` 或 `"input"`、`"output"`、`"inout"`、`"tristate"`、`"feedthru"`）、`.use`（`None` 或 `"signal"`、`"power"`、`"ground"`、`"clock"`、`"analog"`）；`from_pin` 不成为属性；
- **构造检查（`E13-2`）**：参数类型、枚举值、层类别或形状非法，`layer` 缺失，`label_pos` 不在 `shape` 内，`shape` 与 `label_pos`（含继承所得）都没有，或 `from_pin` 不是 pin 对象；合法 pin 渲染出的图形或标签后来被负片裁剪，不追溯为构造错误；
- **`from_pin` 复制规则**：`pin(name, from_pin=src, ...)` 复制 `src` 的 `layer`、`shape`、`label_pos`、`direction` 与 `use`，本次显式给出的参数覆盖复制值，值为 `None` 的实参视为未给出；`name` 总须给出；只复制值，不建立网络对应，也不再施加坐标变换（13.4.5）；
- **值语义**：不可变；两个 pin 对象当且仅当六个属性逐项相等时 `==` 为真（`shape` 按几何值、`layer` 按底层编号比较）；不支持有序比较（`E2-5`）；按六个字段哈希，可作字典键与集合元素；布尔上下文中恒为真；可直接（含嵌套在容器中）作为 `@cell` 实参，传参保留调用时的值与坐标，不放置该 pin；
- **登记、同名与查询**：`place(p, *, render_pin=True)` 才登记逻辑端口并在 `render_pin=True` 时渲染（`render_pin=False` 局部跳过物理渲染，A.6.1 形式 3）；同一 cell 内同名 pin 表示同一逻辑引脚，各次放置的 `direction` 与 `use` 须分别相等（`None` 只与 `None` 相等），冲突时在后一次 `place(p)` 处报 `E13-2`；同一逻辑引脚的几块图形可以互不连通，连通要求由断言表达；上层经 `.pins[name]` 读取（A.6.2）。

## A.8 网表入口函数与 `netlist_view` 成员

A.8.1 **入口网表读取函数**：`netlist(name)` -> `"netlist_view"`（`.kind == "netlist"`），**仅允许**在选定 `@entry` 定义体（无活动 `@cell` 帧时）调用，按 `@entry(netlists=...)` 声明的逻辑名返回只读网表根视图；在模块加载期、活动 `@cell` 内或引用未声明名报 `E14-4`。`netlists` 的值为路径字符串（等价于 `{"path": s}`，不声明方言）或配置字典：`"path"` 必填，可选 `"format"`、`"section"`、`"roots"`、`"md5"`；装饰器求值期仅检查形状与字段类型（未知键、非法类型或缺 `"path"` 报 `E5-4`，即使被 `netlist_map` 覆写亦检查），`"format"` 方言支持、`"md5"` 格式/哈希与路径/多根边界等语义校验仅在进入所选入口前对 `netlist_map` 覆写后的最终生效配置执行并报 `E14-1`。`"format"` 取 `"spice"`、`"cdl"`、`"spectre"` 或实现另行接受的方言名（实现不支持报 `E14-1`）；省略或为 `None` 时不按扩展名或内容猜测方言，而按各标准方言分别解释实际读取的结果，结果不同或没有方言能读取报 `E14-7`。

A.8.2 **`netlist_view` 按 `.kind` 分类的只读成员与协议（第 14 章 14.2）**：五类视图统一 `type()` 为 `"netlist_view"`；读取视图上不存在的属性报 `E14-5`。按名查询一律使用复数集合名加下标，例如 `top.instances["X1"]`、`x1.devices["C0"]`、`dev.params["w"]`；网表视图不提供按子电路、实例、器件或参数名的点访问（`sub.M1`、`dev.w` 报 `E14-5`）。

| `.kind` 值 | 成员 / 操作 | 返回类型 | 语义说明 |
| --- | --- | --- | --- |
| 全部五种 | `.kind` | `"string"` | `"netlist"` \| `"subckt"` \| `"device"` \| `"iterated"` \| `"collection"` |
| `"netlist"`（网表根） | `.name`、`.dialect`、`.globals`、`.params`、`.subckts` | `"string"`、`"string"` 或 `None`、`tuple[string, ...]`、只读集合、只读集合 | 入口声明的逻辑网表名；本次实际生效配置中的方言名（经 `netlist_map` 覆写时取覆盖条目的 `"format"`，覆盖条目省略或为 `None` 时为 `None`，不继承源码原 `"format"`，14.2.2、14.6.1）；全局网络名（UTF-8 升序，14.2.4）；顶层参数（键按声明序，保留数值）；子电路集合（键为子电路名，按声明顺序；`nl.subckts["T"]` 返回按 `T` 声明的默认参数求值、不携带父侧放置绑定句柄的子电路视图，0.2 不提供查询时覆写顶层参数的写法） |
| `"subckt"`（子电路视图） | `.subckt`、`.ports`、`.globals`、`.params`、`.count`、`.devices`、`.instances` | `"string"`、`tuple[string, ...]`、`tuple[string, ...]`、只读集合、`"int"`、只读集合、只读集合 | 子电路定义名；按定义头次序展开的标量端口名；全局网络名；有效参数表（按需取值，子电路参数保留源单位，14.5.2）；本层正整数并联份数（由 `nl.subckts[...]` 取得时为 `1`）；体内叶器件（含黑盒）与子电路实例，均按网表书写顺序 |
| `"device"`（叶器件视图） | `.device_kind`、`.model`、`.port_nets`、`.terminals`、`.params`、`.count` | `"string"`、`"string"` 或 `None`、`tuple[string, ...]`、只读 `dict[string, string]` 或 `None`、只读集合、`"int"` | 器件种类 `"mos"`/`"res"`/`"cap"`/`"diode"`/`"bjt"`/`"ind"`/`"other"`（黑盒为 `"other"`）；模型名或黑盒主名（器件行没有模型名时为 `None`）；本子电路局部视角下按连接次序的端子网络名；方言附录规定了端子角色时的角色映射，否则为 `None`；实例行写出的源参数（已知几何参数已换算为 μm、μm²，14.5.1）；本层正整数并联份数 |
| `"iterated"`（阵列实例组视图） | `group[i]`、`len(group)`、`.indices`、`for e in group` | 元素视图、`"int"`、`tuple[int, ...]`、— | 按网表声明的编号取元素（`i` 须为 `"int"`，传入 `num` 报 `E2-2`；如 `Xbank<3:0>` 的 `group[0]` 是 `Xbank<0>`；编号不在声明集合中报 `E14-5`，不接受负数回绕）；元素个数；按声明次序的整数编号元组（对 `Xbank<3:0>` 为 `(3, 2, 1, 0)`）；按同一次序遍历元素。元素是携带父侧放置绑定句柄的子电路视图或叶器件视图，各自有 `.count` |
| `"collection"`（`.subckts`、`.devices`、`.instances`、`.params`） | `c[k]`、`c.get(k)`、`k in c`、`len(c)`、`for k in c`、`c.keys()`、`c.values()`、`c.items()` | 视图或参数值（`.params` 统一返 `"num"`）、同左或 `None`、`"bool"`、`"int"`、—、按集合次序给出 | `k` 须为 `string`（否则报 `E2-2`），按所属方言的大小写规则匹配；`c[k]` 键不存在报 `E14-5`，`c.get(k)` 返回 `None`；`.params` 读取无类型网表标量数值时各适配器统一返回 `"num"`（不按参数名猜类型或按分母降级）；`k in c`、`len(c)`、`for k in c`、`c.keys()` 只查键、不求值参数，`c.values()`、`c.items()` 对 `.params` 求值全部参数；集合只读，不是字典（`dict(c.items())` 可得普通字典）；一条阵列声明只贡献基名一个键，元素名如 `"Xbank<0>"` 不是键（`E14-5`） |

- **并联份数 `.count` 与源参数**：`.count` 是只读的正整数，表示本层有效并联份数，由实例行上的倍率键与方言默认倍率按方言附录算出；不跨层自动相乘（整路总数如 `x1.count * x1.devices["C0"].count` 由调用方显式计算）；`dev.params["m"]` 读取名为 `m` 的源参数自身，比较并联份数用 `.count`；读取 `.count` 时所需因子的值不能确定报 `E14-6`；
- **按需取值与禁止回退（14.4.1）**：版图实际读取的值及其依赖必须能求出确定值，否则报 `E14-6`（不退回子电路默认值或默认倍率）；未读取且未被依赖的参数不求值；
- **值语义（14.2.5）**：布尔上下文中恒为真；不支持任何比较，无条件不可哈希（`E2-5`）；`str`/`repr` 固定为 `"<netlist_view>"`；网表根视图及其 `.subckts`、`.params` 集合不得作为 `@cell` 实参（`E5-1`），其余视图（含子电路视图与叶器件视图的集合）可以传入，跨 `@cell` 入口快照时剥离父侧放置绑定句柄；向 `place(..., inst=...)` 或 `devmap` 传入不携带父侧放置绑定句柄的视图报 `E14-4`。

## A.9 连通规则、选择条件 `sel`、内置断言与豁免

A.9.1 **连通规则与派生层纯值构造器（第 15 章 15.1.2、15.2.1、15.4.1）**：

| 名称 / 签名 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- |
| `connectivity(conductors, derive=None, connect=None, *, stop=None, pin_map=None)` | `"connectivity"` | 构造并静态校验连通规则表，由工艺实现类的 `connectivity` 属性交付，断言与查看器经 `tech().connectivity` 读取；可选表级 `stop={conductor: blocker}` 在导体拆连通块前扣除阻断层，可选 `pin_map={pin_layer: [cond, ...]}` 显式覆盖该逻辑层引脚的承载导体集合（非法报 `E15-1`/`E15-2`） | 15.1.2、15.3.2、15.5.2 |
| `derive_layer(name, expr)` | `"derived_layer"` | 构造具名派生层引用（`name` 非空 `string`，`expr` 为无环层表达式）；具名 `DerivedLayer` 按 `(name, 结构等价表达式)` 支持 `==`/`!=` 与 `dict`/`set` 键哈希（匿名派生表达式仍不可比较/不可哈希报 `E2-5`；所有派生层均不可传入 `@cell` 实参报 `E5-1`） | 2.5.2、2.5.5、15.1.2、15.2.3 |
| `connect(via, joins, to, *, stop=None, within=None)` | `"connect_rule"` | 构造通孔连接声明：按每条规则先对 `via` 施加可选 `within` 求交与可选 `stop` 扣除后再拆为独立通孔块，支持同一物理通孔在 MIM 区内外分走不同规则；`via` 块须与 `to` 内部相交才连接 `joins` 与 `to`（非法报 `E15-2`） | 15.1.2、15.3.3 |
| `layer_and(a, b)` / `layer_or(a, b)` / `layer_not(a, b)` | 派生层表达式 | 最终版图上正则交、并、差（至少一方为派生表达式或 `chip_bounds()` 时等价支持 `&`、`\|`、`-`） | 15.2.1 |
| `layer_grow(a, dx, dy=None)` / `layer_shrink(a, dx, dy=None)` | 派生层表达式 | 最终版图上按矩形 $[-dx, dx] \times [-dy, dy]$ 扩缩，`dy` 省略时等于 `dx`（等价支持 `.grow(dx, dy=None)`、`.shrink(dx, dy=None)`；`dx`、`dy` 为负报 `E15-1`） | 15.2.1、6.4.5 |
| `chip_bounds()` | 派生层表达式 | 检查器侧芯片外框查询（用于隐式衬底等派生层；求值期当作几何使用报 `E15-3`） | 15.4.1、15.4.3 |

A.9.2 **`sel` 预声明选择条件命名空间（0.2 规范性；均返回 `"selection"`；非法参数或跨子类别运算报 `E16-2`）**：本小节对应第 16 章 16.3，所有成员在断言调用外单独调用时不开启只读守卫（16.2.1）。

| 函数签名 | 输出子类别 | 语义摘要 | 定义条号 |
| --- | --- | --- | --- |
| `sel.own(layer, window=None)` | `geometry` | 仅本实例所属结构自身直接放置（含 `flatten=True` 拷贝，不含未摊平子结构引用——即使子结构带 `check_flatten=True` 亦不含）且经负片裁剪后在 `layer`（与可选 `window`）上的展开几何区间 | 16.3.3 |
| `sel.self(layer, window=None)` | `geometry` | 本实例子树在 `layer`（与可选 `window`）上的展开几何区间 | 16.3.3 |
| `sel.final(layer, window=None)` | `geometry` | 最终版图 $F$ 在 `layer`（与可选 `window`）上的几何区间 | 16.3.3 |
| `sel.region(geom)` | `geometry` | 登记时刻快照的可区域化几何常数区域（变换至 $T$ 坐标） | 16.3.3 |
| `sel.net(name, layer=None, window=None)` | `geometry` | 本地网络 `name` 换名后在最终版图连通块上的几何（可选按原始层与窗口裁剪） | 16.3.3 |
| `sel.self_devices(cls=None, body=None, net=None)` | `device` | 本实例子树声明的器件集合（多项过滤取逻辑与） | 16.3.3 |
| `sel.self_pins(name=None, layer=None, direction=None, use=None, own_only=False)` | `pin` | 本实例子树中经 `place(p)` 放置的 pin 接入点实例集合（`own_only=True` 仅当前结构自身） | 16.3.3 |
| `sel.self_nets(name=None)` | `net` | 本实例子树存在有效面积网络声明（含面积 `pin`，**不含**纯点 `label_pos` 引脚）的网络集合 | 16.3.3 |
| `sel.devices_in(geom_sel, mode="intersects")` | `device` | 器件区域与 `geom_sel` 满足 `"intersects"` 或 `"inside"` 的器件集合 | 16.3.4 |
| `sel.pins_in(geom_sel, mode="intersects")` | `pin` | 本实例子树中引脚声明几何（面积 `shape`，或纯点 `label_pos` / 非正交透传点包络按闭集包含/相交区间）与 `geom_sel` 满足 `"intersects"` 或 `"inside"` 的 pin 集合 | 16.3.4 |
| `sel.region_of(obj_sel, layer=None)` | `geometry` | 将 `device`/`pin`/`net` 选择转为区域（对 `device` 传非 `None` `layer` 报 `E16-2`；输入为 `net` 时与 `sel.net` 同等依赖全图连通 $(G_{\text{known}}, G_{\text{opt}})$） | 16.3.4 |
| `sel.fill_holes(geom_sel)` | `geometry` | 对区间上下界分别施加第 6 章 `Region.fill_holes()` | 16.3.4 |

- **选择条件组合运算符（16.3.1）**：同子类别的 `"selection"` 值支持 `s1 & s2`（交）、`s1 | s2`（并）、`s1 - s2`（差），返回同子类别 `"selection"`；跨子类别运算报 `E16-2`。

A.9.3 **内置断言函数与豁免声明（0.2 规范性；均仅限活动 `@cell`，非活动 `@cell` 或禁止期报 `E3-6`；实参求值期禁放置/声明 `E3-6` 与禁改已有未冻结容器 `E16-1`，允许只读回读；登记成功后均返回 `None`）**：Laylark 0.2 共规定 **11 个内置断言函数**与豁免声明 `waiver`（早期草案名 `assert_short`/`assert_open`/`assert_same_net` 已废弃）：

| 类别名（`cls`） | 调用签名（分列显式选择、单层简写、双选集与网名/引脚选集重载） | 备注与关键规则 | 定义条号 |
| --- | --- | --- | --- |
| `keepout` | `assert_keepout(layer, region, scope, *, name=None)` | `scope` 取 `"own"`（仅本结构直接放置，含 `flatten=True` 拷贝）、`"self"`（本实例及子树）、`"outside"`（子树以外，含祖先、兄弟与同 cell 其他放置）或 `"global"`（整张最终版图）；`layer` 允许普通层与非输出特殊层 `L <= -1`；不带 `expect`；参数非法报 `E16-2` | 16.4.5 |
| `width` | 显式选择：`assert_width(target, d, *, name=None, expect=None)`；<br>单层简写：`assert_width(layer, d, window=None, *, name=None, expect=None)` | 仅单层简写带 `window`（适用 B.2.1 防误切规则，显式 `geometry` 选择不设第二 `window` 参数）；`d > 0`（`d <= 0` 报 `E16-2`） | B.2.1、16.2.3–16.2.4 |
| `space` | 显式单选集：`assert_space(target, d, *, name=None, expect=None)`；<br>单层简写：`assert_space(layer, d, window=None, *, name=None, expect=None)`；<br>双选集：`assert_space(target_a, target_b, d, *, name=None, expect=None)` | 单层简写 `window` 适用 B.2.2 防误切规则；双选集要求 `target_a`、`target_b` **均为 `geometry` 选择条件**（不接受裸 `layer`）；`d > 0` | B.2.2、16.2.3–16.2.4 |
| `enclosure` | `assert_enclosure(outer, inner, d, *, name=None, expect=None)` | `d >= 0`；`outer`/`inner` 可为 `geometry` 选择或简写 `layer` | B.2.3 |
| `symmetric` | `assert_symmetric(target, axis, *, name=None, expect=None)` | `target` 为 `geometry` 选择或简写 `layer`；`axis` 为 `("x", c)` 或 `("y", c)` | B.2.4 |
| `inside_ring` | `assert_inside_ring(devices, ring, *, name=None, expect=None)` | `devices` 为 `device` 选择；`ring` 为 `geometry` 选择或简写 `ring_layer`（简写取整张最终版图 `sel.final(ring_layer)`） | B.2.5 |
| `area` | `assert_area(target, min_area=None, max_area=None, *, window=None, name=None, expect=None)` | `min_area >= 0`（`None` 无下界）、`max_area > 0`（`None` 无上界），至少给出一项且同时给出时 `min_area <= max_area`（否则 `E16-2`）；`target` 为 `Layer` 时在最终合并层 $F_{\text{layer}}$ 上检查与 `sel.self(layer)`（`window=None`）或 `window` 内部相交的**完整几何连通块**扣洞面积；`target` 为 `geometry` `Selection` 时禁传 `window`（否则 `E16-2`） | B.2.6、16.4.4(2) |
| `isolated` | `assert_isolated(nets=None, *, name=None, expect=None)` | 取代旧 `assert_short`；`nets` 为 `None`（默认取本实例子树全部有效电气网络，含面积网络声明及面积/纯点 `pin` 附着网络，区别于仅选面积声明的 `sel.self_nets()`）、非空网络名 `str`、非空网络名列表 `list[str]` 或 `net` 子类别 `Selection`；`selected`/`expect` 计所选目标网集合触及的互异电气连通块数（仅当所选网自身含非确定附着或命中块 $K^{\uparrow} \neq K$ 时标 `unknown`；未选网仅乐观接入时不污染所选网精确块数但仍触发短路 `unchecked_scope`）；已知短路块在 $G_{\text{known}}$ 上报违例并支持豁免，无论是否给 `expect` 凡触及乐观不确定扩展（$K^{\uparrow} \neq K$）或异网乐观同块均并列保留 `unchecked_scope`（16.4.4 例 8、B.3.1） | 16.4.4(1)、B.3.1 |
| `connected` | 网络名形式：`assert_connected(target, *, name=None, expect=None)`（`target: str`）；<br>引脚选集形式：`assert_connected(target, *, name=None, expect=None)`（`target: Selection`，子类别须为 `pin`） | 合一取代旧 `assert_open` 与 `assert_same_net`；**网络名形式**检查本子树该网络全部有效网络声明与已放置 `pin`（含面积 `pin` 与纯点 `label_pos` 引脚闭集附着，15.5.2）连通于单块，**`expect` 计该网电气连通块数**；**引脚选集形式**先对下界 $S_{\text{must}}$ 核对同网（检查期确定混网 $\lvert N_{\text{must}} \rvert \ge 2$ 报 **`E16-2`** 中止该检查顶层；仅可能混网报 `unchecked`），检查所选引脚（含纯点 `label_pos` 引脚闭集附着）连通于单块，**`expect` 计选中引脚接入点个数 `len(S)`**（选集不确定时保留有限区间 $[\lvert S_{\text{must}} \rvert, \lvert S_{\text{may}} \rvert]$；选集精确但附着不确定时整条 `unchecked`、保留精确 `len(S)` 且不另叠 `expect` 违例） | 16.4.4(1)、B.3.2 |
| `param_match` | 直接值形式：`assert_param_match(param_name, actual, expected, *, name=None, expect=None)`；<br>器件比对形式：`assert_param_match(device_name, param_name=None, *, target_netlist_dev=None, name=None, expect=None)` | `target_netlist_dev` 保持**仅限关键字**；分派时用全部位置与关键字实参试配两种签名，选择唯一能绑定的形式（否则 `E3-8`）；多层器件关联按 13.3.4 外层最近 `devmap` 优先解析 | 13.3.4、B.4.1 |
| `count` | `assert_count(selection, expect, *, name=None)` | `expect` 为**必填核心参数**（非负离散整数 `int >= 0`，区别于其余类别的可选 `expect=None` 修饰） | B.4.2 |
| 豁免声明 | `waiver(reason, target=None, cls=None, params=None, region=None, path=None, max_hits=None)` | 登记向下作用的豁免标注（`target` 支持 16.2.4 六种严格互斥限定名语法，含跨根槽位 `"@<slot>/<rel_path>:<CellName>:<assert_name>"`，在登记期按 `load_overrides`/`mounts` 立即解析落盘，未挂载槽位报 `E4-9`、未命中重定向且含跨根 `_` 私有路径段报 `E4-2`；`cls` 接受上列 11 个规范性类别名，`params` 按 16.6.1 白名单校验，其余非法报 `E16-4`）；不绑定外部 GDS 版本 | 16.2.4、16.6.1–16.6.4 |

## A.10 工艺接口与实现：`tech()` 与标准成员

本节对应第 18 章。工艺接口与工艺实现都是不可实例化的类（第 3 章 3.7、第 18 章 18.1.2），都继承预声明前导库的抽象工艺基类 `BaseTech`（附录 I），语言不提供专用的工艺声明构造器：接口模块与实现模块均以真实类名直接导出并用 `load(...)` 导入（不再使用 0.1 的 `tech_interface`/`tech_impl` 固定槽位约定），例如 `load("@mock180/impl.lyk", "Mock180")`（18.2.1）；接口把实现必须给出的属性与方法/类内 `@cell` 方法写作 `ABSTRACT`，未标 `@abstract` 的具体实现类若残留未覆盖的 `ABSTRACT` 成员在加载收尾第 1 步报 `E2-12`（第 3 章 3.7.5–3.7.6）；子接口以普通类继承扩展父接口并同样标 `@abstract`，类 `C` 满足类 `I` 当且仅当 `I` 出现在 `C` 的方法解析顺序中（18.3）；属性类型标注与方法/类内 `@cell` 覆盖签名兼容性（前缀保名/序/必选性，允许尾部可选形参扩展）分别在加载收尾第 2、3 步核对（`E2-2`、`E3-13`），规则关系与层契约写在接口类的同名初始化方法中，用普通表达式、`if` 与 `fail(...)` 检查（`fail` 报 `E2-9`，18.2.2、18.2.5），在加载收尾第 4 步对每个具体实现类执行。

A.10.1 **工艺读取与工艺声明**：

| 名称 / 签名 | 返回类型 | 语义摘要与错误 | 定义条号 |
| --- | --- | --- | --- |
| `tech()` | `"tech"` | 返回本次运行所绑定具体实现的工艺视图；不接受实参（传入报 `E3-8`）。经视图读取的名字按实现类的方法解析顺序取值，读到普通方法或类内 `@cell` 方法得到以绑定实现类为 `self` 的受限绑定可调用对象（永久携带所声明类可见的签名 `gate_sig`，传入所声明接口未公开的实现类尾部私有参数或多余位置实参报 `E3-8`，含经变量、回调或 `*args`/`**kwargs`），方法与类内 `@cell` 体内经 `self` 读取不受限；写入报 `E2-6`。可读范围在调用时确定：无活动 `@cell` 时为实现类的全部成员与完整签名；有活动 `@cell` 时为最内层活动 cell 所声明工艺类（模块顶层 `@cell` 为其 `tech=` 声明，类内 `@cell` 方法为定义它的类）成员名的并集，读取其他名字报 `E18-12`。视图匹配满足其声明类的接口类型标注 `: I`（2.1.7）；不可比较、不可哈希（`E2-5`），不能被继承，不能作为 `@cell` 实参（`E5-1`；类对象本身仍可传），`str`/`repr` 为 `<tech NAME>`。加载阶段直接或间接执行到 `tech()` 报 `E3-11` | 3.5.1–3.5.2、18.2.4、18.4.4 |
| 模块顶层 `@cell(..., tech=X, check_flatten=False)`；<br>工艺类内 `@cell` / `@cell(name=..., check_flatten=False)` | （装饰器） | 模块顶层 `@cell` 必填 `tech`（裸写无括号在语法阶段报 `E18-7`，值为继承 `BaseTech` 的类或非空元组，纯 `@abstract` 接口声明在进入入口前核对，含具体实现类的在调用时核对）；继承 `BaseTech` 的类体方法上可加 `@cell` 或 `@cell(name=..., check_flatten=...)`（省略且禁止写 `tech=`，调用期核对 `self` 为本次绑定实现类，否则报 `E18-4`）；可选 `check_flatten` 严格要求 `bool`（非 `bool` 报 `E2-2`，重复关键字报 `E3-8`），控制有界 `check_level` 逐边 `0` 代价展开而不影响类内覆盖兼容性检查 `E3-13`；所绑定实现是全部 cell 的隐式输入与缓存依赖（5.4.2 第 4 项） | 5.2.3、5.2.6–5.2.7、5.4.2、16.5.1、18.2.4、18.4.1 |
| `@entry(..., tech=C)` | （装饰器关键字，必填） | 指定本入口运行时绑定的具体工艺实现类 `C`（例如经 `load("@mock180/impl.lyk", "Mock180")` 导入的 `Mock180`）：不是继承 `BaseTech` 的类报 `E18-7`，是 `@abstract` 抽象类报 `E18-11`；每次运行只绑定所选入口的实现，其他入口的 `tech` 不触发绑定，一次运行恰好一个实现；单 cell 测试入口的实现取自求值配置，同样须是非 `@abstract` 的具体实现类 | 5.6.2、5.7.1、18.4.2 |

- **入口实现与兼容性检查（18.4.3）**：全部模块加载并完成类的加载收尾四步检查与冻结之后、进入所选入口之前，依次检查：任一已加载入口的 `tech` 为 `@abstract` 类报 `E18-11`（不论该入口是否被选中）；按模块顶层 cell 的登记次序，`tech` 声明全是 `@abstract` 接口类的已加载顶层 cell 中有类不在所绑定实现的方法解析顺序中报 `E18-4`（不看本次是否会被调用）；所绑定实现的标准成员（A.10.2）值不符合约定报 `E18-9`。`tech` 声明含具体实现类的顶层 cell 与全部工艺类内 `@cell` 方法不参加入口前检查，而在每次被调用时、实参绑定、形参类型检查与禁止值检查之后、名字模板求值之前核对（类内 `@cell` 要求 `self is bound_impl`），不满足报 `E18-4`。

A.10.2 **语言按约定名读取的标准成员（18.1.3）**：下表各名由 `BaseTech` 定义并给出缺省值（附录 I I.3），语言、工具或设计代码经方法解析顺序从所绑定的实现类读取，不覆盖即取缺省值；`BaseTech` 另声明 `dbu = ABSTRACT`、`grid = ABSTRACT`，必须由具体实现给值，但它们不是标准成员：语言不读它们，本次的 `DBU`、`GRID` 由入口声明（A.1.2、A.1.3），它们的取值由 `BaseTech` 的初始化方法检查（附录 I I.2）；所绑定实现的标准成员值不符合下表，在兼容性检查时报 `E18-9`。除下表外，工艺类全部属性与方法（层值、规则值、生成器与辅助方法等）的名字、类型和含义均由工艺接口约定，设计代码经 `tech().name` 读取：

| 成员 | `BaseTech` 中的值 | 实现给出的值、用途与缺省行为 | 定义条号 |
| --- | --- | --- | --- |
| `layer_map` | 空映射 | `layer_map` 值（A.5）；工艺提供的源 GDS 层映射，可读取、遍历、打印、按内容比较并传给 cell，可直接写 `gds_file(..., layers=tech().layer_map)` 或参与映射并集 | 18.1.3；7.4.1、12.4.2 |
| `connectivity` | `None` | 连通规则表（A.9.1）或 `None`；断言检查与版图查看器经 `tech().connectivity` 读取；为 `None` 时依赖连通图的检查报“未检查” | 18.1.3；15.1.1–15.1.2 |
| `render_pin` | 缺省画法 | 方法 `def render_pin(self, p)`，`self` 之后恰有一个必填的普通形参，或者没有必填形参但能接受一个位置实参（可选普通形参或 `*args`），且没有必填的仅关键字形参（否则 `E18-9`，18.1.7）；`place(p)` 放置 pin 对象时调用的渲染方法（见下）；缺省画法把 `shape` 放到 `p.layer`、在 `p.layer` 上于 `label_pos` 处放置内容为 `p.name` 的文字（附录 I I.3） | 18.1.3、18.1.7；13.4.2 |
| `tool_config` | `None` | `None` 或字典：键是非空 `string`（工具名），值是指向挂载根内常规文件的非空相对 POSIX 路径，按写下该赋值的类所在 `.lyk` 文件的目录解析，须留在该类所在挂载根之内、不含 `.git` 路径段（否则 `E18-9`）；把工具配置文件（例如版图查看器的显示样式）指给工具，语言不读这些文件，也不规定格式，它们不进 `@cell` 缓存键 | 18.1.3、18.4.3；5.4.2 |

- **`render_pin(self, p)` 的调用约定（18.1.7）**：pin 一律由所绑定实现的 `render_pin` 渲染，实现没有覆盖时用 `BaseTech` 的缺省画法。在活动 `@cell` 内执行 `place(p)` 时，解释器先为当前 cell 登记 `p` 表示的逻辑端口，再以所绑定实现类为 `self`、以被放置的 pin 对象为 `p` 调用该方法；方法在执行 `place(p)` 的活动 cell 中运行，其中的 `place(...)` 把图形与文字放进这个 cell。`p` 的只读属性 `name`、`layer`、`shape`、`label_pos`、`direction`、`use` 即全部引脚信息，实现的规则与层值经 `self` 读取，不受当前 cell 的 `tech` 声明限制，也不需要调用 `tech()`。`p` 只有 `shape` 时只放引脚图形、不放标签，只有 `label_pos` 时只在该处放标签、不放图形，两者都有时两者都放；图形与标签放到哪一层、是否附加 GDS 属性由实现决定。渲染方法只负责物理输出：不能修改或撤销已登记的逻辑端口，也不应再放置 pin 对象或登记器件、断言与豁免；它放置的图形与文字照常判网格、受负片裁剪。
- **生成器方法与类内 `@cell` 方法**：`@abstract` 接口在类体内用体为 `ABSTRACT` 的类内 `@cell` 方法（如 `@cell def PMOS(self, w: num, l: num = 1.0) -> Structure: ABSTRACT`）或抽象方法声明生成器签名；具体工艺实现直接在类体内用 `@cell` 或 `@cell(name="...")`（省略 `tech=`）定义类内 `@cell` 方法覆盖并绘制结构（淘汰将顶层 `@cell` 赋给类属性覆盖接口方法的写法，后者报 `E3-13`）。加载收尾第 3 步核对实现的覆盖签名必须保持接口已声明的前缀用户形参（名称、顺序、必选/可选性与兼容类型标注），允许在末尾追加带默认值的工艺专有可选形参（`E3-13`）；调用 `tech().PMOS(...)` 时先按当前 cell 所声明接口可见的签名守门（传入所声明接口未公开的尾部私有形参报 `E3-8`），再按绑定实现版本填入缺省值并由 PDK 用 `if` 与 `fail(...)` 检查物理尺寸范围（`E2-9`）；生成结果公开的引脚经 `cell.pins` 查询（18.2.4、18.4.4）。
- **与内置名重名**：标准成员 `layer_map`、`connectivity` 与同名内置函数重名；宜在模块顶层先构造映射与连通规则表，再在类体中赋给属性，例如 `connectivity = _CONN`（18.1.3 注）。类体中某名字在赋值之前被读取时按模块块与预声明块解析，例如 `connectivity = connectivity(...)` 右侧调用的是内置构造器（第 3 章 3.7.1）。
