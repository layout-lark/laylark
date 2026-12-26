# 附录 I　预声明前导库（规范性）

本附录是规范性附录，逐字给出 Laylark 0.2 的预声明前导库，并规定它的加载方式、成员、标识与版本演进。前导库目前只定义抽象工艺基类 `BaseTech`。工艺接口与工艺实现怎样继承和使用它见第 18 章，`@abstract` 与 `ABSTRACT` 见第 3 章 3.7.6；预声明块其余内置类型与函数的只读声明桩文件 [`docs/spec/laylark_builtins.pyi`](../laylark_builtins.pyi) 由工具链配套提供，不参与运行时前导库加载（第 2 章 2.7.2）。

## I.1 定位与加载

I.1.1 **前导库是一段 Laylark 源码**：前导库是用 Laylark 写成的一个模块，源码见 I.2。它向预声明块（第 3 章 3.1.1）只公开一个名字 `BaseTech`；以 `_` 开头的名字不公开。`ABSTRACT` 是语言的原生占位系统常量，不由前导库定义（第 3 章 3.1.9、3.7.6）。

I.1.2 **自动加载，无须导入**：每次运行在加载任何用户模块之前加载前导库。前导库属于语言本身，不属于任何挂载根（第 4 章 4.1.1）：用户不能也不需要用 `load` 导入它，它不出现在挂载根表 `roots` 与源码清单 `sources[]` 中。`BaseTech` 与其他预声明名字一样可以在每个模块中直接读取，也可以被模块顶层的同名绑定遮蔽（第 3 章 3.1.8）；遮蔽只影响该模块中这个名字指向什么，判定“是否继承 `BaseTech`”时始终以前导库定义的类为准（第 18 章 18.1.2）。遮蔽按第 3 章 3.1 的静态解析处理：模块中只要有对 `BaseTech` 的顶层绑定，整个模块中的 `BaseTech` 都指这个模块全局。例如 `class BaseTech(BaseTech): ...` 的基类表达式读到的是尚未赋值的模块全局，报 `E3-2`。

I.1.3 **每个解释器原样提供**：每个合规解释器都必须提供 I.2 的源码，一字不改，并按普通 Laylark 源码的语义执行它：模块顶层执行完毕后冻结，`BaseTech` 参加类的加载收尾（第 3 章 3.7.5）。实现可以预先编译或缓存前导库，但可观察的行为必须与执行 I.2 的源码相同。实现不得选择性地内置其中一部分，也不得增删或改写成员。

I.1.4 **`BaseTech` 是抽象类**：`BaseTech` 显式标有 `@abstract`，且其 `dbu` 与 `grid` 为 `ABSTRACT`，按第 3 章 3.7.6 是抽象类，因此不单独作为接收类初始化，也不能作为入口的 `tech=`（第 18 章 18.4.2，`E18-11`）。全部工艺接口类与工艺实现类都必须继承 `BaseTech`（第 18 章 18.1.2）。不需要任何工艺数据的模块顶层 cell 写 `@cell(tech=BaseTech)`，它与任何具体实现都兼容。

## I.2 `BaseTech` 源码

下列源码按 UTF-8 编码、LF 换行，末尾有一个换行符，不含其他空白差异。I.4.1 的标识按这些字节计算。

```python
# Laylark 0.2 predeclared prelude. Every interpreter provides this text verbatim.
from __future__ import laylark_0_2

_EMPTY_LAYER_MAP = layer_map({})

@abstract
class BaseTech:
    """Root class of every process interface and process implementation."""

    dbu = ABSTRACT                   # process database unit in um
    grid = ABSTRACT                  # manufacturing grid in um
    layer_map = _EMPTY_LAYER_MAP     # source GDS layer map
    connectivity = None              # connectivity rule table, or None
    tool_config = None               # tool name -> file in the package, or None

    def BaseTech(self):
        if type(self.dbu) not in ("int", "num") or self.dbu <= 0:
            fail("dbu must be a positive number")
        if type(self.grid) not in ("int", "num") or self.grid <= 0:
            fail("grid must be a positive number")
        if floor(self.grid / self.dbu) != self.grid / self.dbu:
            fail("grid must be a positive integer multiple of dbu")

    def render_pin(self, p):
        if p.shape is not None:
            place(p.shape, layer=p.layer)
        if p.label_pos is not None:
            place(text(p.label_pos, p.name), layer=p.layer)
```

## I.3 成员说明

下表中 `dbu`、`grid` 以外的成员是语言按约定名从所绑定实现读取的标准成员（第 18 章 18.1.3）。所绑定实现的这些成员（含从 `BaseTech` 继承的缺省值），取值须符合第 18 章 18.1.3 的约定，否则在兼容性检查时报 `E18-9`（第 18 章 18.4.3 第 3 项）。`dbu`、`grid` 由每个实现给值，语言不读它们；它们的取值由 `BaseTech` 的初始化方法检查（见下）。

| 成员 | `BaseTech` 中的值 | 含义 |
| --- | --- | --- |
| `dbu` | `ABSTRACT` | 工艺的数据库单位，正数（`int` 或 `num`），单位 μm。设计代码经 `tech().dbu` 读取；本次输出的 `DBU` 由入口的 `dbu=` 声明，通常写 `dbu=Sky130.dbu`（第 3 章 3.1.9、第 5 章 5.6.2） |
| `grid` | `ABSTRACT` | 制造网格，正数（`int` 或 `num`），单位 μm，是 `dbu` 的正整数倍。设计代码经 `tech().grid` 读取；离网判定用的 `GRID` 由入口的 `grid=` 声明（第 3 章 3.1.9、第 18 章 18.1.3） |
| `layer_map` | 空的 `layer_map` | 工艺提供的源 GDS 层映射（第 12 章 12.4） |
| `connectivity` | `None` | 连通规则表；为 `None` 时依赖连通图的检查按第 15 章 15.1.1 处理 |
| `tool_config` | `None` | 工具名到当前挂载根内文件相对路径的字典，或 `None`：把实现类所在挂载根内的工具配置文件（例如版图查看器的显示样式）指给工具（I.2 源码注释逐字保留原稿）。语言不读这些文件，也不规定格式；只在兼容性检查时核对所绑定实现的取值形状、路径留在写下该赋值的类所在挂载根之内与文件存在（第 18 章 18.1.3、18.4.3），`BaseTech` 的初始化方法不检查它 |
| 初始化方法 `BaseTech(self)` | 检查 `dbu`、`grid` | 加载收尾时对每个继承 `BaseTech` 的实现类执行（第 3 章 3.7.5）：`dbu`、`grid` 不是正精确有理数，或 `grid / dbu` 不是整数，由 `fail(...)` 报 `E2-9`。项目为多个工艺各写一个入口时，已加载而未被绑定的实现类同样检查 |
| `render_pin(self, p)` | 缺省画法（见下） | `place(p)` 放置 pin 对象时调用的渲染方法（第 13 章 13.4.2、第 18 章 18.1.7）；覆盖时`self` 之后恰有一个必填的普通形参，或者没有必填形参但能接受一个位置实参（可选普通形参或 `*args`），且没有必填的仅关键字形参，否则报 `E18-9`（第 18 章 18.1.7） |

**`render_pin` 的缺省画法**：pin 一律由所绑定实现的 `render_pin` 渲染；实现没有覆盖时，使用 `BaseTech` 的缺省画法：`p` 有 `shape` 时把 `shape` 放到 `p.layer` 上；有 `label_pos` 时在 `p.layer` 上于 `label_pos` 处放置内容为 `p.name` 的普通文字。pin 的 `layer` 必定是普通层（第 13 章 13.4.1），因此缺省画法总能写出。这些放置是当前 cell 的普通放置，照常判网格并受同层负片裁剪（第 8 章）。

## I.4 标识、缓存与版本演进

I.4.1 **标识**：前导库的标识是 I.2 源码字节的 MD5，写成 32 位小写十六进制。Laylark 0.2 前导库的标识为 **`7095291bba5ab78d7a3f0021c7bbeb1b`**（将首两行版本注释与文件标记更新为 `Laylark 0.2` / `from __future__ import laylark_0_2`，`_EMPTY_LAYER_MAP` 与 `BaseTech` 其余字节逐字不变，UTF-8 LF 含末尾换行共 **1191 字节**；Laylark 0.1 冻结基线标识为 `5ed1f90002c14c8cc21ba981302bcc17`，更早草案依次为 `38619a76d188ad015f378dad4b8362dc`、`72803249e1eecf35877ae741850ae7fa`、`398c08dd0227aa8e9b3777577aa87dca`、`366cca3353cdd4609e4c7ced9eb43e8e`、`654ce445ced26d2c39b30ffd20603cda`）。求值报告记录本次运行所用前导库的标识（第 17 章）。实现所提供的前导库算出的标识与此不同，即不符合本附录。

I.4.2 **缓存**：前导库的内容是每个 `@cell` 的隐式输入，缓存键必须覆盖它（第 5 章 5.4.2）。缓存键使用什么哈希算法，规范不作规定。

I.4.3 **版本演进**：前导库随语言版本发布。Laylark 0.2 不兼容 0.1 且不支持跨版本混载（第 1 章 1.5 节），因此每一次 Laylark 0.2 运行均在加载任何用户模块之前无条件加载 I.2 给出的 0.2 前导库。后续语言版本只能给 `BaseTech` 增加带缺省值的具体成员：新增的属性不能是 `ABSTRACT`，新增的方法须有具体方法体。已有成员与它们的缺省值不变。因此按较早版本写成的接口与实现经版本升级后仍保持完整。

I.4.4 **相关错误**：本附录不另设错误码。类不继承 `BaseTech` 却出现在 `tech=` 中报 `E18-7`；非 `@abstract` 具体类漏实现 `ABSTRACT` 成员在加载收尾报 `E2-12`（第 3 章 3.7.5）；入口的 `tech=` 绑定了 `@abstract` 抽象类报 `E18-11`；标准成员取值不符合约定报 `E18-9`（第 18 章）；读取值为 `ABSTRACT` 的成员报 `E2-12`（第 3 章 3.7.6）。
