# 附录 H　Spectre 网表方言读取规则（规范性）

本附录是规范性附录，规定方言名 `"spectre"` 的网表适配器怎样读取网表：支持的词法、语句与各项读取规则。与附录 G 相同，条文规定可观察的读取结果，不规定解析步骤；Laylark 一侧的查询接口、按需取值、精确求值、单位换算、方言声明与入口声明见第 14 章。本附录要求报错的情形都是适配器诊断（H.11），标识与错误码由实现定义（第 20 章 20.2.1 第 4 项），在求值生成期触发时必须停止求值、不输出 GDS，在断言检查期由 `assert_param_match` 延迟触发时按第 14 章 14.3.5、14.4.1 与 H.11.1 保留原适配器诊断标识与已生成的有效 GDS、仅中止受影响检查顶层；第 14 章规定了语言错误码的情形照报该错误码（第 14 章 14.3.5）。

## H.1 范围与方言名

H.1.1 **方言名**：`"spectre"` 表示本附录规定的 Spectre 方言。入口怎样声明方言、省略声明时怎样读取，见第 14 章 14.1.4。文件中用 `simulator lang=spice` 切换到 SPICE 写法的部分，按附录 G 的 `"spice"` 读取（H.2.5）。

H.1.2 **结构性子集与跳过的语句**：适配器只读取决定电路层次、连接与器件几何参数的结构性语句（H.4.1）。下列语句属于非结构性内容，适配器跳过，不因此中断读取：`simulatorOptions` 与其他选项语句、分析语句（`tran`、`ac`、`dc`、`noise`、`sp` 及其他 Spectre 分析类型）、`save`、`saveOptions`、`ahdl_include`，以及 `montecarlo` 与 `statistics` 块。`model` 语句只登记模型名与类型（H.7.1），不求值模型体。

## H.2 词法

H.2.1 **编码与行**：按第 14 章 14.3.2 解码与编号物理行；跨续行的逻辑语句报告其首行行号。

H.2.2 **大小写**：全部区分大小写，包括关键字、子电路名、实例名、器件名、参数名、模型名、网络名、段名、函数名与数值倍率（`M` 为 $10^6$，`m` 为 $10^{-3}$）。视图中的名字保留原写法，Laylark 源码按名查询时精确匹配。

H.2.3 **注释**：引号之外的 `//` 至物理行尾是注释；去掉前导空白后以 `*` 开头的物理行也是整行注释（兼容常见 PDK 混用 `*` 注释）。注释按物理行去除，先于续行拼接。

H.2.4 **续行**：物理行去掉注释与行尾空白后以反斜杠 `\` 结尾时，去掉 `\`，下一个非注释物理行接续本逻辑语句；以 `+` 开头的物理行也接续前一条逻辑语句（兼容写法）。文件末尾的悬空 `\` 报错（H.11）。可观察的结果：

```spectre
parameters diagnostic=1M \ // 后面一行仍属同一语句
           cap_tag=1pF
```

注释去除后第一行以 `\` 结尾，`cap_tag` 与 `diagnostic` 同属一条 `parameters` 语句，二者都被定义。

H.2.5 **`simulator lang` 切换**：`simulator lang=spice` 一行使本文件从下一物理行起按附录 G 的 `"spice"` 读取（注释、续行、大小写、数值与语句），`simulator lang=spectre` 使其后按本附录读取。遇到结构性子集之外的语言（如 `simulator lang=veriloga`、`verilog`、`ams`），跳过其后各行，直到下一条 `simulator lang=spectre` 或 `simulator lang=spice`。切换只作用于所在文件：被包含文件以包含它的语句所在的语言开始读取，返回调用方文件后，调用方恢复包含前的语言。例如 Spectre 文件包含 `legacy.spi`，后者首行写 `simulator lang=spice`：返回后调用方仍按 Spectre 读取，其后的 `1M` 为 $10^6$。

H.2.6 **记号切分**：节点表可用括号包裹，也可用空白分隔。参数写作 `键=值`，`=` 两侧可有空白；未加引号的值可以是含空白的算术表达式，在括号、花括号与引号之外，空白之后紧跟“标识符、可选空白、`=`”处开始下一个参数。例如 `l = l * 1.0e6 w = w * 1.0e6 m = num_rows * num_cols` 读出 `l`、`w`、`m` 三个参数。

## H.3 数值与尾缀

H.3.1 **字面量**：文法与指数规则同附录 G G.3.1（精确有理数，指数先于倍率，`1e` 报错），倍率区分大小写：

| 倍率 | 精确值 |
| --- | --- |
| `T` | $10^{12}$ |
| `G` | $10^9$ |
| `M` | $10^6$ |
| `K`、`k` | $10^3$ |
| `%`、`c` | $1 / 100$ |
| `m` | $1 / 10^3$ |
| `u` | $1 / 10^6$ |
| `n` | $1 / 10^9$ |
| `p` | $1 / 10^{12}$ |
| `f` | $1 / 10^{15}$ |
| `a` | $1 / 10^{18}$ |

H.3.2 **单位尾缀**：倍率之后（或无倍率时数字之后）可再跟一个单位名 `F`、`H`、`V`、`A`、`s`、`m`、`Ohm`、`Hz`（区分大小写），不改变数值；其他尾缀报错。因此大写的 `1F` 是 `1`（单位法拉），小写的 `1f` 是 $1/10^{15}$；`1um` 是倍率 `u` 加单位 `m`，值为 $1/10^6$。

H.3.3 **示例**：`1M == 1000000`、`1m == 1/1000`、`1F == 1`、`1f == 1/10^15`、`1pF == 1/10^12`、`1kOhm == 1000`；`1meg`（倍率 `m` 之后跟不是单位名的 `eg`）、`1kPa`、`2q`、`1e` 报错。

## H.4 语句

H.4.1 **支持的结构性语句**：
1. **子电路定义**：`subckt <名> [(]<端口1> <端口2> …[)]` 至 `ends [名]`，以及 `inline subckt <名> [(]<端口1> …[)]` 至 `ends [名]`；端口表可用括号包裹或空白分隔，按书写次序排列，总线端口按 H.9 展开。两种定义在视图中相同。`ends` 给出的名字与当前打开的子电路不同，或文件结束时仍有未闭合的子电路，报错。
2. **参数**：`parameters <项1> <项2> …`，可写在顶层或子电路体内；每项为带默认值的 `k=expr`，或没有默认值的必选形参名 `k`（如 `parameters l w nf`、`parameters m`）。
3. **全局网络**：`global n1 n2 …`（H.10）。
4. **模型声明**：`model <名> <类型> …`，只登记模型名与类型（H.7.1）。
5. **包含与模型库**：`include "路径"`；`include "路径" section=<段名>`；库文件中的段 `section <段名>` … `endsection [段名]`（H.6）。库文件外层的 `library <名>` … `endlibrary [名]` 视为透明包裹，不改变其中各段的读取。
6. **实例行**：`<实例名> [(]<节点1> … <节点k>[)] <主名> [k1=expr1 k2=expr2 …]`。主名按第 14 章 14.3.3 归类：有可见的子电路定义（可写在实例之后）就是子电路实例，端口按 H.9 绑定；有可见的 `model` 声明就是叶器件（H.7.1）；两者都没有（含 `resistor`、`capacitor`、`vsource` 等内置原语）就是黑盒叶器件。

H.4.2 **子电路之外的实例行**：写在所有子电路定义之外的实例行不进入任何视图（第 14 章 14.2.2）；适配器检查其语句格式，不检查端口宽度与主名。

H.4.3 **拒绝的语句**：H.1.2 与 H.4.1 都没有列出的关键字语句（例如条件语句、`paramset`、函数定义）报错（H.11），因为跳过它们可能改变结构或参数值。

H.4.4 **结构约束**：同一逻辑网表内（不含未选中的段，H.6）不得重复定义同名子电路；同一子电路体内不得有同名的器件或实例，阵列展开后的元素名、以及阵列基名与其他实例名也不得重复。违者报错（H.11）。

## H.5 参数作用域、同名优先与求值

H.5.1 **作用域与同名优先**：
1. 实例行上的 `k=expr` 在调用方的作用域中求值（实例行所在子电路的参数，以及顶层 `parameters`），并取代被调子电路中同名参数的默认值。
2. 被调子电路其余参数的默认值在被调子电路自身的作用域中求值（本子电路的参数与顶层参数），不读取调用方的局部参数。
3. 同一作用域中重复声明同名参数、同一实例行重复写同名参数时，以后写者为准；实例行上写出、而被调子电路没有声明的参数保留为该实例的参数，出现在其 `.params` 中。
4. 参数可以引用写在其后的参数，书写次序不影响结果；依赖成环在读取时报 `E14-6`。
5. 在本子电路与顶层的作用域中都找不到的名字，读到时报 `E14-6`。
6. 必选形参（没有默认值的 `parameters` 项）未由实例行传入时，读取它或依赖它的值报 `E14-6`，定位到该实例；视图 `nl.subckts["S"]` 中的必选形参同样没有值（第 14 章 14.2.2）。

H.5.2 **表达式**：运算符、优先级、短路与条件规则同附录 G G.5.4；表达式可不加引号书写，含空白时按 H.2.6 切分。

H.5.3 **内建函数**：函数名区分大小写，以小写书写。可用的函数为 `abs`、`min`、`max`、`int`、`floor`、`ceil`、`sgn`；`sqrt`、`pow`、`exp`、`log`（自然对数）、`log10`、`sin`、`cos`、`tan`、`atan`；统计函数 `agauss`、`gauss`、`aunif`、`unif`。各函数的语义、精确性与报错同附录 G G.5.5 中的同名函数；其他函数读到时报 `E14-6`。

## H.6 模型库与选段

H.6.1 **普通包含**：`include "路径"`（不带 `section=`）只接受不含任何命名段的文件，在包含处按顺序展开整份文件。目标文件只要含有 `section <段名>` … `endsection` 块，即使另有段外语句，也报错。

H.6.2 **显式选段**：`include "路径" section=<段名>` 只展开目标文件中 `section <段名>` … `endsection [段名]` 块内的语句；同一文件中其他段与段外语句都不展开，其中的参数与子电路不可见，未选中段里的同名子电路也不参与重名检查（H.4.4）。主网表文件本身是库文件时，由入口网表配置的 `"section"` 选段（第 14 章 14.6.1），规则与附录 G G.6.4 相同。

H.6.3 **选段错误**：所选段不存在、同一库文件中重复定义同名段、`section` 块未闭合或 `endsection` 段名不符，以及按 `(规范路径, 段名或无段)` 形成的包含环，均报错（H.11）。被包含文件不存在、路径越界或在多个搜索根下重复命中报 `E14-1`（第 14 章 14.6.1）。相对路径先相对包含它的文件所在目录解析：`a.scs` 包含 `sub/b.scs`，`sub/b.scs` 中写 `include "c.scs"` 时先找 `sub/c.scs`。

H.6.4 **示例**：普通文件 `common.scs` 只含 `parameters W0=2u`，`include "common.scs"` 合法。库文件 `corners.scs` 含段外的 `parameters outside=7u`、`section TT`（定义 `subckt cap_unit` 与 `parameters unit_width=2u`）与 `section FF`（同名 `subckt cap_unit`，`unit_width=3u`）：`include "corners.scs" section=TT` 只展开 `TT`，不因 `FF` 中的同名子电路报错，`nl.params.get("outside")` 为 `None`；`include "corners.scs"`、`include "corners.scs" section=SS`、库内两个 `section TT`、以及 `a.scs -> b.scs -> a.scs` 的包含环都报错。

## H.7 器件种类、端子角色与已知几何参数

H.7.1 **按模型声明归类**：实例的主名是可见的 `model` 名时，该实例是叶器件，种类按 `model` 语句的模型类型（Spectre 的主名）确定，按本附录的大小写规则精确匹配：以 `bsim`、`psp`、`hisim` 开头的类型与 `mos1`、`mos2`、`mos3`、`ekv` 为 `"mos"`；`resistor` 为 `"res"`；`capacitor` 为 `"cap"`；`inductor` 为 `"ind"`；`diode` 为 `"diode"`；`bjt`、`vbic` 为 `"bjt"`；其他类型为 `"other"`。`.model` 为模型名，`.port_nets` 为节点表的次序。`"mos"` 叶器件恰有四个节点时 `.terminals` 为 `{"d": …, "g": …, "s": …, "b": …}`（按 d、g、s、b 的位置对应），其余情形为 `None`。

H.7.2 **内置原语与黑盒**：既不是子电路也不是 `model` 名的主名（含 Spectre 内置原语名）按第 14 章 14.3.3 作黑盒：`device_kind == "other"`，`.terminals` 为 `None`，参数保留求值后的数值。0.2 不为内置原语名规定器件种类。

H.7.3 **有效尺度**：已知几何参数按米与平方米书写，尺度 $S = 1$。本附录不支持改变尺度的仿真器选项；被跳过的选项语句（H.1.2）中出现 `scale` 或 `scalem` 时报错，避免静默得到错误尺寸。

H.7.4 **已知几何参数与换算**：已知几何参数表、换算方法及向 Laylark 暴露的运行时数值类型（`.params` 统一返回 `"num"`，`.count` 返回 `"int"`，`.indices` 返回 `tuple[int, ...]`）同附录 G G.7.5（$S = 1$）。例：`M0 (d g s b) nch w=2u l=180n` 在 `model nch bsim4` 可见时，`params["w"] == 2`、`params["l"] == 9/50`。

## H.8 倍率键与 `.count`

H.8.1 **倍率键与 `.count`**：倍率键只有 `m`（Spectre 的实例倍率参数）；`mult`、`multi` 是普通参数，PDK 子电路常把它们下传为内部实例的 `m`，若也算作倍率键会重复计数。`.count` 的算法同附录 G G.8.2–G.8.4：各键因子之积，实例行写出的值优先，其次为被调子电路同名参数的值，没有任何因子时为 `1`；因子须为正整数。

H.8.2 **必选 `m` 形参**：子电路用 `parameters m` 声明了没有默认值的必选形参 `m`，而实例行没有传入时，读取该实例的 `.count` 或 `.params["m"]` 报 `E14-6`，不退回 `1`：

```spectre
subckt U (a)
    parameters m
ends U
subckt T (a)
    X0 (a) U
ends T
```

取 `t = nl.subckts["T"]`，读取 `t.instances["X0"].count` 或 `t.instances["X0"].params["m"]` 都定位到 `X0` 报 `E14-6`。删去 `parameters m` 后，`t.instances["X0"].count == 1`，`"m" not in t.instances["X0"].params`。

## H.9 总线与阵列

H.9.1 **写法**：总线 `net<a:b>`、`net<a:b:step>`、逗号拼接与阵列实例名 `基名<a:b>` 的展开规则同附录 G G.9.1–G.9.2（本附录没有 `*.BUSDELIMITER`），端口分配同 G.9.3。节点表可用括号包裹。

H.9.2 **示例**：`cap_unit` 有两个标量端口：

```spectre
subckt cap_unit (d b)
    C0 (d b) cmock c=1p m=3
ends cap_unit
subckt sampler (out<0:3> vss)
    Xbank<3:0> (out<0:3> vss) cap_unit
ends sampler
```

`Xbank<3:0>` 的元素按声明次序为编号 3、2、1、0；第一列按声明次序配对，`Xbank<3>` 接 `out<0>`，`Xbank<0>` 接 `out<3>`；四个元素共用 `vss`。若写成 `Xbank<3:0> (out<1:0> vss) cap_unit`，两根线既不能分给四个元素，也不等于端口宽 1，报宽度错误。

## H.10 全局网络

`global n1 n2 …` 声明全局网络；节点 `0` 是地，恒为全局网络。端口名与全局网络同名时的处理同附录 G G.10.2。

## H.11 必须报错的情形

H.11.1 **适配器诊断**：下列情形是适配器诊断，要求同附录 G G.11.1（标识与错误码由实现定义；求值生成期触发时停止求值、不输出 GDS；给出文件、物理行，适用时给出实例路径与参数名；读取开始即可判定的情形（第 1–6 项）使该文件无法按本方言读取，第 14 章 14.1.4；只在读取某个值时才能判定的情形（第 7 项）在该值被读取或被依赖时报错——若仅在断言检查期含离线检查由 `assert_param_match` 首次触发，同样按第 14 章 14.3.5、14.4.1 与第 17 章 17.3.1 第 3 项保留该原始适配器诊断标识与已生成的有效 GDS，仅中止受影响检查顶层，进程退出码为 `1`）。
1. **词法**：非有效 UTF-8；文件末尾悬空的 `\`；指数缺少数字；H.3.2 以外的尾缀；引号或括号未闭合。
2. **语句**：`subckt` 未闭合或 `ends` 名字不符；结构性语句格式不合法；被拒绝的语句（H.4.3）。
3. **包含与选段**：普通 `include` 含命名段的文件；所选段不存在；同一库文件重复定义同名段；`section` 块未闭合或 `endsection` 段名不符；包含环；入口 `section` 键与主文件不符（H.6）。
4. **重名**：重复定义同名子电路；同一子电路体内器件或实例重名，含阵列展开后与阵列基名冲突（H.4.4）。
5. **总线与端口宽度**：同附录 G G.11.1 第 5 项（H.9）。
6. **尺度**：跳过的选项语句中出现 `scale` 或 `scalem`（H.7.3）。
7. **倍率**：读取 `.count` 时某倍率因子不是正整数（H.8.1）。

H.11.2 **报语言错误码的情形**：同附录 G G.11.2。

## H.12 示例

H.12.1 **阵列、倍率与选段**：自写网表，入口声明 `{"path": "sampler.scs", "format": "spectre"}`：

```spectre
// sampler.scs (self-written example)
simulator lang=spectre
include "corners.scs" section=TT
subckt sampler (out<0:3> vss)
    Xbank<3:0> (out<0:3> vss) cap_unit m=4
ends sampler
```

```spectre
// corners.scs (self-written example)
parameters outside=7u
section TT
    parameters unit_width=2u
    model cmock capacitor
    subckt cap_unit (d b)
        parameters w=unit_width
        C0 (d b) cmock c=1p w=w m=3
    ends cap_unit
endsection TT
section FF
    parameters unit_width=3u
    model cmock capacitor
    subckt cap_unit (d b)
        parameters w=unit_width
        C0 (d b) cmock c=1p w=w m=3
    ends cap_unit
endsection FF
```

取 `top = netlist("sch").subckts["sampler"]`、`group = top.instances["Xbank"]`：
- `group.indices == (3, 2, 1, 0)`，`len(group) == 4`；`group[3]` 是 `Xbank<3>`，接 `out<0>` 与 `vss`；`top.instances["Xbank<3>"]` 报 `E14-5`，`group[4]` 报 `E14-5`。
- `elem = group[3]`：`elem.count == 4`；`elem.params["w"] == 2/1000000`（子电路参数保留源单位，第 14 章 14.5.2）。
- `c0 = elem.devices["C0"]`：`c0.device_kind == "cap"`（`model cmock capacitor` 可见），`c0.params["w"] == 2`（已知几何参数换算为 μm），`c0.params["c"] == 1/10^12`，`c0.count == 3`。整路电容片数 `elem.count * c0.count == 12` 由调用方自行计算。
- 只读 `TT` 段：`netlist("sch").params["unit_width"] == 2/1000000`，段外的 `netlist("sch").params.get("outside")` 为 `None`；改选 `section=FF` 后 `c0.params["w"] == 3`。

H.12.2 **方言切换与续行**：

```spectre
simulator lang=spectre
include "legacy.spi"
parameters diagnostic=1M \ // 后面一行仍属同一语句
           cap_tag=1p
```

```spice
simulator lang=spice
.param a=1 ; 注释只到物理行尾
+ b=2
```

`legacy.spi` 按附录 G 去注释、拼续行，定义 `a` 与 `b`；返回调用方后恢复 Spectre，`nl.params["b"] == 2`、`nl.params["cap_tag"] == 1/10^12`、`nl.params["diagnostic"] == 1000000`。
