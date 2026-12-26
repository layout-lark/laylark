# 第 15 章　连通规则

本章规定 Laylark 检查器从最终版图几何导出电气连通块的机制：连通规则表的构造与由工艺实现类交付的方式、层运算与阻断表达、同层成块与通孔连接声明的精确语义、由检查顶层整体外框派生的隐式衬底查询、网络声明与引脚参与连通的方式，以及看不透内容对连通块判定的影响边界。工艺接口与工艺实现的约定见第 18 章。

## 15.1 连通规则的定位与书写形式

15.1.1 **连通由工艺实现交付的规则导出**：输出 GDS 仅记录物理图形，不含电气连接信息；哪些层导电、哪些区域被阻断、哪些通孔连接哪些导体，全部由所绑定工艺实现交付的**连通规则表**定义（第 18 章 18.1.3）。Laylark 语言标准只规定连通规则的构造机制、层运算与连接语义，不内置任何特定工艺的层栈。标准成员 `connectivity` 的缺省值 `None` 由 `BaseTech` 给出（附录 I）；所绑定实现未覆盖它或取值为 `None`（`tech().connectivity` 为 `None`）时，求值本身照常成功，检查阶段凡依赖连通图的检查一律报“未检查”（第 16 章 16.4.2）。

15.1.2 **连通规则的书写形式与交付方式**：基于“不自造记号、少改语法”与“PDK 也只是普通模块”的设计约束，Laylark 0.2 不为连通规则增设独立语法块或外部专用文件格式。工艺作者在实现模块中通过下列纯值构造内置函数构造不可变的**连通规则表**值（`type()` 为 `"connectivity"`，第 2 章 2.1.3），并通过实现类的标准成员 `connectivity` 交付（第 18 章 18.1.3）。构造出的规则表是静态有向无环规则图，随实现类在加载收尾时冻结（第 3 章 3.7.5）；检查器直接求值该规则图，绝不执行任何源码代码：

```python
connectivity(
    conductors=[...],   # 非空 list[Layer | DerivedLayer]（无重复等价导体），参与电气连通的全部导体层
    derive=[...],       # 可选 list[DerivedLayer]，按无环顺序声明的具名派生层列表
    connect=[...],      # 可选 list[ConnectRule]，通孔连接声明列表
    *,
    stop={...},         # 可选 dict[Conductor, Blocker | list[Blocker]]，表级导体阻断切口
    pin_map={...},      # 可选 dict[Layer, Conductor | list[Conductor]]，显式引脚/标记层映射
)
```

其中：

- `derive_layer(name, expr)`、`connect(via, joins, to, *, stop=None, within=None)` 与 `connectivity(conductors, derive=None, connect=None, *, stop=None, pin_map=None)` 均为**纯值构造调用**（无隐式全局累加副作用；模块内可以自由构造多个候选表或测试表），可以在模块加载阶段调用；
- **交付与读取**：最终生效的连通规则表只经所绑定实现类的 `connectivity` 属性交付（实现未覆盖时为 `BaseTech` 的缺省值 `None`）；检查器绝不从模块顶层绑定中猜测变量名。电气断言与 Laylark 版图查看器都经 `tech().connectivity` 使用同一张表，例如查看器可以从选中的 M1 沿与之搭接的 V12 追踪并高亮相连的 M2。宜在模块顶层先构造规则表，再在实现类体中写 `connectivity = _CONN`（第 18 章 18.1.3 注）；
- `derive_layer(name, expr)` 构造一个具名派生层引用（`name` 为非空 `string`，在规则表内唯一），`expr` 为由原始层值（普通层或 `L <= -1` 非输出特殊层）、已声明派生层引用以及 15.4 芯片范围查询 `chip_bounds()` 经 15.2.1 五种层运算构造器（`layer_and`/`layer_or`/`layer_not`/`layer_grow`/`layer_shrink`，以及在至少一方为派生层表达式或 `chip_bounds()` 时等价可用的 `&`/`|`/`-`/`.grow(d)`/`.shrink(d)` 简写；普通裸 `layer` 值不重载算术/位运算符，保持第 7 章不变）组合而成的纯表达式树；
- `connect(via, joins, to, *, stop=None, within=None)` 构造一条可带单规则窗口 `within` 与阻断层 `stop` 的通孔连接声明（15.3.3）；
- `stop`（表级导体阻断，仅限关键字实参，缺省 `None`）：非 `None` 时为字典 `{conductor: blocker_or_list}`——每个键必须是已列入本表 `conductors` 的导体层（普通/特殊 `Layer` 或具名 `DerivedLayer`，具名派生层在一般 `dict`/`set` 中的结构哈希规则见 15.2.3），每个值必须是单个阻断层引用（普通/特殊 `Layer`，非负片；或已列入本表 `derive` 的具名 `DerivedLayer`）或由这类阻断层引用组成的非空 `list`（15.2.2）；
- `pin_map`（显式引脚层映射，仅限关键字实参，缺省 `None`）：非 `None` 时为字典 `{pin_layer: conductor_or_list}`——每个键必须是普通或特殊 `Layer`（非负片、非 `DerivedLayer`），每个值必须是已列入本表 `conductors` 的单个导体层或非空导体层 `list`（15.5.2）；
- 构造 `connectivity(...)` 时立即执行静态合法性检查：派生层重名或引用未声明/成环/同名异定义派生层、引用负片层、`conductors` 为空/含非法项/含重复等价导体、表级 `stop` 或 `pin_map` 键值不符合上述约束，或 `connect(...)` 引用不在 `conductors` 中的导体层或非法的 `via`/`stop`/`within`，均在构造期报基本错误（`E15-1`/`E15-2`）。

15.1.3 **按底层 GDS 编号读取逻辑运行时层视图**：连通规则引用的全部原始层均按底层 `(L, D)` 编号（第 7 章 7.3.2）从选定检查顶层展开后的最终版图逻辑运行时层视图（第 9 章 9.1.3，含工艺实现以 `layer(L, D)` 分配的全部 `L <= -1` 非输出特殊层，不含负片层）读取几何：

- 互为别名的两个层名指向同一份底层编号几何；
- 与第 9 章 9.1.5 及第 12 章 12.7.1 一致，文字（`Text`/`text_rec`）、透传 `BOX`（`box_rec`）、`NODE`（`node_rec`）、零面积图形及第 6 章 6.2.5 类别 P3/P4 退化路径不向任何连通层贡献面积；
- 位于非导体且未被任何派生层或 `connect` 通孔层引用的层上的图形（包括其上的看不透图形）完全不参与连通计算。

## 15.2 层运算与阻断表达

15.2.1 **五种规范层运算**：连通规则的派生层表达式树仅支持下列五种精确二维正则闭集运算（全部严格沿用第 6 章 6.4 节定义，在检查顶层 $T$ 坐标系下的最终版图上按精确有理几何求值，结果恒为正则闭集）：

| 运算 | 标准构造器写法 | 表达式简写（至少一方为派生表达式时） | 数学定义（正则化闭集） |
| --- | --- | --- | --- |
| 与（交） | `layer_and(A, B)` | `A & B` | $\operatorname{reg}(A \cap B)$ |
| 或（并） | `layer_or(A, B)` | `A \| B` | $\operatorname{reg}(A \cup B)$ |
| 差 | `layer_not(A, B)` | `A - B` | $\operatorname{reg}(A \setminus B)$ |
| 矩形扩 | `layer_grow(A, dx, dy=None)` | `A.grow(dx, dy=None)` | $\operatorname{reg}(A \oplus ([-dx, dx] \times [-dy, dy]))$（`dx, dy >= 0`，`dy` 省略时等于 `dx`，第 6 章 6.4.5） |
| 矩形缩 | `layer_shrink(A, dx, dy=None)` | `A.shrink(dx, dy=None)` | $\operatorname{reg}(\mathbb{R}^2 \setminus ((\mathbb{R}^2 \setminus A) \oplus ([-dx, dx] \times [-dy, dy])))$（`dx, dy >= 0`，`dy` 省略时等于 `dx`） |

`dx`、`dy` 必须为非负精确有理数（为负或非数值在规则构造期报 `E15-1`），语义与第 6 章 6.4.5 的 `grow`、`shrink` 一致。派生层按声明顺序求值，严格无环；派生层本身是检查器内部概念，不写进输出 GDS。

15.2.2 **阻断、窗口与开关结构的直接声明（`stop` 与 `within`）**：栅极阻断扩散、电阻标记阻断多晶硅或金属、MIM 电容标记内外分流通孔等典型工艺连通阻断，除可用 15.2.1 `derive_layer` 表达外，可直接由 `connectivity(..., stop=...)`（表级导体阻断切口，在 15.3.2 切分导体块前将导体 $C$ 裁剪为有效导体 $C_{\text{eff}} = C \setminus \bigcup_{B \in \text{stop}[C]} B$）与 `connect(..., stop=..., within=...)`（单条通孔规则级窗口与阻断裁剪，见 15.3.3）直接声明，无需为阻断单独手写派生层，并使空间索引在 `stop` 切口处局部截断。

15.2.3 **派生层值的结构相等与具名派生层在一般 `dict`/`set` 中的可哈希性**：

1. **不可变结构键与 `==` 判等**：每个 `DerivedLayer` 值（具名与匿名）自构造起不可变且无环，按其表达式 DAG 的规范结构键判等（原始 `Layer` 叶按底层 `(L, D)` 比较，故层别名相等；`chip_bounds()` 恒相等；二元 `and`/`or`/`not` 按算符及左右操作数顺序结构相等；`grow`/`shrink` 按算符、操作数及约分有理数距离对 `(dx, dy)` 数学值相等，故 `1` 与 `1.0` 相等；具名 `derive_layer(name, expr)` 要求 `name` 字符串与 `expr` 结构键同时相等）。`ConnectRule` 亦按结构键判等；`Connectivity` 不透明不可比较（`E2-5`）。
2. **仅具名 `DerivedLayer` 可作 `dict` 键与 `set` 元素**：由 `derive_layer(name, expr)` 构造的**具名 `DerivedLayer`**（及仅含可哈希元素的元组）在一般 `dict`、`set` 中可哈希（不按 `stop=` 语境特判字典求值），其内部哈希由节点构造时自底向上 $O(1)$ 计算并缓存的规范结构摘要给出（对含 $|V|$ 个节点的共享菱形 DAG 总成本 $O(|V|)$，满足 2.5.6 同值同哈希，绝不仅按 `name` 字符串哈希以免合并同名异定义派生层）；未经 `derive_layer` 命名的**匿名 `DerivedLayer` 表达式**（如 `M1 & M2`、`POLY - RES`、`chip_bounds()`）、`ConnectRule` 与 `Connectivity` 仍无条件不可哈希（作 `dict` 键或 `set` 元素报 `E2-5`）。内置函数 `hash(x)` 仍仅接受 `string`/`bytes`（对具名派生层调用报 `E2-2`）；一切 `DerivedLayer` 与 `ConnectRule` 禁止作为 `@cell` 实参传入（报 `E5-1`）。

示例：采用虚构层号演示典型 CMOS 连通规则（含 `stop` 阻断多晶硅电阻、`connect(..., stop=..., within=...)` 无派生层区分 MIM 电容内外通孔、`pin_map` 映射衬底体端引脚层以及 15.4 隐式衬底；所有层号与尺寸均系虚构）：

```python
# 文件：mock180/impl.lyk（虚构工艺实现模块，节选）
from __future__ import laylark_0_2

load("@cmos/iface.lyk", "StdCmos")

NWELL    = layer(10, 0)
DIFF     = layer(11, 0)
POLY     = layer(12, 0)
RES_MARK = layer(12, 5)
CONT     = layer(13, 0)
PTAP     = layer(14, 0)   # 虚构 p 型衬底 tap 标记层
NTAP     = layer(14, 1)   # 虚构 n 阱 tap 标记层
PSUB_PIN = layer(14, 2)   # 虚构衬底体端引脚层
M1       = layer(20, 0)
V1       = layer(21, 0)
M2       = layer(22, 0)
V2       = layer(23, 0)
M3       = layer(24, 0)
MIM_CAP  = layer(25, 0)

def _build_connectivity():
    tap_mark = derive_layer("tap_mark", layer_or(PTAP, NTAP))
    sd_sig   = derive_layer("sd_sig",   layer_not(DIFF, POLY) - tap_mark)
    psub     = derive_layer("psub",     chip_bounds() - NWELL)

    return connectivity(
        derive=[tap_mark, sd_sig, psub],
        conductors=[psub, NWELL, sd_sig, POLY, M1, M2, M3, MIM_CAP],
        stop={POLY: RES_MARK},
        pin_map={PSUB_PIN: psub},
        connect=[
            connect(via=CONT, joins=[sd_sig, POLY], to=M1, stop=tap_mark),
            connect(via=CONT, joins=[NWELL],        to=M1, within=NTAP),
            connect(via=CONT, joins=[psub],         to=M1, within=PTAP),
            connect(via=V1,   joins=[M1],           to=M2),
            connect(via=V2,   joins=[M2],           to=M3, stop=MIM_CAP),
            connect(via=V2,   joins=[MIM_CAP],      to=M3, within=MIM_CAP),
        ],
    )

_CONN = _build_connectivity()

class Mock180(StdCmos):
    connectivity = _CONN
```

注（接触孔隔离验证）：在 `NWELL` 外任取两个分立的普通信号源漏扩散区（未加 `PTAP`/`NTAP` 标记），各自放 `CONT` 与独立 `M1`：两个接触孔仅落入 `cont_sig` 而不落入 `cont_ptap`，仅分别连通各自的 `sd_sig` 与 `M1`，绝不经 `psub` 互相短接；另在 `NWELL` 外放一处带 `PTAP` 标记、`CONT` 与 `M1` 的衬底 tap 时，该接触孔落入 `cont_ptap`，将对应 `M1` 正确接入 `psub`。器件的体端 pin 落在哪个导体上、因而与哪个阱或衬底连通，由 PDK 的生成器与这张表共同决定（第 18 章 18.1.6）。

## 15.3 连通块定义与连接声明

15.3.1 **整张最终版图作用域**：电气连通块定义在**选定检查顶层 $T$ 展开后的整张最终版图 $F$** 上（第 0 章 0.6.19），绝不限于单个子结构内部或局部查询窗口。上层放置的金属、多晶硅或通孔可以桥接或隔离下层结构内部的导体，从而改变连通块划分。

15.3.2 **同层有效导体块（表级 `stop` 先裁剪，共边相连，角接不算）**：对于 `conductors` 中的每一导体层 $C$，先在 $F$ 上求得其层几何 $R_C^0$（排除 15.5.3 的看不透内容后），若表级 `stop` 含键 $C$，先扣除阻断层并集得该导体的**有效导体区域** $R_C = \operatorname{reg}(R_C^0 \setminus \bigcup_{B \in \text{stop}[C]} R_B)$（区间下界 $C_{\text{eff}}^{\downarrow} = C^{\downarrow} \setminus \bigcup B^{\uparrow}$，上界 $C_{\text{eff}}^{\uparrow} = C^{\uparrow} \setminus \bigcup B^{\downarrow}$；未配置 `stop[C]` 时 $R_C = R_C^0$），再按第 6 章 6.3.3 拆分为**几何连通块**（内部开集的连通分量之闭包）：

- 同层上内部相交或共正长度边的两块图形合并为**同一单层导体块**；
- 仅在孤立角点处相接（内部不交、无公共正长度边段）的两块图形属于**不同的单层导体块**（不因角接导通，第 6 章 6.3.4“点接触”）。用 KLayout 交叉检查连通结果时须打开 `min_coherence`（第 6 章 6.3.4 注）。

15.3.3 **通孔连接声明的精确条件（单条规则先裁剪 `within`/`stop` 再拆块，`to` 一侧必须内部相交）**：对于 `connect(via=V, joins=[A_1, ..., A_k], to=B, *, stop=None, within=None)`：

- `V` 必须为原始层（普通层或 `L <= -1` 特殊层）或具名派生层（不可为负片层或匿名派生表达式）；`joins` 为非空导体层列表（允许单层简写 `joins=A`，等价于 `[A]`），`to` 为单个导体层，且 `joins` 中全部元素与 `to` 均必须已列于所属 `connectivity` 的 `conductors` 中；可选仅关键字参数 `stop` 与 `within` 非 `None` 时各自为单个层引用（普通/特殊 `Layer` 或已列入所属 `connectivity` `derive` 的具名 `DerivedLayer`）或由这类层引用组成的**非空 `list`**（违反任一项在构造 `connect` 或 `connectivity` 时报 `E15-2`）；
- **逐条规则先裁剪再拆块**：对本条连接声明 $e$，令窗口区 $W = \bigcup_{a \in \text{within}} R_a$（`within is None` 时取全平面）、阻断区 $S = \bigcup_{b \in \text{stop}} R_b$（`stop is None` 时取 $\varnothing$），先求出本规则专属的有效通孔区域 $V_e = \operatorname{reg}((R_V \cap W) \setminus S)$（区间下界 $V_e^{\downarrow} = (V^{\downarrow} \cap W^{\downarrow}) \setminus S^{\uparrow}$，上界 $V_e^{\uparrow} = (V^{\uparrow} \cap W^{\uparrow}) \setminus S^{\downarrow}$），**再将 $V_e$ 按第 6 章 6.3.3 拆分为几何连通块**（使横跨 `within` 边界或被 `stop` 切开的通孔条按本规则分成独立子块，互不跨规则串接）；
- 对本规则有效通孔区域 $V_e$ 的**每一块几何连通块 $v$**，分别收集：
  - $T(v) = \{ b \mid b \text{ 为层 } B \text{ 的单层导体块，且 } v.\text{intersects}(b) \}$（即与 `to` 一侧**内部相交**的导体块集合，仅共边或共点不算）；
  - $J(v) = \{ a \mid a \text{ 为某层 } A_i \in \text{joins} \text{ 的单层导体块，且 } v.\text{intersects}(a) \}$（即与 `joins` 一侧**内部相交**的导体块集合）；
- **连接判定**：当且仅当 $T(v) \neq \emptyset$（即 $v$ 与 `to` 一侧的至少一块导体内部相交）时，将 $T(v) \cup J(v)$ 中的全部单层导体块互连合并为同一等价类；**若 $T(v) = \emptyset$（通孔块未与 `to` 一侧导体内部相交），即使 $|J(v)| \ge 2$（该通孔块同时内部相交于多个 `joins` 一侧导体块），亦绝不将 $J(v)$ 中的任何块相连**。

示例（`joins` 一侧为空而 `to` 一侧多块由通孔桥接）：设 `connect(via=V, joins=M1, to=M2)`，`M1` 层已声明且为空，`M2` 上同网两岛为 `[0, 2]×[0, 2]` 与 `[4, 6]×[0, 2]`，通孔块 $v$ 为 `[1, 5]×[0, 1]`（与两块 `M2` 分别有面积 1 的内部相交）。此时 $J(v) = \emptyset$，但 $T(v)$ 含两块 `M2`（$T(v) \neq \emptyset$），按本条合并 $T(v) \cup J(v)$ 为同一电气连通块，`assert_connected` 判定为 **`satisfied`**。

15.3.4 **跨层电气连通块**：以全部导体层的所有单层导体块为节点集，对全部 `connect(...)` 声明按 15.3.3 产生的所有无向连边求传递闭包，所得每个等价类 $K$ 称为最终版图 $F$ 上的一个**电气连通块（electrical connected component）**。一个电气连通块 $K$ 携带一组 `(导体层, 单层导体块区域)` 对；跨层二维合并几何为 $\bigcup_{(C, r) \in K} r$。

15.3.5 **非输出特殊层参与连通**：工艺实现以 `layer(L, D)` 分配的导电非输出特殊层（第 7 章 7.1.4，例如 `(-2, 0)`）列入 `conductors` 并经 `connect` 连到对应阱层或 15.4 隐式衬底后，检查器按逻辑运行时层视图将其照常纳入 15.3.2–15.3.4 的单层成块与跨层合并；此类特殊层不写进输出 GDS，但使落在其上的网络声明或引脚进入目标阱或衬底的电气连通块。是否为体端使用这类专用层由 PDK 决定，语言不要求专用的体端层（第 18 章 18.1.6）。

## 15.4 隐式衬底与检查器侧芯片范围查询

15.4.1 **检查器侧芯片范围查询 `chip_bounds()`**：针对没有手画掩膜层的全局衬底（如单阱 CMOS 工艺的 p 型衬底），Laylark 在连通规则派生层表达式中提供零参查询 `chip_bounds()`。在检查阶段，对于选定检查顶层 $T$，`chip_bounds()` 求值为**检查顶层 $T$ 的整体外框**（按第 8 章 8.5 节计算的外接矩形 `Box` 转为精确 `Region`）：

- 若 $T$ 的整体外框非空，则 `chip_bounds()` 等于该外框矩形区域；
- 若 $T$ 的整体外框为空（`None`），则 `chip_bounds()` 等于空区域 `∅`；
- 若 $T$ 未通过 `set_bbox(box)` 声明显式外框且包含第 8 章 8.5.3 的不可计算外框元素（从而无法确定整体外框），则**仅**直接或间接依赖 `chip_bounds()` 的派生层（例如 `psub`）及其相连的通孔/连通判定不可求值，涉及这些派生层的断言与端口按第 16 章 16.4.2 与第 13 章 13.5.3 报**“未检查”/“未能判定”**并附诊断；**与 `chip_bounds()` 无关的独立导体层及其端口、断言（如纯金属层 `M1`/`M2` 端口与连通）仍照常求值判定，不得一并连坐降级**。

15.4.2 **隐式衬底的派生与体端连接**：工艺实现可使用 `chip_bounds()` 派生隐式衬底导体并纳入 `conductors`，例如 `psub = derive_layer("psub", chip_bounds() - NWELL)`（或在深 n 阱工艺中写作 `chip_bounds() - layer_or(NWELL, DNWELL)`），随后通过 `connect(...)` 将衬底 tap 专用接触孔（以及 PDK 选用的体端导体）连接到 `psub`。位于同一衬底连通块上的各实例体端 pin（第 18 章 18.1.6）即可相互追踪：当它们与衬底 tap 共享同一衬底网络（如 `"vss"`）时，在 `psub` 连通块上自然连通；若误将两个不同网络接到同一 `psub` 连通块，相应的连通断言可以检出。

15.4.3 **严格的 cell 封闭边界**：`chip_bounds()` **严格属于检查器一侧的连通规则查询**，仅可用于构造 15.1.2 连通规则中的派生层表达式，绝不向任何 `@cell` 求值期代码暴露芯片整体尺寸。在 `@cell` 或普通函数求值过程中尝试将 `chip_bounds()` 当作普通几何值求值、放置、回读或查询外框，一律报基本错误（`E15-3`），严格维持第 5 章 5.2 节的 cell 封闭性。

## 15.5 电气声明、引脚与看不透内容

15.5.1 **网络声明向电气连通块的附着**：设最终版图中一条经放置路径变换与换名后的网络声明关联几何区域 $G$（顶层坐标，已反映本 cell 负片裁剪结果）与原始层 $L$（底层 `(L, D)` 编号）。定义每个导体层 $C \in \text{conductors}$ 的**正源原始层集合** $\operatorname{pos\_src}(C)$：

- 若 $C$ 是原始层，则 $\operatorname{pos\_src}(C) = \{C\}$；
- 若 $C$ 是派生层：`pos_src(A & B) = pos_src(A) ∪ pos_src(B)`，`pos_src(A | B) = pos_src(A) ∪ pos_src(B)`，`pos_src(A - B) = pos_src(A)`（减数 `B` 不构成正源，例如 `sd = diff - poly` 仅从 `diff` 继承声明，不从 `poly` 继承），`pos_src(A.grow(d)) = pos_src(A.shrink(d)) = pos_src(A)`，`pos_src(chip_bounds()) = ∅`。

该网络声明在确定图 $G_{\text{known}}$（及乐观图 $G_{\text{opt}}$）中附着到所有满足下列条件的电气连通块 $K$：$K$ 中包含某个导体层 $C \in \text{conductors}$ 的单层有效导体块 $r$，使得 $L \in \operatorname{pos\_src}(C)$ 且 `G.intersects(r)`（内部面积相交；普通 `place(..., net=...)` 不受 `pin_map` 影响）。**声明附着只记录“某网络名归属于某连通块”，附着关系本身绝不向连通图增加任何导通边**（若一条面积声明同时跨越两块互不连通的导体块，两块仍保持独立，分别带上该网络名，由 `assert_connected` 检出跨岛）。若 $G$ 在 $G_{\text{known}}$ 中与任何这样的导体块均不内部相交，则该网络声明处于**悬空状态**（其是否属于确定悬空或受不确定区 $\Delta$ 影响而报 `unchecked`，由连通类断言判定，见第 16 章 16.4.4 第 1 项与附录 B B.3.2）。

15.5.2 **引脚（面积 `pin` 与纯点 `pin`）向连通图的规范性附着、`pin_map` 优先级及端口覆盖草案**：

1. **引脚参与连通图的规范性附着规则**：对经 `place(p)` 登记并变换至检查顶层 $T$ 坐标系的每个 `pin` 实例（声明层为 $L_p$，有效顶层网络名为 $N$）：
   - **目标导体层集合 $\mathcal{C}_{\text{pin}}(L_p)$（显式 `pin_map` 优先）**：若 `connectivity` 表的 `pin_map` 含键 $L_p$，则 $\mathcal{C}_{\text{pin}}(L_p)$ **仅**取 `pin_map[L_p]` 列出的导体层（不再回退 `pos_src`）；仅当 $L_p$ 不在 `pin_map` 中时，回退取 $\{C \in \text{conductors} \mid L_p \in \operatorname{pos\_src}(C)\}$；
   - **面积 `pin`（`p.shape is not None`，变换后区域为 $S$）**：在 $G_{\text{known}}$（及 $G_{\text{opt}}$）中附着到所有包含导体层 $C \in \mathcal{C}_{\text{pin}}(L_p)$ 的有效导体块 $r$ 且满足面积相交 `S.intersects(r)` 的连通块 $K$（与 `p.label_pos` 无关）；
   - **纯点 `pin`（`p.shape is None`，注册点为 $p_{\text{reg}}$）**：在**非透传正交路径**（或仅正交旋转/镜像加有理放大的透明透传路径，15.5.3）下，$p_{\text{reg}}$ 精确换算为顶层有理点，在 $G_{\text{known}}$ 与 $G_{\text{opt}}$ 中同时附着到所有包含导体层 $C \in \mathcal{C}_{\text{pin}}(L_p)$ 的有效导体块 $r$ 且满足**闭集点包含 `r.contains_point(p_reg)`**（含内部、边界边与角点）的连通块 $K$；当该纯点 `pin` 处于**有效变换含非 90° 整数倍旋转角的非正交透传引用**之下时（15.5.3、第 16 章 16.4.3–16.4.4(1)），按路径级透传规则**不进入确定连通图 $G_{\text{known}}$**（即使局部 `label_pos` 恰取 `(0, 0)` 使变换点坐标为有理数亦不进入 $G_{\text{known}}$），而在乐观连通图 $G_{\text{opt}}$ 中取包裹实变换点 $T_{\text{eff}}(p_{\text{reg}})$ 的 `DBU` 网格最小闭有理位置包络 $E_{\text{op}}(p_{\text{reg}}) = [x_0, x_1] \times [y_0, y_1]$（依坐标是否落于 `DBU` 网格保持**零维单点、一维闭线段或二维闭矩形**，**严禁**经正则区域化转换为空面积后按面积相交测试而丢失附着！），按 `pin_map` 优先、回退 $\operatorname{pos\_src}$ 附着到所有满足**闭集相交 $r^{\uparrow} \cap E_{\text{op}}(p_{\text{reg}}) \neq \emptyset$** 的上界有效导体块 $r^{\uparrow}$ 所属乐观连通分量。**纯点 `pin` 附着绝不在导体块之间新增导通边**：若两个仅在公共角点处相触、互不导通的独立导体块共点 $p_{\text{reg}}$，该纯点 `pin` 同时将网络 $N$ 附着到两个独立连通块上，两块仍保持不连通（`assert_connected` 据此检出开路违例）；若在 $G_{\text{known}}$ 中未命中任何有效导体块，则该 `pin` 记为悬空（`dangling`）。
2. **端口健康检查的三态覆盖判定（资料性草案，不属于 0.2 一致性要求，第 13 章 13.5、第 17 章 17.4）**：对带注册点 $p_{\text{reg}}$ 的引脚按 $\mathcal{C}_{\text{pin}}(L_p)$ 核查闭集包含 `r.contains_point(p_reg)`：
   1. 若在确定下界 $C_{\text{eff}}^{\downarrow}$ 中存在至少一块包含 $p_{\text{reg}}$ 的有效导体块，则注册点**有效**；
   2. 若连通规则可用且全部相关派生层均可求值，但在乐观上界 $C_{\text{eff}}^{\uparrow}$ 中亦无任何包含 $p_{\text{reg}}$ 的有效导体块，则注册点**已证实丢失**；
   3. 其余情形判定为**未能判定（`unknown`）**并附覆盖证据（第 17 章 17.4.1–17.4.2）。

GDS `TEXT` 元素**不**参与本章连通提取，0.2 不设文字标签跨层附着表。

15.5.3 **看不透内容参与连通的范围边界**：将所有在 `conductors`、表级 `stop`、`connect` 的 `via`/`stop`/`within` 参数以及它们全部递归依赖的派生层表达式中被引用的原始层编号集合称为**连通相关层集合** $\mathcal{L}_{\text{conn}}$。位于 $\mathcal{L}_{\text{conn}}$ 之外的原始层上的任何看不透内容（无理路径、圆端路径、自相交多边形）均不影响连通图构建，也不得导致任何连通类断言报“未检查”；位于 $\mathcal{L}_{\text{conn}}$ 之内的看不透内容以及有效变换含非 90° 整数倍旋转角的透传 `SREF`/`AREF`（因其可能包含 $\mathcal{L}_{\text{conn}}$ 图形）不进入确定连通图 $G_{\text{known}}$，而按第 16 章 16.4.3–16.4.4 通过区间上界 $(C_{\text{eff}}^{\uparrow}, V_e^{\uparrow})$ 纳入乐观连通图 $G_{\text{opt}}$ 判定（确定图与乐观图在无不确定几何介入的已知区域上**使用完全相同的 15.3.2–15.3.3 精确连接谓词**，绝不因改用闭集相交而把完全已知的开路误判为未检查）。只是 90° 整数倍旋转（含镜像）加正有理放大的透传引用与第 9 章 9.3.2 第 6 项的回读一样看得透：其内容按精确变换展开后照常进入 $G_{\text{known}}$。

15.5.4 **未在连通规则表中建模层的非阻断检查告警（`warning:unmodeled-connectivity-layer`）**：当所绑定工艺实现提供了非 `None` 的连通规则表（`tech().connectivity is not None`）时，检查器在选定检查顶层集合（默认全部输出根，或 `--top` / `check_tops` 指定的逻辑根）可达的全部逻辑生成上扫描已登记的网络声明 `place(..., layer=L, net=...)` 与已放置的引脚 `place(p, ...)`（含默认渲染与 `render_pin=False` 局部跳过渲染的引脚）：

- **触发条件**：若某逻辑层编号 $L = (\text{layer}, \text{datatype})$ 上存在至少一条上述网络声明或引脚登记，但 $L$ **既不属于**任何有效导体层 $C \in \text{conductors}$ 的正源原始层集合 $\bigcup_{C \in \text{conductors}} \operatorname{pos\_src}(C)$（15.5.1），**也未出现**在 `pin_map` 的键集合中（15.5.2），检查器必须针对该层发出一条非阻断告警 **`warning:unmodeled-connectivity-layer`**；
- **按层去重、确定性定位与在线/离线一致**：按底层编号 `(L, D)` 升序每层至多发出一条告警（避免大规模版图刷屏），主源码位置取可达生成中按 `(gen_idx, exec_seq)` 首次在该层出现网络声明或引脚放置的 `loc`，并在诊断文本与附加元数据（`extra`：`layer`、`net_count`、`pin_count`）中给出层编号及涉及的网络声明与引脚数量；在线检查（`laylark build --check` / `laylark deliver --check`）与离线证据重放（`laylark assert`）遵循完全相同的 `--top` 可达范围与定位规则；
- **非阻断边界**：该告警仅向 CLI 标准错误流 / JSONL 诊断流提示工艺连通表可能遗漏了导体层或 `pin_map` 映射，**绝不构成断言违例（`violation`），亦绝不触发任何断言降级为 `unchecked`**，不改变检查退出码与 `check-report.json` 的四态统计。

## 15.6 本章基本错误

本章规定下列基本错误（第 20 章统一编号）：

- **E15-1（非法的连通规则、表级 `stop`/`pin_map` 或派生层表达式）**：`connectivity(...)` 中派生层重名、引用未声明/同名异定义派生层或形成循环依赖，派生层表达式引用负片层，`grow`/`shrink` 的 `dx`、`dy` 为负或非数值，`conductors` 为空、含非法元素（含匿名派生表达式）或重复列出等价导体，表级 `stop` 不是 `dict`、键不属于本表 `conductors` 或值不是合法阻断层/非空阻断层 `list`（含空列表 `[]`、负片层、匿名或未列入 `derive` 的派生层），或 `pin_map` 不是 `dict`、键不是普通/特殊 `Layer`、值不是属于本表 `conductors` 的单个导体或非空导体 `list`（15.1.2、15.2.1–15.2.2、15.5.2）。
- **E15-2（非法的通孔连接声明）**：`connect(via, joins, to, *, stop=None, within=None)`（或 `connectivity(..., connect=...)`）中 `connect` 列表含非 `connect_rule` 元素，`joins` 为空，`via` 为负片层、匿名派生表达式或未列入所属表 `derive` 的派生层，`joins`/`to` 引用了未列入 `conductors` 的层，或单规则 `stop`/`within` 为空列表 `[]`、负片层、匿名派生表达式、未列入所属表 `derive` 的派生层或其他非法类型（15.1.2、15.3.3）。
- **E15-3（求值期非法使用检查器侧查询）**：在 `@cell` 或普通函数求值阶段将 `chip_bounds()` 或派生层表达式当作普通几何值求值、放置、回读或查询外框（15.4.3）。
