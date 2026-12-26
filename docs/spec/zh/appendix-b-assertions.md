# 附录 B　内置断言类别目录（规范性）

本附录为 Laylark 0.2 的**规范性附录**。除第 16 章 16.4.5 已完整规定的区域避让断言 `assert_keepout` 外，本附录逐类规定其余 **10 个标准内置原子断言类别**（连同 `assert_keepout` 共 **11 个规范性内置断言**，全部预声明于 0.2 预声明名字块中）。

本附录遵循内置断言设计准则（内置断言只是少量原子检查，不放工艺专用的组合规则；宁愿漏报，不要误报；宽度、间距保持纯几何早筛，工艺接口仅导出保守下界），逐类规定调用签名、选择范围、选到对象数 `selected` 的唯一计数口径、违例点集、违例计数口径、证据窗口与“未检查”依赖边界，以及已知误报与漏报边界。0.2 明确不收录的候选类别说明见 B.5 节（资料性）。

## B.1 共同约定与总览表

B.1.1 **原子类别边界与公共参数**：Laylark 0.2 共内置 **11 个规范性原子断言类别**：几何类 7 个（第 16 章 16.4.5 的 `keepout`，以及本附录 B.2 的 `width`、`space`、`enclosure`、`symmetric`、`inside_ring`、`area`）、连通类 2 个（B.3 的 `isolated`、`connected`；分别取代早期草案名 `short` 与合一后的 `open`/`same_net`）、无位置参数与基数类 2 个（B.4 的 `param_match`、`count`）。除不带 `expect` 的 `assert_keepout` 与将 `expect` 作为必填核心参数的 `assert_count` 外，其余 9 类均支持第 16 章 16.2.3 的可选关键字修饰 `expect: int | None = None`，全部 11 类均支持 16.2.4 的可选仅限关键字参数 `name: str | None = None`，登记成功后均返回 `None`（16.1.1、16.2.1）。检查器在统一检查层级 `check_level`（`0` / `<k>` / `"auto"` / `"full"`）及 `@cell(..., check_flatten=False)` 逐边展开语义（第 16 章 16.5.1）下按第 16 章 16.4 节统一执行违例闭点集计数、四种结果优先次序、双图依赖型“未检查”与深度截断稳定性判定。

B.1.2 **11 个规范性内置断言类别总览**：

| 序号 | 类别名（`cls`） | 调用函数名 | 分组 | 核心参数 | 违例单元形式 | 违例计数口径 | 选到对象数 `selected` 口径 | 定义条号 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `keepout` | `assert_keepout` | 几何 | `layer`, `region`, `scope`（`"own"`/`"self"`/`"outside"`/`"global"`） | 闭点集（来源图形与禁布区的正则交） | 违例单元数（16.4.1） | `region` 几何连通块数（恒精确） | 16.4.5 |
| 2 | `width` | `assert_width` | 几何 | `target`（或 `layer`, `window`）, `d` | 闭点集（凸包/线段并） | 违例单元数（16.4.1） | 目标区域几何连通块数 | B.2.1 |
| 3 | `space` | `assert_space` | 几何 | `target`（或 `layer`, `window`；或 `target_a`, `target_b`）, `d` | 闭点集（凸包/线段并） | 违例单元数（16.4.1） | 目标区域几何连通块数（双选集为两块数之和） | B.2.2 |
| 4 | `enclosure` | `assert_enclosure` | 几何 | `outer`, `inner`, `d` | 闭点集（违例确定内块并） | 违例单元数（16.4.1） | `inner` 几何连通块数 | B.2.3 |
| 5 | `symmetric` | `assert_symmetric` | 几何 | `target`, `axis` | 闭点集（对称差） | 违例单元数（16.4.1） | `target` 几何连通块数 | B.2.4 |
| 6 | `inside_ring` | `assert_inside_ring` | 几何 | `devices`, `ring` | 闭点集（溢出环填充区） | 违例单元数（16.4.1） | 选到的器件实例数 | B.2.5 |
| 7 | `area` | `assert_area` | 几何 | `target`, `min_area=None`, `max_area=None`, `window=None` | 闭点集（违例连通块或上界包络） | 违例单元数（16.4.1） | 选中的几何连通块数（不确定时未知） | B.2.6 |
| 8 | `isolated` | `assert_isolated` | 连通 | `nets=None`（默认子树全有效网） | 闭点集（已知短路连通块二维投影并） | 违例单元数（16.4.1） | 所选网络声明触及的电气连通块数（受不确定影响时未知） | B.3.1 |
| 9 | `connected` | `assert_connected` | 连通 | `target: str`（网名）或 `target: Selection`（`pin` 选集） | 逐确定连通块二维投影与确认悬空声明/引脚 | 全确定时为断块与确认悬空总数（受不确定影响时整条 `unchecked`；确定混网报检查期 `E16-2`） | **网名形式**：所附着电气连通块数 $k$；**`pin` 选集形式**：选集命中的引脚接入点数 `len(S)` | B.3.2 |
| 10 | `param_match` | `assert_param_match` | 无位置 | `(param_name, actual, expected)` 或 `(device_name, param_name=None, *, target_netlist_dev=None)` | 无位置违例（带 `(器件, 参数键)` 身份） | `1`（每项不符计 `1`） | 核对的参数项数（直接值形式恒为 `1`） | B.4.1 |
| 11 | `count` | `assert_count` | 无位置 | `selection`, `expect` | 无位置违例 | `1`（不符计 `1`；几何块数受不确定影响时 `unchecked`，对象集按区间判定） | `selection` 选到的对象数或几何连通块数 | B.4.2 |

注：`width`、`space`、`enclosure`、`symmetric`、`inside_ring`、`area` 接受第 16 章 16.3 节构造的选择条件 `Selection`（含仅取本结构直接放置图形的 `sel.own(layer, window=None)`），同时允许按各类简写直接传入层值 `Layer`（此时按各类规定的默认范围构造成对应选择条件）；`assert_keepout` 不接受 `Selection`，直接通过 `scope`（`"own"`/`"self"`/`"outside"`/`"global"`）指定来源归属（第 16 章 16.4.5）。

## B.2 几何类断言

B.2.1 **`width`（最小宽度早筛）**：

- **参数**：`target`（`geometry` 选择条件；简写 `assert_width(layer, d, window=None)` 时，`window is None` 等价于 `sel.self(layer)`，给出 `window` 时按下方窗口防误切规则检查最终版图 $F$ 的 `layer`）、阈值 `d`（正精确有理数 `d > 0`，单位 μm；`d <= 0` 在登记期报 `E16-2`）；
- **选择范围**：按 `target` 决定（简写无窗取 `self`，简写带窗取 `final` 真实边并按窗口筛标记）；
- **`selected` 计数**：目标选择条件求得区域的几何连通块数（简写带窗时为与 `window` 内部相交的 `F_layer` 完整几何连通块数；若受不确定区影响，按第 16 章 16.4.4(2) 与第 17 章 17.3.3 标为 `unknown`，不给出上下界，带 `expect` 时该计数项报 `unchecked`）；
- **违例点集（含跨空隙过滤、非平行边与窗口边界过滤）**：
  - **窗口简写防误切规则**：当以简写 `assert_width(layer, d, window=W)`（给出正面积窗口 `W`）调用时，检查器**不得**直接对截断后的 `F_layer & W` 的人工窗口裁切边计算宽度（否则宽 10 的整片金属被宽 1 的窄窗截出宽 1 条带会误报窄线），而应在扩展求值域 $W_{\text{eval}} = W.\text{grow}(d)$ 上读取 $F_{\text{layer}}$ 真实图形，**排除完全落于外扩边界 $\partial W_{\text{eval}}$ 上的人工裁切边**，对留存的真实边对生成并过滤标记，最后仅保留与用户窗口 `W` 闭集相交（$M \cap W \neq \emptyset$）的违例标记；若调用方显式传入自定义组合 `geometry` 选择条件，则直接对其求值结果区域 $R$ 执行下方边对规则；
  - 设参与检查的规范轮廓有向边（内部在左侧）集合为 $E$。按第 6 章 6.5.5 枚举全部**内侧相向**边对 $(e_1, e_2)$（方向点积 $\vec{u}_1 \cdot \vec{u}_2 < 0$，两边界彼此有端点严格位于对方左侧），并**排除在同一轮廓环上共享公共端点的相邻边对**（避免锐角顶点处零距离误报）。对每一对满足 $d^2(e_1, e_2) < d^2$ 的候选边对：
    1. **平行边对（$\vec{u}_1 \times \vec{u}_2 = 0$）**：若两平行边沿其公共方向的正交投影区间非空重叠，取重叠投影段端点的闭合凸包 $M$，随后将落入凸包内的空隙区域 $M \setminus R$ 沿该公共方向正交投影并从重叠区间精确扣除，仅保留连线全程落于实心区域 $R$ 内的子区间凸包；若投影不重叠，取唯一最短欧氏距离闭线段 $M = \overline{p^* q^*}$，仅当闭线段完全落于闭集 $R$ 内（$M \subseteq R$，不穿过开空隙 $\mathbb{R}^2 \setminus R$）时保留；
    2. **非平行相向边对（$\vec{u}_1 \times \vec{u}_2 \neq 0$，如梯形斜边）**：不构造有歧义的二维投影凸包，统一取 $e_1$ 与 $e_2$ 之间实现最短欧氏距离的唯一有理最近点对闭线段 $M = \overline{p^* q^*}$（两非平行不交闭线段的严格凸平方距离函数有唯一有理极小点对；相交时取交点），随后执行同一精确跨空隙过滤——当且仅当闭线段 $M \subseteq R$（不穿入开空隙 $\mathbb{R}^2 \setminus R$）时保留（例如梯形 `(0, 0)-(4, 0)-(4, 2)-(0, 1)` 在 `d = 1.5` 时底边 `(0, 0)→(4, 0)` 与上边 `(4, 2)→(0, 1)` 的最近点闭线段 `((0, 0), (0, 1))` 落于 $R$ 内，准确检出窄端宽 1 违例）；
    3. 违例点集为全部留存标记闭点集之并 $V$；
- **违例计数**：$V$ 按第 16 章 16.4.1 拆分的违例单元数；
- **证据窗口与“未检查”依赖边界**：按第 16 章 16.3.2 与 16.4.4(2) 沿 `target` 选择树传播区间 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$，取不确定邻域 $U_{\text{zone}} = \operatorname{reg}(R^{\uparrow} \setminus R^{\downarrow}).\text{grow}(d)$（纯不透明层导致 $R^{\downarrow} = \emptyset, R^{\uparrow} \neq \emptyset$ 时直接依 $R^{\uparrow}$ 进入 `unchecked`，不依赖 $R^{\downarrow}.\text{bbox}()$）；与 $U_{\text{zone}}$ 不相交的违例分量为已证实违例，触及部分与受波及区进入未检查范围；
- **已知误报与漏报边界**：
  - *已通过收窄消除的误报*：跨空隙伪宽度、锐角相邻边零距离、窗口简写裁切宽金属产生的人工假边；
  - *残留可能误报情形*：若某工艺在特定端帽、倒角或局域特殊图形上允许局部宽度小于标称最小宽，使用统一 `d` 仍可能误报，设计者应将 `d` 设为该层无条件最小宽度下界或用窗口排除特例区域；显式传入被窄窗截断的复合选择条件（而非窗口简写）时，人工截断边属选集结果边界；
  - *接受的漏报*：不检查最小面积（连通块面积上下界由 B.2.6 `assert_area` 检查）、随长度/并排关系变化的宽金属或端帽加宽规则，非平行边仅报最短距离线段而不画二维包络，均交官方 DRC。

B.2.2 **`space`（最小间距与凹口早筛）**：

- **参数**：
  - 单选集形式（同层间距及同一块内部凹口）：`target`（`geometry` 选择条件；简写 `assert_space(layer, d, window=None)` 同 B.2.1，带 `window` 时同样排除外扩边界上的人工窗口裁切边并按 `W` 筛标记）、阈值 `d > 0`；
  - 双选集形式（跨层或两组图形之间间距）：`target_a`、`target_b`（两个 `geometry` 选择条件）、阈值 `d > 0`；
- **选择范围**：按 `target`（或 `target_a`、`target_b`）决定；
- **`selected` 计数**：单选集形式为目标区域几何连通块数；双选集形式为两区域几何连通块数之和（受不确定区影响时标为 `unknown`、不给上下界，带 `expect` 时该计数项报 `unchecked`）；
- **违例点集（含第三边金属遮挡、非平行边与锐角排除）**：
  - 单选集形式：对参与检查的规范轮廓有向边集合 $E$，按第 6 章 6.5.5 枚举全部**外侧相向**边对 $(e_1, e_2)$（方向点积 $\vec{u}_1 \cdot \vec{u}_2 < 0$，两边界彼此有端点严格位于对方右侧，自然同时覆盖异块间距、同一块内部 U 形凹口 `D4` 与洞内孤岛 `D6`），并**排除在同一轮廓环上共享公共端点的相邻边对**（避免锐角凹槽尖端零距离误报）。对满足 $d^2(e_1, e_2) < d^2$ 的候选边对：
    1. **平行边对（$\vec{u}_1 \times \vec{u}_2 = 0$）**：投影重叠时构造 2D 凸包 $M$，以金属区域 $R$ 为障碍物将 $M \cap R$ 沿公共方向正交投影并从重叠区间精确扣除，仅保留视线未被 $R$ 阻断的子区间凸包；投影不重叠时取最短闭线段 $M = \overline{p^* q^*}$，当且仅当开线段 $(p^*, q^*)$ 不穿入 $\operatorname{int}(R)$（等价于 $M \subseteq \overline{\mathbb{R}^2 \setminus R}$）时保留；
    2. **非平行相向边对（$\vec{u}_1 \times \vec{u}_2 \neq 0$）**：统一取唯一有理最近点对闭线段 $M = \overline{p^* q^*}$，当且仅当开线段 $(p^*, q^*)$ 不穿入 $\operatorname{int}(R)$（$M \subseteq \overline{\mathbb{R}^2 \setminus R}$）时保留；
  - 双选集形式：在 $R_a$ 与 $R_b$ 间取欧氏间距 $< d$ 的外侧相向边对（若 `R_a.intersects(R_b)` 则相交区域本身亦计入违例点集，或 `touches` 时接触闭线段/点计入），以 $R_a \cup R_b$ 为障碍物执行同等平行/非平行第三边遮挡；
- **违例计数**：违例点集并集 $V$ 按第 16 章 16.4.1 拆分的违例单元数；
- **证据窗口与“未检查”依赖边界**：按第 16 章 16.3.2 与 16.4.4(2) 沿选择树传播 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$ 并取 $U_{\text{zone}} = \Delta R.\text{grow}(d)$ 处理已证实违例与未检查范围并存（纯不透明层 $R^{\downarrow} = \emptyset$ 时仍经 $R^{\uparrow}$ 保留未检查）；
- **已知误报与漏报边界**：
  - *已通过收窄消除的误报*：平行金属条跨越中间导体的伪间距；窗口简写裁切产生的假边；电位相关间距差异（如某工艺同电位双阱最小距 `1.0 μm` 小于异电位 `1.4 μm`）——**`space` 保持纯几何语义，工艺接口仅导出无条件保守下界**，彻底避免同电位误报；
  - *残留可能误报情形*：若用户自行传入高于工艺无条件最小间距的自定义较大阈值 `d`，或在双选集形式中两层本允许合法重叠（例如扩散与多晶硅形成栅极）却直接套用 `space` 而未先做差集排除重叠区；
  - *接受的漏报*：宽金属分段间距、异电位加严间距、端头/平行长边规则，均交官方 DRC。

B.2.3 **`enclosure`（包围量）**：

- **参数**：`outer`（`geometry` 选择条件，简写给层值时等价于在 `inner` 选集区间外框扩 `d` 的范围内取 `final` 最终版图）、`inner`（`geometry` 选择条件，简写给层值时默认取 `sel.self(inner_layer)`）、阈值 `d`（非负精确有理数 `d >= 0`，单位 μm；`d < 0` 报 `E16-2`）；
- **选择范围**：`inner` 默认 `self`，`outer` 默认按 `inner` 完整区间 $(R_{\text{inner}}^{\downarrow}, R_{\text{inner}}^{\uparrow})$ 的邻域取 `final`（若 $R_{\text{inner}}^{\downarrow} = R_{\text{inner}}^{\uparrow} = \emptyset$ 则 `selected = 0`、`satisfied`；若 $R_{\text{inner}}^{\downarrow} = \emptyset$ 但 $R_{\text{inner}}^{\uparrow} \neq \emptyset$ 即 `inner` 仅有看不透内容，则以 $R_{\text{inner}}^{\uparrow}$ 的外框扩 `d`——若无界则全平面——作为 `outer` 证据窗口并报 `unchecked`，绝不因 `R_inner^↓.bbox()` 为 `None` 丢失未检查）；
- **`selected` 计数**：`inner` 求得区域的几何连通块数（受不确定区影响时标为 `unknown`、不给上下界，带 `expect` 时该计数项报 `unchecked`）；
- **违例点集**：按第 16 章 16.4.4(2) 单调区间规则：对 `R_inner^↓` 中不触及 $\Delta R_{\text{inner}}$ 的每个确定内块 $c$，按第 6 章 6.5.6 检验 `encloses(R_outer^↑, c, d)`，不满足者并入已证实违例点集 $V$；仅满足 `R_outer^↑` 而不满足 `R_outer^↓` 的内块及受 $\Delta R_{\text{inner}}$ 影响部分进入未检查范围；
- **违例计数**：$V$ 按第 16 章 16.4.1 拆分的违例单元数；
- **证据窗口与“未检查”依赖边界**：沿 `outer` 与 `inner` 各自选择树传播真实依赖 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$（含嵌套的 `sel.net` 全图连通依赖，16.3.2、16.4.3）；
- **已知误报与漏报边界**：
  - *可能误报情形*：真实工艺中通孔/接触孔常见**非对称包围规则**（例如两端需包围 $d_{\text{end}}$、两侧只需 $d_{\text{side}} < d_{\text{end}}$），或特定尺寸通孔允许单侧零包围；由于原子 `enclosure` 采用各向同性统一阈值 `d`，调用方与工艺接口必须仅传入无条件最小下界 $\min(d_{\text{side}}, d_{\text{end}})$ 以防误报；
  - *接受的漏报*：方向性加严端头包围、多向组合包围规则交官方 DRC。

B.2.4 **`assert_symmetric`（轴对称，`cls="symmetric"`）**：

- **签名与参数**：`assert_symmetric(target, axis, *, name=None, expect=None)`——`target` 为 `geometry` 选择条件（如 `sel.own(layer)` 或 `sel.self(layer)`；简写直接传层值 `layer` 时默认等价于 `sel.self(layer)`），`axis` 为本地坐标系中的水平或垂直对称轴，写法为二元组 `("x", c)` 表示竖直轴 $x = c$ 或 `("y", c)` 表示水平轴 $y = c$，`c` 为精确有理数（`int` 或 `num`）；非法轴参数在登记期报 `E16-2`；
- **选择范围**：默认 `self`，允许任意 `geometry` 选择条件（例如 `sel.own`、带窗口的 `self` 或 `final`）；
- **`selected` 计数**：`target` 求得区域 $R$ 的几何连通块数（受不确定区影响时标为 `unknown`、不给上下界，带 `expect` 时该计数项报 `unchecked`）；
- **违例点集**：令 $\operatorname{mirror}_{\text{axis}}(R)$ 为 $R$ 关于变换后的对称轴作精确有理镜像得到的区域，对称差 $V_0 = \operatorname{reg}((R^{\downarrow} \setminus \operatorname{mirror}_{\text{axis}}(R^{\downarrow})) \cup (\operatorname{mirror}_{\text{axis}}(R^{\downarrow}) \setminus R^{\downarrow}))$，扣除受不确定影响区 $U_{\text{sym}} = \Delta R \cup \operatorname{mirror}_{\text{axis}}(\Delta R)$ 后得已证实违例 $V = \operatorname{reg}(V_0 \setminus U_{\text{sym}})$（第 16 章 16.4.4(2)）；
- **违例计数**：$V$ 按第 16 章 16.4.1 拆分的违例单元数；
- **证据窗口与“未检查”依赖边界**：沿 `target` 选择树传播 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$ 及其关于对称轴的镜像，仅检查目标依赖上的看不透内容；
- **已知误报与漏报边界**：
  - *可能误报情形*：本断言核对的是严格的纯几何镜像对称；若目标层内混有非对称的 dummy 填充、偏置 tap、单端出线或命名标记金属，会全部报违例——应通过 `sel.own`、带 `window` 的 `sel.self(layer, window=core_box)` 或减去非对称出线区收窄检查对象；
  - *接受的漏报*：仅检验几何图形对称，不检验金属上的网络归属是否对称互换（电气连通对称另由网络/引脚声明检查）。

B.2.5 **`assert_inside_ring`（器件在闭合环内，`cls="inside_ring"`）**：

- **签名与参数**：`assert_inside_ring(devices, ring, *, name=None, expect=None)`——`devices` 为 `device` 对象选择条件（如 `sel.self_devices(cls="nmos", body="vss")`），`ring` 为 `geometry` 选择条件（简写仅传环所在层 `ring_layer` 时，默认取**整张最终版图上的完整环层 `sel.final(ring_layer)`**，**严禁**以当前子结构外框 `self_bbox` 预先截断环层，以免裁掉完全包住子结构的父层护环）；
- **选择范围**：`devices` 取 `self`（本实例子树声明的器件），`ring` 默认取整张最终版图 $F$（允许父层或外部完整闭环包住子结构器件；若调用方显式传入带窗口的 `sel.final(ring_layer, window=W)`，该显式窗口 `W` 须足以包住完整闭环，否则先裁剪再填洞会切开环而报违例）；
- **`selected` 计数**：`devices` 选到的器件实例总数（配合 `expect=N` 可防止漏声明器件；若 `devices` 选择树受不确定几何影响，按 16.4.4(2) 报区间 $[|S_{\text{must}}|, |S_{\text{may}}|]$）；
- **违例点集与单调未检查判定**：在完整环连通块上计算填洞区间 $R_{\text{fill}}^{\downarrow} = \operatorname{fill\_holes}(R_{\text{ring}}^{\downarrow})$ 与 $R_{\text{fill}}^{\uparrow} = \operatorname{fill\_holes}(R_{\text{ring}}^{\uparrow})$，其中 $\operatorname{fill\_holes}$ 即第 6 章 6.4.7 公开的 `Region.fill_holes()`：填充封闭孔洞并返回新的 `Region`；有缺口的环，其中央与外部连通，不被填上；几段环只在角点相接时围不成洞，同样不被填上（第 6 章 6.3.4“点接触”）。对 `devices` 区间 $(S_{\text{must}}, S_{\text{may}})$ 中的器件 $d$（代表区域 $G_d$，第 13 章 13.3.2；若某器件区域未定义/为空且不可算，该器件归入 `unchecked`）：
  - 对确定入选器件 $d \in S_{\text{must}}$：若 $G_d \subseteq R_{\text{fill}}^{\downarrow}$，因 `fill_holes` 单调递增，该器件**确定满足**；已证实违例点集并入 $\operatorname{reg}(G_d \setminus R_{\text{fill}}^{\uparrow})$；未检查范围记入 $\operatorname{reg}(G_d \cap (R_{\text{fill}}^{\uparrow} \setminus R_{\text{fill}}^{\downarrow}))$；
  - 对仅可能入选器件 $d \in S_{\text{may}} \setminus S_{\text{must}}$：若 $G_d \subseteq R_{\text{fill}}^{\downarrow}$，则无论入选与否均不构成违例；否则记入未检查范围（不计为已证实违例）；
- **违例计数**：已证实违例点集 $V$ 按第 16 章 16.4.1 拆分的违例单元数；
- **证据窗口与“未检查”依赖边界**：沿 `ring` 与 `devices` 选择树传播 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$，并按上述 `fill_holes` 单调区间消除无关远端看不透图形污染；
- **验收示例（父层闭环 vs 开口环）**：子结构外框为 `[0, 2]^2`，器件位于其内；父层在环层上画外边界 `[-2, 4]^2`、内洞 `[-1, 3]^2` 的闭合矩形护环（在子结构外框 `[0, 2]^2` 内无任何环金属）。使用简写 `assert_inside_ring(devices=sel.self_devices(), ring=ring_layer)` 时，检查器在完整最终版图 $F$ 上填洞得 $R_{\text{fill}}^{\downarrow} = [-2, 4]^2 \supseteq [0, 2]^2$，判定 **`satisfied`**；若对照例在该父层护环右侧故意开缺口（扣除 `[3, 4]×[0, 2]` 形成 C 形开口环），则完整环无拓扑内部洞，$R_{\text{fill}}^{\downarrow} = R_{\text{ring}}^{\downarrow}$ 与 `[0, 2]^2` 不交，准确判定 **`violation`**；
- **已知误报与漏报边界**：
  - *可能误报情形*：（1）**非闭合/带缺口护环**：若护环在目标检查层上因走线让路被故意切开缺口（如 U 形或 C 形环），则环不存在拓扑内部洞，$R_{\text{fill}} = R_{\text{ring}}$，导致环内全部器件误报违例——本类别仅适用于在检查层上**拓扑闭合**的环，开口金属环应改查连续的底层扩散/注入环或不用本断言；（2）显式传入过小窗口的 `sel.final(ring_layer, window=W)` 会先裁断闭合环导致误报；（3）器件代表性区域 `region` 若包含越出护环的引出线（或多器件 cell 省略 `region` 共用大外框），会产生误报——器件 `region` 应代表器件本体占地区域；
  - *接受的漏报*：只检验几何被环包围，不检验护环本身是否经 tap 接到正确电位（环电位归 `assert_isolated`/`assert_connected` 检查）。

B.2.6 **`assert_area`（连通块面积上下界，`cls="area"`）**：

- **签名与参数**：
  ```python
  assert_area(target, min_area=None, max_area=None, *, window=None, name=None, expect=None)
  ```
  Laylark 不设 IEEE-754 `float`/`inf`，无下界与无上界统一以 `None` 表达，面积单位为精确有理数 μm²（扣除封闭内洞后的单个几何连通块净面积 `c.area()`，第 6 章 6.3.3、6.5.1）：
  - `min_area`：`None`（默认，无下界）或非负精确有理数（接受 `int` 或 `num`，`min_area < 0` 或非数值报 `E16-2`）；
  - `max_area`：`None`（默认，无上界）或正精确有理数（接受 `int` 或 `num`，`max_area <= 0` 或非数值报 `E16-2`）；
  - `min_area` 与 `max_area` **不得同时为 `None`**，且同时给出时必须满足 `min_area <= max_area`（否则在登记期报 `E16-2`；允许写 `min_area=0, max_area=10` 表达仅上限检查）；
  - `target`：层值 `Layer`（允许普通层与非输出特殊层 `L <= -1`，禁负片层，否则报 `E16-2`）或 `geometry` 子类别 `Selection`（当 `target` 为 `Selection` 时严禁同时传入非 `None` 的 `window`，否则在登记期报 `E16-2`）；`window`（仅限 `target` 为 `Layer`）接受 `None` 或可区域化几何 `Box`/`Polygon`/`Region`（空窗口直接短路为 `selected_exact = 0`、`satisfied`）。
- **三种目标范围语义（消除跨层级走线合并假违例与窗口裁切假违例）**：
  1. **`target` 为 `Layer` 且 `window is None`**：在**整张最终合并版图 $F_{\text{layer}}$** 上求几何连通块，选中所有与本实例子树 `sel.self(layer)` **内部相交**的**完整最终几何连通块**（因此子单元绘制的小面积焊盘/引出块若在父层被走线连成大面积导体，按合并后的完整连通块真实面积判定，不产生假违例；真正孤立的小金属块仍被检出，且不会牵连芯片远处无关单元的图形）；
  2. **`target` 为 `Layer` 且给出非空 `window=W`**：在最终合并版图 $F_{\text{layer}}$ 上选中所有与变换至顶层坐标系的 `W` **内部相交**的**完整最终几何连通块**（**绝不**先按 `F_layer & W` 人工裁切大金属块再算面积）；
  3. **`target` 为显式 `geometry` `Selection`**（如 `sel.final(layer)`、`sel.self(layer)`、`sel.own(layer)`）：直接对该 `Selection` 求得区域 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$ 的全部几何连通块判定面积上下界。
- **`selected` 计数**：目标范围内被选中完整几何连通块的数量；当存在可能改变选中连通块个数（如未知桥接合并多块或仅与选择上界 $S^{\uparrow}$ 相交的候选块）的不确定几何时，`selected_exact` 标为 `unknown`（不给出上下界；若同时指定了 `expect=N`，将该计数不确定区域记入 `unchecked_scope` 并报 `unchecked`，第 16 章 16.4.4(2)）；
- **单调区间违例与 `unchecked` 判据**：设目标层/选集几何区间为 $(R^{\downarrow}, R^{\uparrow})$，层简写选择器区间为 $(S^{\downarrow}, S^{\uparrow})$（显式 `Selection` 无附加选择器）：
  - 对精确连通块（$c^{\downarrow} = c^{\uparrow} = c$ 且确定选中）：当 `min_area <= c.area() <= max_area` 时满足，否则将 $c$ 并入已证实违例点集；
  - 对受看不透内容或非 `"full"` 未展开子结构包络影响的连通块（$c^{\downarrow} \neq c^{\uparrow}$，在 `check_level = "auto"` 且带局部选择器时仅局部考察触及隐藏包络的分量，不被远处无关未展开结构全局污染）：若确定选中且 $\text{area}(c^{\uparrow}) < \text{min\_area}$（即使补齐全部上界包络面积仍不足）或 $\text{area}(c^{\downarrow}) > \text{max\_area}$（仅已知下界已超上限），则为**已证实违例**（同一独立上界分量 $c^{\uparrow}$ 内即使包含多块分离下界碎片，由于未知图形可能将它们桥接为同一真实连通块，至多计 **1** 个以 $c^{\uparrow}$ 为包络的违例单元，并将不确定外延记入保守边界，绝不按碎片重复膨胀违例计数）；若确定选中且 $\text{area}(c^{\downarrow}) \ge \text{min\_area}$ 且 $\text{area}(c^{\uparrow}) \le \text{max\_area}$，则确定满足；其余无法证真亦无法证伪的分量（含仅与 $S^{\uparrow}$ 相交而未与 $S^{\downarrow}$ 相交、且未能证满足的可能选中块）记入 `unchecked_scope`；
- **违例计数**：已证实违例点集按第 16 章 16.4.1 拆分的违例单元数（16.6.3 第 4 级 `unit_key` 为 `()`）。

## B.3 连通类断言

所有连通类断言均以整张最终版图 $F$ 按所绑定实现经 `tech().connectivity` 交付的连通规则表（第 15 章，含表级 `stop`、表级 `pin_map` 与每条 `connect` 规则的 `stop`/`within` 局部通孔裁剪；第 16 章 16.1.7）导出的电气连通块（确定图 $G_{\text{known}}$ 与乐观图 $G_{\text{opt}}$，第 16 章 16.4.4）为证据基础；`connectivity` 为 `BaseTech` 的缺省值 `None`（实现未覆盖，附录 I）时一律报 `unchecked`。只在一点相接的导体不连通（第 6 章 6.3.4“点接触”、第 15 章 15.3.2）；纯点 `label_pos` 引脚按闭集点包含附着承载导体但不桥接不同导体块（第 15 章 15.5.2）。

**引脚与连通要求**：同一 pin 的几块图形、同一 cell 内同名 pin 的各次放置，可以互不连通；仅凭共用 pin 名不会产生连通性错误，也不触发本节任何断言。需要连通时，由使用者在相应层级显式调用 `assert_connected`：要求在子单元内部连通，就在子单元写断言（在完整复核 `--check-level full` 下检查集成状态，或以子单元自身为检查顶层检查孤立状态，第 16 章 16.1.2、16.5.1）；要求集成后连通，就在父层写断言。

**体端**：器件的体端 `b` 是普通 pin，上层用 `inst.pins["b"][0]` 读取。同一阱或衬底上的体端在跨实例间是否导通，由 PDK 的连通规则表（含 `stop` 隔离阻断与 `pin_map` 承载覆盖）与最终版图几何决定；例如单阱 CMOS 工艺可在检查顶层用 `chip_bounds() - NWELL` 派生衬底并列入连通规则表，使位于同一衬底连通块上的体端能相互追踪（第 15 章）。语言不规定专用体端层。

B.3.1 **`assert_isolated`（网络电气隔离 / 禁短接，`cls="isolated"`，取代原草案 `short`）**：

- **签名与参数**：`assert_isolated(nets=None, *, name=None, expect=None)`——可选过滤条件 `nets` 接受 `None`（默认取本实例子树内全部有效电气网络——含 `place(..., net=...)` 网络声明、带面积 `shape` 的 `pin` **以及纯点 `label_pos` `pin`** 按第 15 章 15.5.2 附着的有效网络；注意该默认电气附着目录宽于仅选面积网络声明的 `sel.self_nets()`）、单个非空本地网络名 `str`、非空本地网络名列表 `list[str]` 或 `net` 子类别 `Selection`（传入空串、含非非空串元素的列表或其他类型在登记期报 `E16-2`）；
- **选择范围**：义务对象取本实例子树对应的目标有效网络集合（`self`；`nets=None` 或按网名给出时包含子树纯点 `label_pos` 引脚附着的网络，显式传入 `nets=sel.self_nets(...)` 时按 16.3.3 仅选含面积声明的网络），连通证据固定取整张最终版图 $F$（整张 $F$ 上其他实例的纯点 `pin` 同样按第 15 章 15.5.2 参与连通块网络附着，例如非正交透传子实例的纯点 `pin` 按闭集位置包络进入 $G_{\text{opt}}$）；
- **`selected` 计数与 `expect` 边界（区分“所选网自身不确定 / 块合并”与“未选网可能接入”，对齐 16.4.4(1)–(2)）**：记所选目标网络集合为 $\mathcal{N}_{\text{sel}}$，`selected` 始终统计**触及本子树 $\mathcal{N}_{\text{sel}}$ 的互异电气连通块数量**（绝不按 `pin` 个数计）：
  1. **精确已知（`selected_exact` 为非负整数）**：当且仅当 $\mathcal{N}_{\text{sel}}$ 集合自身确定、**本实例子树内属于 $\mathcal{N}_{\text{sel}}$ 的全部声明与 `pin` 均为确定附着**，且 **$\mathcal{N}_{\text{sel}}$ 命中的全部连通块均为第 16 章 16.4.4(1) 的确定块（$K^{\uparrow} = K$）**（注意：子图形乐观包络若完全包含在已知无阻断同层导体块内部、未伸出边界亦未桥接他块，则 $K^{\uparrow} = K$ 依然成立；离线检查在执行任意 `check_level` 前均须按第 17 章 17.5.1/17.7.1 在逻辑生成 DAG 上自底向上校验必填 `content_envelope` 完整性，不再交付 `interface_summary`，缺失或漏包失配立即报 `invalid_evidence` 退出码 `4` 拒绝；非 `"full"` 检查层级下合法 `content_envelope` 为 `"unknown"` 或不足以排除扩张/切割/合并时保守标 `selected_exact = "unknown"`）时，`selected_exact` 为在 $G_{\text{known}}$ 中至少附着了一条来自本子树 $\mathcal{N}_{\text{sel}}$ 声明/`pin` 的互异电气连通块数量。此时即使有**未选网 $n' \notin \mathcal{N}_{\text{sel}}$** 在 $G_{\text{opt}}$ 中可能乐观接入 $K$（使隔离判定进入 `unchecked`），`selected_exact` 仍保持精确整数；若同时给出了 `expect=N` 且 `selected_exact != N`，按第 16 章 16.2.3 附加 1 个已证实无位置 `expect` 违例（未豁免时按 16.4.2 主状态为 `violation` 并保留短路风险 `unchecked_scope`）；
  2. **未知（`selected_exact = "unknown"`，不另产生无位置 `expect` 违例）**：只要 $\mathcal{N}_{\text{sel}}$ 集合自身不确定、**本子树内属于 $\mathcal{N}_{\text{sel}}$ 的声明/`pin` 存在任意非确定附着**（0.2 沿用收窄口径，如仅选 `"B"`、默认 `nets=None` 含 `"B"` 或显式列表 `["A", "B"]` 含 45° 透传纯点 `"B"` 时统一标 `unknown`，不做跨网并集部分消解），**或 $\mathcal{N}_{\text{sel}}$ 命中的任一连通块满足 $K^{\uparrow} \neq K$**（含乐观包络伸出原块边界造成实际几何扩张或跨块合并，或非 `"full"` 检查层级下合法 `content_envelope` 为 `"unknown"` / 粒度不足而无法排除扩张、切割与合并），`selected_exact` 一律标为 `unknown`（无论是否给出 `expect`，且给出任何 `expect=N` 均不产生无位置违例，16.4.4 例 8）；
- **违例点集与已知轮廓豁免并存**：在 `check_level = "full"` 下（或在非 `"full"` 检查层级下且已证实违例单元满足第 16 章 16.5.1(4) 深度截断稳定性条件、不会被未展开子结构的隐藏内容合并或改变轮廓/豁免配额时），对 $G_{\text{known}}$ 中每一个触及了本实例子树至少一条目标网络声明或 `pin` 的电气连通块 $K$，若 $K$ 上（含来自整张 $F$ 中任何其他实例的网络声明与面积/纯点 `pin`）共附着了**两个或两个以上不同的**（经路径换名后的有效顶层）网络名，则任何相容物理实现均无法拆开该短路，将 $K$ 全部导体层在 $G_{\text{known}}$ 中的已知二维几何并集 $\bigcup_{(C, r) \in K} r$ 并入已证实违例点集 $V$；
- **违例计数**：$V$ 按第 16 章 16.4.1 拆分的已证实违例单元数（每个单元保留贡献电气块的规范签名供 16.6.3 第 4 级排序）；
- **证据窗口与“未检查”依赖边界**：严格遵守第 16 章 16.4.3–16.4.4(1) 与 16.5.1(4) 判定：仅考察连通相关层 $\mathcal{L}_{\text{conn}}$ 上的看不透图形、非正交透传引用或未展开子结构截断边界。**无论是否指定了 `expect`**，凡某已知短路块**或本实例所选目标网络 $\mathcal{N}_{\text{sel}}$ 触及的任一连通块**满足 $K^{\uparrow} \neq K$（含同一所选网络的另一分离岛经远端已知通孔伸入异层未知区导致 $K^{\uparrow} \supsetneq K$，依赖必须从 $G_{\text{opt}}$ 中 $K^{\uparrow} \setminus K$ 的真实连通扩张边追踪，严禁仅按已知块二维投影邻域查找而漏掉远端通孔或误拉入无通孔相连的异层重叠未知图形！），或在 $G_{\text{opt}}$ 中存在两个不同有效顶层网络（至少一方属本实例目标网络，含非正交透传纯点 `pin` 闭集包络乐观附着）在 $G_{\text{known}}$ 未同块却汇入同一乐观分量，均必须同时将涉事看不透或未展开子结构来源列入 `unchecked_scope`。此时 `waiver(...)`（含带 `region=...` 的区域豁免）照常按稳定已证实违例单元在 **$G_{\text{known}}$ 中的已知轮廓**匹配压制；若全部已证实违例均被豁免压制而 `unchecked_scope` 仍非空（例如一岛已知短路被豁免压制、同一所选网另一岛存在远端乐观扩张 $K^{\uparrow} \neq K$），按 16.4.2 优先次序实例主状态为 **`unchecked`**（绝不降为 `waived`）；
- **已知误报与漏报边界**：
  - *可能误报情形*：（1）在单点开尔文连接或星形接地（如 `AGND` 与 `DGND` 在专用 `net_tie` 处物理短接）场景下，若两网仍保留不同顶层网络名且连通规则未在 `net_tie` 阻断层设置 `stop`，会触发 `assert_isolated`——应配置 `stop`、在 `net_tie` 处合网或编写精确限域豁免；（2）多个子结构本意共享同一父网络却漏写 `netmap`，因未映射本地网络按实例独立（第 13 章 13.2.3），连到一起时会报违例（此为真实声明缺失提示）；
  - *接受的漏报*：未附带任何网络声明的金属（例如无声明的外部 GDS 内部走线或漏写 `net=` 的手工走线）发生物理碰连时，因缺少冲突网络声明而不会报 `assert_isolated`（由官方 DRC/LVS 兜底）。

B.3.2 **`assert_connected`（网络或同网引脚选集单块连通，`cls="connected"`，合一取代原草案 `open` 与 `same_net`）**：

- **签名与双形态分派**：
  ```python
  assert_connected(target, *, name=None, expect=None)
  ```
  按首参 `target` 的类型唯一分派为两种形态（传入空串，或既非 `str` 亦非 `pin` 子类别 `Selection`——例如误传 `geometry`/`device`/`net` 子类别 `Selection`——在登记期报 **`E16-2`**）：
  1. **字符串网名形式（`target: str`）**：将非空本地网络名 `target` 沿放置路径 $\pi$ 换名为顶层网络名 $n_T$，义务对象为本实例子树中经换名后等于 $n_T$ 的**全部有效网络声明与全部已放置 `pin`**（同时包含带面积 `shape` 的引脚与**纯点 `label_pos` 引脚**，共 $D_{\text{tot}}$ 条，按第 15 章 15.5.1–15.5.2 附着承载导体；注意纯点引脚参与本电气连通附着目录，只是不计入 16.3.3 的 `sel.self_nets()` 对象选择器）；
  2. **引脚选择条件形式（`target: Selection`，子类别为 `pin`）**：义务对象为 `target` 在本检查上下文中选出的已放置 `pin` 接入点集合（同时支持带面积 `shape` 的引脚与纯点 `label_pos` 引脚，第 15 章 15.5.2、第 16 章 16.3.3–16.3.4）。
- **`pin` 选集形式的同网前置约束与检查期混网 `E16-2`**：
  - 在**全部 `check_level`（`0`、`<k>`、`"auto"`、`"full"`）**下，均**必须先**基于完整引脚声明与 `netmap` 层次（含 `AREF` 逐元素绑定及未展开子树已登记的 `pin`）对 `target` 求得引脚区间 $(S_{\text{must}}, S_{\text{may}}, \mathcal{U})$ 并对确定下界 $S_{\text{must}}$ 执行同网校验（严禁在非 `"full"` 检查层级下因存在未被 `target` 选中的无关子结构引脚、因 `AREF` 阵列或因深度截断而跳过对 $S_{\text{must}}$ 的混网检查！）；每个已放置 `pin` 的本地引脚名 `p.name` 沿其所属实例放置路径换名为唯一有效顶层网络名，记 $N_{\text{must}} = \{\operatorname{net}_T(p) \mid p \in S_{\text{must}}\}$、$N_{\text{may}} = \{\operatorname{net}_T(p) \mid p \in S_{\text{may}}\}$；
  - 若 $|N_{\text{must}}| \ge 2$（**确定混网**：选集下界已包含至少两个不同有效顶层网络的引脚，例如把未映射的左管栅与右管栅选入同一 `assert_connected`），属于错误的断言写法，在检查期立即报基本错误 **`E16-2`**（主位置指向该 `assert_connected` 调用表达式起点；命令行退出码 `1`；保留已成功生成的有效输出 GDS、结构清单、检查证据与求值报告；仅将当前检查顶层置 `completed = False`、四态计数各置 `0`，第 17 章 17.3.1 第 3 项）；
  - 若 $|N_{\text{must}}| \le 1$ 且 $|N_{\text{may}}| \ge 2$（仅乐观上界可能选入异网引脚），不报 `E16-2`，本实例判为 **`unchecked`** 并列出 $\mathcal{U}$（同时若 $|S_{\text{must}}| < |S_{\text{may}}|$ 保留 `selected_interval = [|S_must|, |S_may|]`）。
- **两种形态的 `selected` 计数与 `expect` 单位区隔**：
  - **字符串网名形式**：全确定条件下，`selected_exact` 为本子树目标网有效声明与 `pin`（含纯点 `pin`）在 $G_{\text{known}}$ 中附着的**互异电气连通块数 $k$**（$D_{\text{tot}} == 0$ 时 `selected_exact = 0` 并标“空选集 — 无声明”；$D_{\text{tot}} > 0$ 且 $k == 0$ 时 `selected_exact = 0` 并另列确认悬空声明/引脚数 `dangling_declarations = d_dang`），`expect=N` 比对连通块数 $k$；当存在任何非确定附着或非确定块（$K^{\uparrow} \neq K$）时，`selected_exact` 标为 `unknown`、整条实例报 `unchecked`（不另加无位置 `expect` 违例）；
  - **`pin` 选集形式**：当引脚选集本身未受不确定几何影响（$S_{\text{must}} = S_{\text{may}} = S$）时，`selected_exact` 恒为**选集命中的引脚接入点个数 `len(S)`**（`len(S) == 0` 时标“空选集”），全确定下 `expect=N` 比对引脚接入点数 `len(S)`（例如检查差分对共源极的 2 个源端 pin 已连通写作 `assert_connected(sel.self_pins(name="s"), expect=2)`）；若引脚选集本身受不确定几何影响（$|S_{\text{must}}| < |S_{\text{may}}|$），`selected_exact` 标为 `unknown` 且**必须同时输出有限集合区间 `selected_interval = [|S_must|, |S_may|]`**（与 `assert_count` 同口径，不得丢失区间）；若引脚选集精确已知（$S_{\text{must}} = S_{\text{may}} = S$）但存在非确定附着或所附着连通块满足 $K^{\uparrow} \neq K$，整条实例按下方第 1 项报 **`unchecked`**，**保留已知精确引脚数 `selected_exact = len(S)`，且即使给了 `expect != len(S)` 亦严禁在整条连通判定为 `unchecked` 时另行叠加无位置 `expect` 违例**（`confirmed_violation_count = 0`，`unwaived_violation_count = 0`）。
- **双图确定块收窄判据、状态分支与违例单元身份（衔接 16.4.4(1)、16.6.3(4)）**：
  1. **存在选集不确定、非确定附着或非确定连通块（$K^{\uparrow} \neq K$，含远端已知通孔经异层未知区桥接，16.4.4 例 2、例 4–7，或非 `"full"` 检查层级下命中未展开子结构未知连通边界）**：**整条实例报 `unchecked`**（不产出部分已证实违例单元，不消耗豁免配额，不产生混合结果），在未检查依赖中写出涉事看不透来源或未展开子结构放置边界；
  2. **选集确定且全部目标声明 / 所选引脚接入点均为确定附着（且所附着块均满足 $K^{\uparrow} = K$，在 $G_{\text{known}}$ 上精确判定）**：设目标对象集合（$D_{\text{tot}}$ 条有效声明，或 $|S|$ 个所选引脚接入点）在 $G_{\text{known}}$ 中共附着于 $k$ 个互异确定电气连通块 $K_1, \dots, K_k$，另有 $d_{\text{dang}}$ 个目标对象确定悬空（不附着任何有效导体块；纯点 `label_pos` 引脚按第 15 章 15.5.2 显式 `pin_map` 优先、回退 $\operatorname{pos\_src}(C)$ 的闭集点包含判定附着）：
     - 若目标对象总数为 `0`：主体连通满足（标“空选集”；若同时给了 `expect=N` 且 $N \neq 0$，按 16.2.3 产生 1 个无位置 `expect` 违例）；
     - 若 $d_{\text{dang}} = 0$ 且 $k \le 1$：主体连通满足（再核对可选 `expect=N`）；
     - 若 $k > 1$ 或 $d_{\text{dang}} \ge 1$：主体判为 **`violation`**。每个确定连通块 $K_j$（几何为跨层二维并 $\bigcup_{(C, r) \in K_j} r$，按 16.6.3(4) 规范层-块 `unit_key` 排序）与每个确认悬空声明/悬空引脚接入点（面积对象几何为其顶层变换区域，纯点引脚几何为零维孤立点 `{"kind": "point", "p": label_pos}`，按 16.6.3(4) 悬空键排序；零维点违例仅当严格位于豁免 `region` 内部 $p \in \operatorname{int}(R_w)$ 时才被区域豁免命中，16.6.2）各自构成 **1 个已证实有位置违例单元**（主体有位置违例单元数为 $k + d_{\text{dang}}$）。
- **已知误报与漏报边界**：
  - *已知误报情形*：（1）抽象硬 IP 多同名电源引脚无内部电源网格时，应把连通断言写在负责桥接的父层或配置注明原因的豁免（16.6.4）；（2）单衬底工艺若未在 `connectivity` 中派生衬底，跨实例体端 `b` 彼此孤立会报断路，应由工艺库补齐衬底与 `stop`/`pin_map` 规则；（3）在有界深度检查层级（如 `check_level = 0` 或未展开该子结构的 `"auto"`）下，跨层走线若经过未标记 `check_flatten=True` 的普通通孔子结构，因不展开其内部几何会保守报 `unchecked`——可将轻量通孔阵列/连接辅助单元声明为 `@cell(..., check_flatten=True)`（16.5.1），或提高 `--check-level` / 以 `--check-level full` 运行；
  - *接受的漏报*：仅有一处附着在有效导体上的孤立网络（$k = 1, d_{\text{dang}} = 0$，如漏放 tap 的单块浮空阱）不触发 `assert_connected`，交由官方 DRC/LVS 签核；pin 渲染图形被负片部分切开但留存导体仍连通时不报断路，由 `warning:pin-render-cut` 提示。

## B.4 无位置断言与通用预期个数

B.4.1 **`param_match`（参数相符）**：

- **参数（支持两种原子形式）**：
  1. **直接值比对形式**：`assert_param_match(param_name, actual, expected)`——`param_name` 为说明用非空 `string`，`actual` 与 `expected` 为登记时按第 16 章 16.2.2 取快照的精确值（支持精确有理数、`string`、`bool`、`None`、元组/列表/字典，禁止含函数/闭包或不可比较的 `structure`/`selection`，否则登记期报 `E16-2`）；
  2. **器件与网表实例参数比对形式**：`assert_param_match(device_name, param_name=None, *, target_netlist_dev=None, name=None, expect=None)`——将当前结构中 `device(device_name, ..., params=...)` 登记的生成期参数快照，与沿放置路径 $\pi$ 按第 13 章 13.3.4 优先级（**外层最近显式 `place(..., devmap=...)` 优先 → 入口根绑定 `devmap` / 器件 `netlist_dev` → 叶放置 `place(..., inst=...)`**）唯一解析出的目标网表器件有效参数逐项比较（第 14 章；按被比对参数键名确定唯一读取路径：**当被比对键名为精确字面串 `"count"` 时读取目标网表器件的 `.count`（离散正整数并联份数），其余键名一律按 `.params[key]` 惰性读取**（运行时类型为 `num`），均与快照中的 `int`/`num` 按第 2 章 2.5.3 跨类型数学值判等 `==` 比较；指定 `param_name` 时仅比该项，省略时比对 `params` 快照中的全部键）：
     - **一对一关联**：直接逐键比对；若放置路径未给出网表对应或网表实例不含对应参数，报 `unchecked` 并附诊断；
     - **多对一关联（如 4 个单管并联单元共指网表中 `.count` 为 4 的器件，13.3.4）**：单单元内调用器件比对形式时，直接将本放置的 `params` 快照与该网表器件有效参数逐键比对（不猜测隐式聚合）；跨单元的归约参数（如并联总数或总宽）必须在父层改用形式 1 显式写出归约后的期望比对，并联总数取 `.count`，跨层级的整路总数由调用方显式相乘，例如 `X1.count * X1.devices["C0"].count`；
     - **一对多关联（单个 `device` 关联多个网表器件，13.3.4）**：必须通过可选参数 `target_netlist_dev` 指定本次比对的唯一目标网表器件；若关联目标数 $> 1$ 且省略 `target_netlist_dev`，因无唯一期望值而在检查期报 **`unchecked`**（诊断“一对多器件关联缺少明确比对目标”，绝不猜测配对）；
- **选择范围**：`self`（直接值形式仅依赖登记快照；器件比对形式结合放置路径上的网表对应）；
- **`selected` 计数**：直接值形式恒为 `1`；器件比对形式为实际参与核对的参数键数（缺网表对应或一对多未指定目标时按第 17 章 17.3.3 标为未知并进 `unchecked`）；
- **违例点集与计数**：无位置违例（无几何点集，不可被带 `region` 的豁免命中）；每有一项参数不满足精确相等 `actual == expected`，产生 `1` 个无位置违例单元，并按第 16 章 16.6.3 第 4 级赋予唯一判别键 `(器件规范身份, 参数键名)`（确保同一器件的 `w`、`l` 同时不符时全序唯一，绝不平局）；
- **证据窗口、离线自包含快照、检查期延迟网表诊断（`E14-6`、`E14-7` 与延迟适配器诊断）与“未检查”依赖边界**：
  - 不依赖掩膜几何与连通图（除非路径经过透传放置，按 16.1.4 报 `unchecked`，或缺少唯一网表对应）；
  - **离线自包含执行**：独立检查器执行器件比对形式时直接消费 `check-evidence.json` 中的规范性必填字段 **`netlist_snapshots`** 与 **`lenient_netlist_rounding`**（第 17 章 17.5.1 第 8 项），无需外部 `netlist_map` 目录或外部 `eval-report.json` 仍在宿主磁盘上；若顶层缺失 `lenient_netlist_rounding` 或存在顶层/子层网表绑定而对应 `netlist_snapshots` 缺失、不完整或校验失配，按 17.7.1 报 `invalid_evidence`（退出码 `4`）；
  - **检查期延迟网表诊断（`E14-6`、`E14-7` 与延迟适配器诊断）**：若被比对的网表参数或 `.count` 在求值生成期从未被读取（因此求值成功并产出有效 GDS），但在检查期（含离线检查）由 `assert_param_match` 首次读取并引发延迟网表诊断——包括（a）**`E14-6`**（参数或倍率因子无法确定）、（b）**`E14-7`**（未声明方言时参与标准方言在读取该参数时给出不同结果），或（c）**延迟适配器诊断**（如附录 G G.8 / 附录 H H.8 的非正整数倍率因子或附录 G G.5.3 的按需变体分歧）——检查器**不得**撤销或覆写已有有效 GDS、结构清单、检查证据与求值报告（`status = "ok"`），亦**不得**静默忽略或虚构 `satisfied`/`unchecked`，而必须按第 14 章 14.1.4、14.3.5、14.4.1 与第 17 章 17.3.1(3)、17.7.1 **保留原始错误码或适配器诊断标识**（指出网表文件、行号、实例路径、失败参数或方言分歧明细及触发的 `assert_param_match` 位置），以退出码 `1` 中止受影响检查顶层（仅该顶层置 `completed = False`、`completed_instances = 0`、`unvisited_instances = expected_instances`、四态 `state_counts` 保留标准四键全零，同次运行其余健康检查顶层保持 `completed = True` 与真实计数）。
- **已知误报与漏报边界**：
  - *可能误报情形*：（1）黑盒自定义参数的单位——适配器已把已知几何参数统一换算为 μm（长度）、μm²（面积），计数保持原值，因此已知的 `w`、`l` 可直接与版图尺寸比对；但黑盒自定义参数默认保留网表求值后的数值，只有模型接口明确说明单位时才换算，不按参数名猜测，直接与 μm 尺寸比对可能因单位不同而报告；（2）工艺离散网格取整——若设计有意将网表连续值经 `ceil(x, grid)` 离散到工艺网格后再生成器件，直接比对取整后尺寸与未取整网表值会报误报，调用方应比对规划的设计原值或显式传入取整后的期望值；（3）多对一并联单元把局部单管的参数与网表器件的原始倍率参数（`.params["m"]`）或并联份数（`.count`）直接比对必报不符，应仅在单元内比对单管一致参数、在父层用形式 1 显式核对并联总数；
  - *接受的漏报*：仅核对显式声明的参数项，不保证未列出的寄生或工艺默认模型参数一致（全局器件参数比对交官方 LVS）。

B.4.2 **`assert_count`（选择条件预期个数）与通用 `expect=N` 修饰**：

- **参数**：`selection`（任意第 16 章 16.3 节合法选择条件表达式，可为 `geometry`、`device`、`pin` 或 `net` 任一子类别）、`expect`（非负离散整数 `int` 且 `expect >= 0`，传入负数或非 `int` 类型如 `2.0` 在登记期报 `E16-2`）、可选仅限关键字 `name=None`；
- **选择范围**：由 `selection` 内部各叶节点的 `own`/`self`/`final` 范围决定，按第 16 章 16.3.2 沿选择树传播全部依赖；
- **`selected` 计数**：
  - 当选集未受看不透内容影响时，给出精确数量 `selected_exact`：对象子类别（`device`/`pin`/`net`）等于对象集合元素个数，几何子类别（`geometry`）等于正则区域 $R$ 的几何连通块数 `len(R.components())`；
  - 当选集受看不透内容影响时：（a）有限对象集合（`device`/`pin`/`net`）给出精确区间 $[|S_{\text{must}}|, |S_{\text{may}}|]$；（b）**几何连通块数或电气连通块数**只要受不确定区影响即标为 `unknown`，**不给出上下界**，绝不用 `0` 冒充未知；
- **违例点集与计数（0.2 沿用收窄判据）**：无位置违例；未受不确定影响时，当且仅当 `selected_exact != N` 产生 `1` 个无位置违例；受不确定影响时：
  - **有限对象集合（`device`/`pin`/`net`）**：仅当 $N < |S_{\text{must}}|$ 或 $N > |S_{\text{may}}|$ 时产生已证实无位置违例（同时列出未检查范围），当 $|S_{\text{must}}| \le N \le |S_{\text{may}}|$ 且 $|S_{\text{must}}| < |S_{\text{may}}|$ 时报 `unchecked`；
  - **几何连通块数与电气连通块数**：只要选集受不确定区影响，**直接报 `unchecked`，不给出上下界，也不据此判定 `expect` 违例**（验收反例见第 16 章 16.4.4 例 3、例 4）。通用 `expect=N` 修饰套用于 B.2–B.4 任意其他类别时适用同一规则；
- **证据窗口与“未检查”依赖边界**：随 `selection` 内部各节点按 16.3.2、16.4.3–16.4.4 传播（含窗口外连通桥接对 `sel.net` 的依赖）；
- **已知误报与漏报边界**：
  - *可能误报情形*：对 `geometry` 选择条件使用 `expect=N` 时，若两块原本分开画的图形在最终版图中发生相邻共边或重叠合并，区域合并后几何连通块数会从 `2` 降为 `1`，导致 `expect=2` 误报！统计逻辑实体数量（晶体管个数、引脚个数、网络个数）应一律使用对象选择条件（`sel.self_devices`、`sel.self_pins`、`sel.self_nets`），而非几何选择条件；
  - *接受的漏报*：仅核对基数相等，不校验被选对象的具体位置或顺序（漏掉 A 却多出 B 时总数仍为 `N`）；几何与连通计数受不确定区影响时直接报 `unchecked`（0.2 不做基数界部分证明）。

## B.5 0.2 明确不收录的候选类别说明（资料性）

基于原子检查、不纳入工艺专用组合规则与宁愿漏报而不误报的设计边界，以下候选断言类别**不收录**为 Laylark 0.2 内置断言类别：

1. **`body_net`（同阱体端同网）与 `well_tap`（阱必须接 tap）**：阱与衬底（例如由 `chip_bounds() - NWELL` 派生的衬底，第 15 章）由 PDK 列入连通规则表，器件生成器用普通 pin 放置体端 `b`后，“同阱两体网冲突”已由原子断言 `assert_isolated` 完全覆盖（实测证实零误报全检出）；而孤立无他处声明的浮空阱漏 tap属工艺专用规则，明确交由官方 DRC/LVS 签核，不再单设专用类别。
2. **`port_label`（基于 GDS `TEXT` 文字的端口标签断言及其 R/F/G 候选）**：放置 pin 时由工艺实现渲染图形与标签，本语言不检查 GDS 标签能否被特定外部 LVS 工具认出；端口三态健康检查属可选资料性草案（第 13 章 13.5、第 17 章 17.4）。
3. **`pin_covered`（作为独立内置断言类别）**：要求引脚声明区域 100% 被金属覆盖的独立类别 `pin_covered` 不予收录：由于本规范确立了“允许负片切割引脚、切后留存图形仍算引脚、仅切掉注册点算端口丢失”的语义，若对所有引脚强制施加 100% 全覆盖断言会在合法的负片修边引脚上制造直接误报，且引脚接入点的有效导体附着已由 `assert_connected(sel.self_pins(...))` 覆盖。因此本附录不将 `pin_covered` 单列为独立内置断言类别。
4. **`wide_space`（宽金属分段间距）与电位相关间距变体**：分段宽度表、端头/平行长边与同/异电位差异间距均属工艺专用组合规则，不进原子内置集合；早筛仅用无条件保守下界，余交官方 DRC。
5. **抽象硬 IP 内部连接声明与排除指定实例的专用 `keepout`**：抽象硬 IP 不增设专门语言机制；已知误报以 `assert_keepout` 的 `scope`（第 16 章 16.4.5）、精确区域差（禁布区减去接入区）或注明原因的普通豁免（第 16 章 16.6.4）处理。
6. **网表器件全部被关联的完整性断言**：属全局电路拓扑与 LVS 完整比对职责，在局部模块或纯版图单元上易误报，0.2 不内置（可由工具级覆盖统计或最终官方 LVS 核对）。
