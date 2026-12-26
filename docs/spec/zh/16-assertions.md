# 第 16 章　断言、检查器与豁免

本章规定 Laylark 断言的声明登记与实例衍生模型、放置路径段与参数变换、断言参数快照与实参求值期只读守卫、断言命名规则、选择条件命名空间 `sel` 与封闭代数、违例闭点集与计数、四种结果的优先次序、依赖型“未检查”与相容连法判据、区域避让断言 `assert_keepout`（其余 10 类内置断言细则见规范性附录 B）、统一检查层级 `check_level`（`0` / `<k>` / `"auto"` / `"full"`）与 `@cell(..., check_flatten=False)` 逐边展开计费及截断稳定性语义、缓存等价验收以及豁免匹配。报告内容要求见第 17 章。

**0.2 的规范范围**：本章规定的通用断言与豁免机制、预声明选择条件命名空间 `sel`（`type(sel) == "selection_namespace"`）、全部 **11 个内置断言函数**——`assert_keepout`（16.4.5）、`assert_width`、`assert_space`、`assert_enclosure`、`assert_symmetric`、`assert_inside_ring`、`assert_area`、`assert_isolated`、`assert_connected`、`assert_param_match`、`assert_count`（规范性附录 B）——及 `waiver`（16.6），连同检查器的统一检查层级 `check_level`（`0` / `<k>` / `"auto"` / `"full"`）与 `@cell(..., check_flatten=False)` 逐边展开规则（16.5.1），**全部属于 Laylark 0.2 规范性一致性要求**，上述名字均默认预声明于 0.2 预声明名字块中（不再设 `--draft-assertions` 开关；早期草案名 `assert_short`、`assert_open`、`assert_same_net` 已废弃，未遮蔽引用报 `E3-1`，在 `waiver(cls=...)` 中使用旧类别名 `"short"`/`"open"`/`"same_net"` 报 `E16-4`）。第 13 章 13.5 与第 17 章 17.4 的顶层端口三态健康报告仍属可选资料性草案。

## 16.1 断言标注、检查顶层与断言实例

16.1.1 **先声明、最后统一检查与原子检查定位**：Laylark 中的断言语句在活动 `@cell`（或其辅助函数）执行时于当前逻辑生成上登记一条**断言标注**，成功后返回 `None`，不影响输出 GDS（不在活动 `@cell` 上下文或处于禁止求值期执行断言语句报基本错误 `E3-6`，第 3 章 3.4.5、3.5.2）。全部 GDS 输出生成之后，检查器（第 0 章 0.5.1）在最终版图（或 16.5.1 非 `"full"` 检查层级下的分层展开视图）上对目标断言实例执行统一检查。标准内置的 **11 个断言类别**由检查器**原生实现**，仅包含原子几何、连通、参数与基数检查，不放工艺专用的组合规则（`assert_keepout` 见 16.4.5，其余 10 类见规范性附录 B）。用户模块与工艺实现只能提供层、器件类别和规则数值，**不能**用语言代码定义新的断言类别（避免检查器成为第二个解释器）。断言检查是设计意图级的早筛与防线（特别是回读顺序依赖的防线，第 9 章 9.5.1），遵循**“宁愿漏报，不要误报”**原则，绝不替代官方 DRC 与 LVS 签核。

16.1.2 **检查顶层与最终版图（第 11 章 11.5 节）**：

- **默认逐输出根检查与显式选顶**：入口通过入口级 `place(s)` 写出几个输出根，检查器**默认将每一个输出根各自作为一次检查顶层 $T$，分别展开最终版图并各出一份独立的断言检查结果**（不再要求在配置中指定；单 cell 测试入口以该唯一目标结构作为默认检查顶层，第 5 章 5.6.3、5.7.2）。需要时，调用方仍可在检查配置中显式只选其中一个检查顶层；当按结构名选定且该名由多次标注语义不等的生成合并而成时，按第 11 章 11.5.1 报基本错误 `E11-6`，必须改用结构清单给出的唯一逻辑根标识；
- **最终版图 $F$** 定义为从当前检查顶层 $T$ 展开全部放置引用（含上层压入图形与外部 GDS 图形）后在 $T$ 局部坐标系下的完整图形集合（包含逻辑运行时层视图中的非输出特殊层如阻挡层，第 9 章 9.1.3）；
- 从 $T$ 不可达的结构（包括一切试生成结构，第 5 章 5.5.2）不产生任何断言实例，不在以 $T$ 为检查顶层的该次检查之内；与 DRC/LVS 选 `top cell` 的逻辑一致，单独一个子结构在孤立状态下存在的违例（例如两个分离导体），若在 $T$ 中被上层金属合法桥接而消失，则以 $T$ 为检查顶层时不构成违例（若该子结构同时作为另一个输出根写出，则在以它自己为检查顶层的那一份独立检查结果中照常按孤立上下文检查）。

16.1.3 **断言实例的身份与放置路径段**：一个断言实例由二元组 `(标注身份, 放置路径)` 唯一确定：

- **标注身份**：三元组 `(逻辑生成标识, 断言语句源码位置, 断言执行序号)`，其中：
  - `逻辑生成标识` 区分经第 11 章 11.3.3 同名合并后的每一次独立逻辑生成（父放置始终指向它自己放置的那一次逻辑生成）；
  - `断言语句源码位置` 为四元组 `(root_id, 规范模块相对路径, 行号, 列号)`，取该断言调用表达式的起始位置。当断言或豁免写在辅助函数内时，该标注归属于执行调用时的活动 `@cell` 逻辑生成（`cell_source` 归属该活动 `@cell`），而其 `断言语句源码位置` 独立保留写下该调用语句的辅助函数所在模块词法位置 `(root_id, file, line, col)`，绝不覆写为 `@cell` 定义文件；
  - `断言执行序号` 为该条断言语句在本次逻辑生成内的零基执行序号（`0, 1, 2, ...`），从而同一循环或共享辅助函数内同一条语句的多次执行具有互异身份；
- **放置路径 $\pi$**：从检查顶层 $T$ 出发、逐级到达标注所属逻辑生成的放置段序列（$T$ 自身标注的路径为空序列 `()`）；每一放置段为四元组 `(放置语句源码位置, 动态放置序号, 阵列下标, flatten_copy)`，其中：
  - `放置语句源码位置` 为四元组 `(root_id, 规范模块相对路径, 行号, 列号)`，取父结构中该 `place(...)` 调用表达式起点（同样独立保留辅助函数词法位置），供人阅读与确定性排序；
  - `动态放置序号` 为该次放置在父结构当次生成中的第 8 章 8.2.5 动态放置序号：同一次生成里的全部 `place(...)` 调用按实际调用顺序编号，从 0 起，循环里的每次调用各有一个号，不按语句分别计数。例如 `for i in range(3): place(a)` 之后再 `place(b)`，四次调用依次是 0、1、2、3。
  - `阵列下标` 为 `(col, row)`（普通 `SREF` 恒为 `(0, 0)`；`cols × rows` 的 `AREF` 展开为 `cols * rows` 条互异路径，每个 `(col, row)` 各自衍生一个独立断言实例，例如 4×4 `AREF` 下的一条断言衍生 16 个实例）；
  - `flatten_copy` 为非摊平放置的哨兵 `-1`（或 `None`，排序时先于非负整数 `0, 1, ...`）或摊平复制的零基序号：当一次 `place(..., flatten=True)` 从被摊平结构中复制了多个下层 `SREF`/`AREF` 引用时，证据与放置路径段携带该次摊平的元素复制序号 `flatten_copy`（`0, 1, 2, ...`）以区分同一摊平调用复制出的不同引用分支（第 9 章 9.4.2），并参与 16.6.3 确定性全序排序。

16.1.4 **沿路径的参数变换、网络换名与透传放置处理**：

- **有效正交单位缩放路径**：当放置路径 $\pi$ 的每一段均属于第 8 章 8.1.5 的有效正交单位缩放放置时，断言标注中携带的全部几何参数（区域、窗口、矩形、对称轴等）按路径上各段变换（含 `AREF` 元素偏移 $P_0 + \text{col}\cdot\text{col\_step} + \text{row}\cdot\text{row\_step}$）从内向外复合变换至检查顶层 $T$ 的坐标系；全部本地网络名与引脚名按第 13 章 13.2.3 沿 $\pi$ 逐层复合换名，未在上层给出对应的本地网络自动绑定该实例路径前缀以在实例间保持独立；
- **经透传放置的标注**：只要放置路径 $\pi$ 上存在任意一段属于第 8 章 8.1.5 的透传放置（`mag != 1`、`angle % 90 != 0`、`abs_mag == True` 或 `abs_angle == True`），该断言实例无法按正交单位缩放路径复合，**优先于空选集规则直接判定为“未检查（`unchecked`）”**并附原因“路径含透传放置”（例如 `assert_keepout` 的禁布区快照为空时，`selected_exact` 仍填 `0`，但状态为 `unchecked`）。

16.1.5 **断言不会悄悄消失与未执行语句追踪**：任何语言处理步骤、优化缓存或装配过程均不得删除已登记的断言标注或擅自降低其严重度。要消除一条断言的违例，仅能通过源码可见的三种编辑：修改版图图形、修改断言语句或编写显式豁免。对于本次求值实际进入过的 `@cell` 定义体（含试生成与被调辅助函数）中绑定到内置断言函数但总执行次数为 `0` 的未执行分支断言语句，必须予以记录并在报告中报为“未执行”——每条未执行记录在检查证据中必须同时绑定所属逻辑生成标识 **`gen_id`**、`@cell` 词法定义来源 `cell_source` 与语句词法位置 `loc`（求值报告覆盖全部已进入定义体；各检查顶层报告先按本顶层可达逻辑生成集合的 `gen_id` 过滤、再按 `(cell_source, loc)` 聚合汇总，防止不相关输出根分支内的未执行语句误归属到当前检查顶层，第 17 章 17.2.6、17.3.2、17.5.1 第 5 项）。在非 `"full"` 检查层级（`check_level` 为 `0`、`<k>` 或 `"auto"`，16.5.1）下未求值的子结构断言实例必须作为独立“主动跳过子单元断言数”统计，绝不得静默抹除。

16.1.6 **引脚不隐含连通要求**：同一 cell 内同名 pin 的各次放置、以及一个 pin 渲染出的几块图形（第 13 章），可以在物理上互不连通；仅凭它们共用一个 pin 名，不产生任何连通性错误或断言违例。需要它们连通时，由使用者在相应层级显式调用规范性内置断言 `assert_connected`（附录 B B.3.2）：要求在子单元内部连通，就在子单元层级写断言；要求集成后连通，就在父层写断言。例如子单元左右两块 `VDD` 由父层电源环连接：子单元独立使用时两块分开是合法的，父层的 `assert_connected("VDD")`（或引脚选择形式 `assert_connected(sel.self_pins(name="VDD"))`）负责检查电源环有无漏接。

16.1.7 **连通证据来自工艺交付的连通规则表**：凡断言需要电气连通证据，检查器一律使用所绑定工艺实现经 `tech().connectivity` 交付、随检查证据一并交付的连通规则表（规则表本身由第 15 章定义，证据见第 17 章 17.5.1 第 7 项），不从其他模块绑定中猜测规则；`connectivity` 取 `BaseTech` 的缺省值 `None`（实现未覆盖，附录 I）时，依赖连通证据的断言实例报“未检查”（16.4.2 第 2 项（a））。只在一点相接的导体不合并、不连通（第 6 章 6.3.4“点接触”、第 15 章 15.3.2）；用 KLayout 交叉检查连通结果时须打开 `min_coherence`（第 6 章 6.3.4 注）。器件的体端 `b` 是普通 pin（第 13 章）：同一阱或衬底上的体端在跨实例间是否导通，由该连通规则表与最终版图几何决定，例如单阱 CMOS 工艺可在连通规则表中列入由 `chip_bounds() - NWELL` 派生的衬底（第 15 章）。复用这张表不预设 0.2 必须实现哪些连通类断言。

## 16.2 参数求值、登记快照、预期个数与断言名字

16.2.1 **两类参数与实参求值期只读守卫**：断言语句的参数严格分为两类：

1. **值参数**（如数值阈值 `d`、层值 `layer`、精确几何值 `region`/`window`、字符串、参数值等）：在执行断言语句的那一刻按第 3 章 3.4.2 从左到右求值，并立即按 16.2.2 取快照；
2. **选择条件参数**（`Selection`，16.3 节）：在执行选择构造器或集合运算时仅构造不可变的延迟表达式树（其内嵌的层值、窗口几何、过滤字符串等叶节点同样在构造时即取快照），在最终检查阶段由检查器求值。`assert_keepout`（16.4.5）只有值参数，其余接受 `Selection` 或层值简写的断言见附录 B。

**只读守卫的精确边界**：在断言与豁免调用之外单独求值 `sel.*(...)` 表达式只是纯值构造，**不开启**只读守卫；一旦确定进入内置断言函数（`assert_*`）或 `waiver(...)` 的实参求值期（覆盖全部位置/关键字实参表达式、`*args`/`**kwargs` 解包及期间调用的普通辅助函数），只读守卫立即生效：**严禁**执行任何放置或声明（报基本错误 `E3-6`，第 3 章 3.4.5），亦**严禁**原地修改在进入本次实参求值前已存在的任何未冻结可变容器（报基本错误 `E16-1`；已冻结值仍报 `E2-6`；本次实参求值内部新建的临时局部容器允许正常修改）；但**允许**执行只读版图与句柄回读查询（如 `region(...)`、`texts(...)`、`.bbox()`、`.pins`、`.anchors`，第 3 章 3.4.5、第 9 章）。断言与豁免登记成功后均返回 `None`。

16.2.2 **值参数登记快照与登记期静态/参数校验**：

- 登记断言标注（及豁免标注）时，解释器对全部值参数按第 5 章 5.3.1 相同的对象图算法取得不可变快照；其中 `Region` 等几何值**必须完整保留其精确规范轮廓，绝不得退化为外接矩形**（以保证 `blk - pins` 等非矩形区域语义准确）；
- 登记快照**绝不冻结**调用方原有的未冻结容器（第 2 章 2.6.4）：调用方在登记断言后继续修改原列表、字典或集合完全合法，不影响已登记的断言快照，也不受 `@cell` 复用缓存命中与否的影响；
- **登记期错误与主错误码优先级**：在求值实参内部普通语言表达式（如 `1 + "a"`）时发生的通用类型错误按第 2 章报 `E2-2`；一旦进入断言或选择条件构造函数的参数校验，凡在登记/构造期即可判定的参数类型不符、非法取值（如 `assert_keepout` 的非法 `scope`、距离阈值 `d < 0` 或 `width`/`space` 中 `d <= 0`）、非法层（如对非允许类别传负片层）、非法选择条件组合（16.3.1）或任意嵌套深度携带函数/闭包，**一律在登记期立即报唯一主错误码 `E16-2`**（豁免参数非法报唯一主错误码 `E16-4`；唯一的例外是 `assert_keepout` 的 `region` 无法区域化时，报与显式转换相同的错误，例如自相交多边形报 `E6-1`，以 16.4.5 第 1 项为准），不得静默降级为检查期的“未检查”。实参个数或关键字与签名不符按第 3 章报 `E3-8`，先于本条的参数校验。

16.2.3 **通用预期个数修饰（`expect`）**：除不带 `expect` 参数的 `assert_keepout`（16.4.5）外，规范性附录 B 的其余 9 类断言均支持可选关键字参数 `expect: int | None = None`（要求非负离散整数 `int` 且 `expect >= 0`；传入负数或非 `int` 类型——含 `num` 如 `2.0`——在登记期报 `E16-2`），另有独立的基数断言 `assert_count(selection, expect)`（`expect: int` 必填，附录 B B.4.2）。在检查每个断言实例时：

- 按附录 B 为该类别规定的唯一口径计算本实例选到的对象数 `selected`（特别地，`assert_connected` 的**字符串网名形式**按该目标网络在最终版图上的**电气连通块数**计 `selected`，而 **`pin` 选择条件形式**按选集命中的**引脚接入点个数 `len(S)`** 计 `selected`，附录 B B.3.2）；
- 若选集未受看不透内容或未展开子结构包络边界污染，则 `selected` 精确已知：当且仅当 `selected != N` 时在本实例的违例集合中**附加一个无位置违例**（计数 +1；主体断言本身无违例时，本实例仍因 `expect` 不符而报违例，除非该无位置违例被有效豁免匹配）；
- 若看不透内容或未展开子结构包络边界影响了对象计数：（a）对有限对象集合（`device`、`pin`、`net`），按 16.4.4(2) 的区间 $[|S_{\text{must}}|, |S_{\text{may}}|]$ 判定——仅当 $N < |S_{\text{must}}|$ 或 $N > |S_{\text{may}}|$ 时才附加已证实无位置违例（并列出未检查范围），当 $|S_{\text{must}}| \le N \le |S_{\text{may}}|$ 且 $|S_{\text{must}}| < |S_{\text{may}}|$ 时该 `expect` 检查项进入 `unchecked`；（b）对几何连通块数或电气连通块数（以及 `assert_connected(pin_sel)` 中目标引脚附着受不确定区影响而整条实例进入 `unchecked` 的情形，B.3.2），只要选集受不确定区影响，计数直接报 `unchecked`，不给出上下界，也不据此另判无位置 `expect` 违例（详见 16.4.4(2) 与附录 B B.3.2、B.4.2）。

16.2.4 **断言名字、动态唯一性、类内 `@cell` 定义身份与全树声明索引消歧**：任意断言调用均可带可选关键字参数 `name="..."`（位于签名的 `*` 之后，只能按名传入；省略时为 `None`）为该条断言起名，以便豁免按名字引用（16.6.1）：

- **字符合法性**：`name` 必须为非空 `string`，禁止包含空白字符及外部限定分隔符 `:`、`/` 与 **`@`**（否则登记时报 `E16-2`）。同时，下文全部带模块路径的限定豁免目标中，模块相对路径 `<rel_path>` 严禁包含 `:`（含 `:` 报 `E16-4`）；
- **单次逻辑生成内严格按动态登记判唯一（第 0 章 0.4.2 确定性）**：
  - 断言名唯一性**统一按单次 `@cell` 逻辑生成内实际执行的断言登记动态判定**——凡在同一次 `@cell` 逻辑生成内，任意两次断言登记产出了相同的本地断言名 `name`（无论来自同一循环语句、共享辅助函数还是不同语句），必须在第二次登记时立即报基本错误（`E16-3`）；
  - 当具名断言写在循环或被多次调用的共享辅助函数中时，允许使用动态格式化名字（如 `name=f"m1_space_{i}"`）；**写在互斥分支（如 `if`/`else`）中的两条不同断言语句各自使用相同字面名 `name="w"`，只要任意单次逻辑生成仅执行其中一支，即属于完全合法的源码，任何合规实现均不得在静态检查期将其拒绝**（实现仅可在不改变任何输入成败的前提下作等价提前优化）；
- **归属、`<CellName>` 定义身份与跨模块/跨挂载根外部限定名（六种严格互斥形态）**：在辅助函数中登记的具名断言归属于执行该调用时的当前活动 `@cell` 逻辑生成。其中 `<CellName>` 固定指该 `@cell` 的**源码定义名**（绝非受参数变化或 `gds_names` 改名影响的输出 `STRNAME`）：对模块顶层 `@cell` 为其源码函数名（如 `CORE`）；对 `BaseTech` 子类体内的类内 `@cell` 方法，**固定为生效 `@cell` 方法的源码定义类名加点号与方法名 `DefClass.Method`**（如 `"Sky130.NMOS"`；若子类继承父类未覆盖的类内 `@cell` 方法，`DefClass` 取实际定义该 `@cell` 方法体的祖先类名）。本 cell 内的豁免可直接用本地短名 `"<assert_name>"` 引用本 cell 的具名断言；上层豁免跨 cell、跨模块或跨挂载根引用下层具名断言时，使用下列**六种严格互斥、零歧义**的限定名语法（单元格来源标识与第 4 章 4.1.1 禁止 `/`/`@`/`:`/`.` 的 `root_id` 字符集完全一致；原 0.1 的 `package@version` 与 `::` 拼写已取消，不满足下述六种语法之一或出现空段/路径含 `:` 等一律报 **`E16-4`**）：
  1. **本 cell 内短名**：`"<assert_name>"`（不含 `:`、`/`、`@`）；
  2. **按 cell 名简写（不限根与模块）**：`"<CellName>:<assert_name>"`（恰含单个 `:`、不含 `/` 与 `@`，例如 `"CORE:w"` 或 `"Sky130.NMOS:gate_w"`）；
  3. **同挂载根内带模块路径限定**：`"./<rel_path>:<CellName>:<assert_name>"`（恰含两个 `:`、首段以 `"./"` 开头，`<rel_path>` 为相对写下该 `waiver(...)` 的词法模块所属挂载根 `caller_root` 的规范 POSIX 路径，以 `.lyk` 结尾，不含 `:`、`..` 越界或 `.git`，例如 `"./stages/core.lyk:CORE:w"`；登记时规范化并落盘为 `(caller_root, canonical_rel, <CellName>, <assert_name>)`，因 `root_id` 禁止 `.`，与其余形态零歧义，适合不可变库同根引用）；
  4. **跨挂载根局部槽位逻辑限定（推荐用于不可变库源码跨根豁免）**：**`"@<slot>/<rel_path>:<CellName>:<assert_name>"`**（首字符为 `@`、恰含两个 `:`；首段 `"@<slot>/<rel_path>"` 须满足第 4 章 4.3.2 跨根逻辑路径词法规则——`<slot>` 匹配 `[A-Za-z0-9_][A-Za-z0-9_-]*`，`<rel_path>` 为以 `.lyk` 结尾、不含 `:`/`..`/`.git` 的相对 POSIX 路径，例如 `"@util/via.lyk:VIA:min_enclosure"` 或 `"@pdk/sky130.lyk:Sky130.NMOS:gate_w"`，词法非法报 **`E16-4`**）。**登记期按局部挂载拓扑与 `load_overrides` 立即解析并落盘**：执行该 `waiver(...)` 时，解释器在写下该 `waiver(...)` 的词法模块上下文 `(caller_root, caller_file)` 下立即解析：
     - 取查找符号 `<lookup_sym>`：顶层 `@cell` 取 `<CellName>`，类内 `@cell` 方法 `DefClass.Method` 取定义类名 `DefClass`；
     - **优先单跳查 `load_overrides`**：按第 4 章 4.2.2 第 3 项，以 `(caller_root, caller_file, "@<slot>/<canonical_rel>", <lookup_sym>)` 先查文件级、再查根级重定向规则；命中 `(to_root, to_path, to_symbol)` 时，解析为规范目标 `(to_root, to_path, <resolved_CellName>, <assert_name>)`（顶层 `@cell` 取 `to_symbol`，类内 `@cell` 保留 `.Method` 后缀取 `f"{to_symbol}.{Method}"`），**跳过 `mounts` 查表与跨根 `_` 检查**；
     - **未命中 `load_overrides`**：在 `caller_root.mounts` 中查找 `<slot>`，缺失时报基本错误 **`E4-9`**；再检查 `<canonical_rel>` 是否含以 `_` 开头的私有路径段，若是报基本错误 **`E4-2`**；通过后解析为规范目标 `(caller_root.mounts[slot], canonical_rel, <CellName>, <assert_name>)`；
     - 解释器将上述解析得到的规范四元组 `(target_root_id, target_rel_path, <resolved_CellName>, <assert_name>)` 持久化写入 `check-evidence.json`（第 17 章 17.5.1、附录 E.3），使独立离线检查器无需 `mounts` 或 `load_overrides` 即可直接按规范来源三元组精确匹配（注：本解析不要求目标模块已被当前模块 `load`，也不提前要求目标断言存在——下游无匹配断言时按 16.6.2 正常判为 `unused = True`）；
     - **与实际定义来源精确匹配及缓存键追踪**：检查期匹配始终严格比对运行期逻辑生成的实际定义来源 `cell_source`（即真正写出该 `@cell` 定义体的文件与定义函数/定义类 `DefClass.Method`）。若经 `load_overrides` 改写后的 `to_symbol` 未覆盖该方法而是继承自另一文件中的祖先类，或目标路径指向仅做再导出（facade）的转接模块而非定义该 `@cell` 的文件，则解析出的规范三元组与运行期实际 `cell_source` 不一致，豁免不会跨文件/跨继承链隐式追踪并按 16.6.2 判为 `unused = True`（此时应直接指向实际定义该 `@cell` 方法体的祖先类与文件）。此外，生成子树内每一条形态 4 `"@<slot>/..."` 豁免的 `(waiver_root, waiver_file, raw_slot_target) -> resolved_target_or_error` 解析依赖均必须纳入 `@cell` 缓存键并在复用前以当前 `mounts` 与 `load_overrides` 重验（第 5 章 5.4.2 第 6 项），确保更改槽位映射或删除槽位绝不命中脏缓存；
  5. **跨挂载根按 cell 名简写（外部工具/顶层装配用）**：`"<root_id>:<CellName>:<assert_name>"`（恰含两个 `:`、首段不含 `/`、`@` 与 `.` 且匹配 `root_id` `[A-Za-z0-9_][A-Za-z0-9_-]*`，例如 `"pkg_a:CORE:w"`）；
  6. **跨挂载根带模块路径完全限定（外部工具/顶层装配用）**：`"<root_id>/<rel_path>:<CellName>:<assert_name>"`（恰含两个 `:`、首段不以 `@` 或 `.` 开头，按首个 `/` 拆分为 `root_id` 与相对该挂载根的规范 POSIX 路径 `<rel_path>`（以 `.lyk` 结尾、不含 `:`/`..`/`.git`），例如 `"analog_lib/stages/core.lyk:CORE:w"` 或 `"pdk_sky130/sky130.lyk:Sky130.NMOS:gate_w"`）。
- **基于全树可达断言声明索引的简称多义确定性处理**：在**任意 `check_level`**（`0`、`<k>`、`"auto"`、`"full"`，16.5.1）下，检查器在执行豁免目标解析与消歧、作用域 `path` 匹配、未使用豁免分类及 `max_hits` 配额竞争之前，**必须先在当前检查顶层完整可达逻辑生成 DAG 与完整展开放置树（包含未被几何展开的截断子结构子树）上建立完整可达断言声明索引**，严禁仅在当前已展开几何层内扫描断言声明。当豁免使用未带完整 `(root_id, rel_path)` 的简称（上述第 2 或第 5 项），且在该豁免向下完整放置子树内存在**两个及以上不同 `@cell` 定义来源**（三元组 `(root_id, rel_path, <CellName>)` 不同，即证据中的 `cell_source` 不同）同时登记了匹配该限定名的具名断言时，**不得**静默匹配全部或任选其一，检查器必须判定该豁免目标多义而使其失效（确定压制数为 `0`、归入“未使用（`unused = True`）”并报告全部冲突来源，要求改写为同根 `"./<rel_path>:<CellName>:<assert_name>"`、跨根槽位 `"@<slot>/<rel_path>:<CellName>:<assert_name>"` 或外部完全限定名 `"<root_id>/<rel_path>:<CellName>:<assert_name>"`）。

## 16.3 选择条件代数与封闭清单

预声明命名空间对象 `sel`（`type(sel) == "selection_namespace"`，`str(sel) == repr(sel) == "<sel>"`，布尔上下文中恒为真，不可比较、不可哈希 `E2-5`，禁止传入 `@cell` 实参 `E5-1`；仅公开 16.3.3 的 8 个基本构造器与 16.3.4 的 4 个标准转换函数共 12 个只读成员，访问其他属性报 `E2-11`，写属性报 `E2-6`）提供 0.2 规范性的选择条件构造接口（首版省去 `sel.nets_of` 与 `sel.foreign`，检查当前实例子树以外的图形用 16.4.5 `assert_keepout` 的 `scope="outside"`，第 6 章 6.4.7 同时公开 `Region.fill_holes()`）。

16.3.1 **封闭表达式树与强子类别检查**：选择条件是不可变的延迟求值领域值（内置类型名 `Selection`，`type()` 为 `"selection"`，不可哈希，不可比较，禁止传入 `@cell` 实参，第 2 章 2.1.3、2.1.7、2.5.5、2.7.1，第 5 章 5.2.2），由预声明命名空间 `sel` 中的基本构造器、标准转换函数以及集合运算符 `&`（交）、`|`（并）、`-`（差）组成有限表达式树。检查器仅对这棵封闭表达式树求值，绝不执行任意用户代码。每个选择条件节点在构造期具有唯一静态**子类别**，分为四类互不兼容的集合：

1. **几何选择（`geometry`）**：求值结果为检查顶层 $T$ 坐标系下的精确正则闭集 `Region`（及上下界与看不透影响来源）；
2. **器件选择（`device`）**：求值结果为本检查上下文中的器件实例集合；
3. **引脚选择（`pin`）**：求值结果为本检查上下文中经 `place(p)` 放置的 pin 接入点实例集合（按声明几何与逻辑层参与查询与连通附着，第 13 章 13.4.4、第 15 章 15.5.1–15.5.2）；
4. **网络选择（`net`）**：求值结果为本检查上下文中经换名后的有效顶层网络名集合。

运算符 `&`、`|`、`-` **只允许在相同子类别的两个选择条件之间使用**；不同子类别之间直接做 `&`/`|`/`-` 运算（例如几何选择与器件选择直接求交，或与非 `Selection` 值运算）在构造期立即报基本错误（`E16-2`），必须先经 16.3.4 的标准转换函数显式转换。

16.3.2 **三种基本范围与选择树真实依赖传播**：每个基本选择条件明确标明其求值范围属于以下三者之一：

- **仅当前结构自身直接放置（`own`）**：仅包含本断言实例所属结构 $S$ **自身直接放置**（含 `place(..., flatten=True)` 拷入 $S$ 的元素，**不含**未摊平子结构引用，即使子结构声明了 `@cell(..., check_flatten=True)` 亦不归入 $S$ 的 `own`）且经 $S$ 负片裁剪后留存的图形（经路径 $\pi$ 变换至 $T$ 坐标）；不依赖任何子结构内部内容或上层外部内容，在任意 `check_level`（含 `0`、`<k>`、`"auto"`，16.5.1）下亦精确已知；
- **自身子树内容（`self`）**：包含本断言实例所处子结构 $S$ 展开后自身及其全部后代子结构的图形、器件、引脚或网络声明（经路径 $\pi$ 变换至 $T$ 坐标），不包含上层或兄弟放置压入的外部内容；与放置上下文的外部掩膜无关，可按结构求值一次后变换复用；
- **最终版图（`final` / `final(window)`）**：整张最终版图 $F$（可选与经路径 $\pi$ 变换至 $T$ 坐标系的窗口 $W$ 求正则交；省略 `window` 时取整张最终版图 $F$，以支持父层闭合护环包围子结构器件等全域拓扑检查），包含上层压入图形及外部 GDS 图形；必须按每个断言实例独立求值。连通类证据及 `sel.net(...)` 固定以整张最终版图 $F$ 为连通图作用域。

**选择树的区间与依赖传播规则**：组合选择条件求值时，检查器**严禁**仅用某一叶节点的几何窗口替代整棵选择树的真实层、网络与范围依赖，而必须沿选择表达式树自底向上传播精确区间与不确定来源集合 $\mathcal{U}$：

- 每个 `geometry` 节点求值为区间三元组 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$，保证对一切相容物理实现恒有 $R^{\downarrow} \subseteq R_{\text{true}} \subseteq R^{\uparrow}$ 且 $R^{\downarrow}, R^{\uparrow}$ 均为合法正则闭集 `Region`（第 6 章 6.3.1）；其中 `sel.net(name, layer, window)` 与 `sel.region_of(net_sel, layer)` 分别从确定图 $G_{\text{known}}$ 与乐观图 $G_{\text{opt}}$ 读取连通块（因此即使 `window` 内层 `M` 几何不变，窗口外的通孔或不透明桥若可能使窗口内金属接入该网，其不确定来源仍完整传播进入 $R^{\uparrow} \setminus R^{\downarrow}$ 与 $\mathcal{U}$）；
- 几何节点集合运算统一采用第 6 章 6.3.1、6.4.1 的**正则集合运算**按单调/反单调规则传播（确保结果恒为精确 `Region`，自动消去一维共边与孤立点）：$(A \cap B)^{\downarrow} = \operatorname{reg}(A^{\downarrow} \cap B^{\downarrow})$、$(A \cap B)^{\uparrow} = \operatorname{reg}(A^{\uparrow} \cap B^{\uparrow})$；$(A \cup B)^{\downarrow} = \operatorname{reg}(A^{\downarrow} \cup B^{\downarrow})$、$(A \cup B)^{\uparrow} = \operatorname{reg}(A^{\uparrow} \cup B^{\uparrow})$；$(A \setminus B)^{\downarrow} = \operatorname{reg}(A^{\downarrow} \setminus B^{\uparrow})$、$(A \setminus B)^{\uparrow} = \operatorname{reg}(A^{\uparrow} \setminus B^{\downarrow})$；填洞节点 $\operatorname{fill\_holes}(A)$ 对应 $(\operatorname{fill\_holes}(A^{\downarrow}),\, \operatorname{fill\_holes}(A^{\uparrow}))$，其中 $\operatorname{fill\_holes}$ 即第 6 章 6.4.7 的 `Region.fill_holes()`（单调递增）；
- 每个对象子类别节点（`device`/`pin`/`net`）求值为有限集合区间 $(S_{\text{must}}, S_{\text{may}}, \mathcal{U})$，满足 $S_{\text{must}} \subseteq S_{\text{true}} \subseteq S_{\text{may}}$（`sel.devices_in(g)` 与 `sel.pins_in(g)` 分别对 $g^{\downarrow}$ 与 $g^{\uparrow}$ 求值；对象集合的 `&`/`|`/`-` 保持普通有限集合交、并、差运算并按单调/反单调传播）。

示例 1（窗口外通孔依赖）：`(sel.final(M, W) - sel.self(M)) & sel.net("VDD", layer=M)` 中，某片父层 `M` 金属位于 `W` 内，原本未接 `VDD`，但 `W` 外存在一条可能将其接到 `VDD` 的不透明桥。经上述选择树传播，左支在 `W` 内确定包含该片金属，右支 `sel.net("VDD", M)` 的下界不含该片而上界含该片（携 `W` 外不透明桥来源），交集自动得出 $R^{\downarrow} = \emptyset$、$R^{\uparrow} \neq \emptyset$，准确捕获窗口外连通依赖。

示例 2（几何正则交消去共边）：设 $A = [0, 1]^2$、$B = [1, 2] \times [0, 1]$ 均完全已知，在公共边端点 `(1, 0)` 声明一个有效点形引脚。求 `sel.pins_in(sel.region(A) & sel.region(B))` 时，几何节点交集按第 6 章 6.3.1、6.4.1 取正则交 $\operatorname{reg}(A \cap B) = \emptyset$（消去一维共边），最终选中 **`0` 个引脚**。

16.3.3 **基本选择条件封闭清单**：`sel` 命名空间提供下列全部 **8 个基本选择条件**（5 个几何条件、3 个对象条件；所有非法参数类型/取值在构造期报 `E16-2`；面积选择中传入空区域或零面积退化 `Box` 作为 `window` 时，与第 9 章 9.1.2 一致，直接短路返回空区间 $(\emptyset, \emptyset, \emptyset)$ 且不引入看不透污染）：

| 构造器 | 子类别 | 范围 | 参数与求值语义 |
| --- | --- | --- | --- |
| `sel.own(layer, window=None)` | `geometry` | `own` | 仅取本实例所属结构 $S$ **自身直接放置**（含 `flatten=True` 拷贝，**不含**未摊平子结构引用）且经 $S$ 负片裁剪后在 `layer`（按底层 `(L, D)` 编号，允许普通层与非输出特殊层 `L <= -1`，禁负片层）上的展开几何区间 $(R^{\downarrow}, R^{\uparrow})$；给出 `window`（`Box`/`Region`）时与变换后的窗口求正则交 |
| `sel.self(layer, window=None)` | `geometry` | `self` | 取本实例子树在 `layer`（按底层 `(L, D)` 编号，允许普通层与非输出特殊层 `L <= -1`，禁负片层）上的展开几何区间 $(R^{\downarrow}, R^{\uparrow})$；给出 `window`（`Box`/`Region`）时与变换后的窗口求正则交 |
| `sel.final(layer, window=None)` | `geometry` | `final` / `final(window)` | 取最终版图 $F$ 在 `layer` 上的几何区间 $(R^{\downarrow}, R^{\uparrow})$；给出 `window`（`Box`/`Region`）时与变换后窗口求正则交，省略 `window` 时取整张最终版图 $F$（允许父层闭合护环包住子结构） |
| `sel.region(geom)` | `geometry` | `self` | 将登记时刻快照的精确可区域化几何值 `geom`（`Box`/`Polygon`/`Region`）经路径 $\pi$ 变换至 $T$ 坐标作为常数区域 $(R_g, R_g, \emptyset)$ |
| `sel.net(name, layer=None, window=None)` | `geometry` | `final`（全图连通） | 将本地网络名 `name` 沿路径 $\pi$ 换名为顶层网名 $n_T$；下界取 $G_{\text{known}}$ 中所有带 $n_T$ 声明的电气连通块之几何并，上界取 $G_{\text{opt}}$ 中所有带 $n_T$ 声明的乐观分量之几何并（若某连通块短路同时带 $n_T$ 与他网仍计入）；省略 `layer` 时取各导体块二维投影之并，指定 `layer` 时按原始层 `(L, D)` 过滤（原始导体直接取该层块，派生导体仅当 `layer` 属于其第 15 章 15.5.1 $\operatorname{pos\_src}(C)$ 时取该导体块与该原始层区域之交），指定 `window` 时再与窗口求正则交；无连通规则时该节点进入 `unchecked` |
| `sel.self_devices(cls=None, body=None, net=None)` | `device` | `self` | 选中本实例子树中声明的全部器件实例；可选按器件类别 `cls`（`string`）、体端本地网络名 `body`（换名后匹配）或任一端子本地网络名 `net`（换名后匹配）过滤（多项同时给出取逻辑与） |
| `sel.self_pins(name=None, layer=None, direction=None, use=None, own_only=False)` | `pin` | `self` | 选中本实例子树中经 `place(p)` 放置的 pin 接入点实例（`own_only=True` 时仅选当前结构 $S$ 自身放置的 pin，不含子结构的 pin）；可选按本地引脚名、所属逻辑层（按底层 `(L, D)` 编号）、方向、用途过滤 |
| `sel.self_nets(name=None)` | `net` | `self` | 选中本实例子树中至少存在一条有效网络声明（含带面积 `shape` 的 `place(p)` 引脚声明，不含纯点 `label_pos` 引脚，第 15 章 15.5.1–15.5.2）的本地网络（沿 $\pi$ 换名至 $T$ 后去重）；可选限定单个本地网络名 `name` |

注：`sel.own(layer)` 专用于只检查当前结构本层自身直接绘制的走线或金属线宽/间距，避免子结构内部合法使用更窄规则的金属图形混入父层几何早筛；`sel.final(layer, window) - sel.self(layer)` 按点集求差，表达窗口内相对本结构子树**新增**的掩膜面积。要按放置子树归属禁止自身/外部/全局图形进入禁布区，用 `assert_keepout(layer, window, scope=...)`（16.4.5）。

16.3.4 **标准转换函数封闭清单**：`sel` 命名空间提供下列 **4 个转换函数**（原草案的 `sel.nets_of` 已省去），用于在几何与对象子类别之间转换或执行封闭拓扑转换（参数子类别不符在构造期报 `E16-2`）：

| 转换函数 | 输入子类别 → 输出子类别 | 求值语义 |
| --- | --- | --- |
| `sel.devices_in(geom_sel, mode="intersects")` | `geometry` → `device` | 选中本实例子树中所有器件区域 $G_d$ 与 `geom_sel` 满足指定关系的器件：`mode="intersects"` 为内部相交（`G_d.intersects(R)`），`mode="inside"` 为完全闭包含（`R.contains(G_d)`）；区间求值分别取 $R^{\downarrow}$ 得 $S_{\text{must}}$、取 $R^{\uparrow}$ 得 $S_{\text{may}}$（若某器件无有效区域则归入不确定并报告 `unchecked`） |
| `sel.pins_in(geom_sel, mode="intersects")` | `geometry` → `pin` | 选中本实例子树中**引脚声明几何**（第 13 章 13.4.4：有 `shape` 时取声明面积区域；纯点引脚 `shape is None` 时，正交路径下取精确有理点 `label_pos` 并按闭集点包含 `R.contains_point(p)` 判定 `"intersects"` 与 `"inside"`，非正交透传路径下取 15.5.2 的 `DBU` 网格闭有理位置包络 $E_{\text{op}}(p_{\text{reg}})$，以 $E_{\text{op}} \subseteq R^{\downarrow}$ 判定必选下界 $S_{\text{must}}$、以 $E_{\text{op}} \cap R^{\uparrow} \neq \emptyset$ 判定可能上界 $S_{\text{may}}$）与 `geom_sel` 满足指定关系的 pin，按 $(R^{\downarrow}, R^{\uparrow})$ 传播区间 $(S_{\text{must}}, S_{\text{may}})$ |
| `sel.region_of(obj_sel, layer=None)` | `device` \| `pin` \| `net` → `geometry` | 器件集合取各器件区域之并（对 `device` 传入非 `None` `layer` 在构造期直接报 `E16-2`）；引脚集合取各**带面积 `shape`** pin 声明几何之并（可选按逻辑 `layer` 过滤；纯点引脚无面积，贡献 `∅`，仅选到纯点引脚时结果为 `∅`）；网络集合取最终版图上各网络所连连通块之并（**具有与 `sel.net` 完全相同的全图连通 $(G_{\text{known}}, G_{\text{opt}})$ 及 $\mathcal{L}_{\text{conn}}$ 依赖传播义务**，在非 `"full"` 检查层级下同样须捕获未展开子结构中无引脚通孔、表级/规则级 `stop`/`within` 阻断层与子导体的不确定性并向一切外层选择树递归传播，严禁仅按 `self_nets` 子树声明跳过连通图依赖检查；可选 `layer` 按 16.3.3 `sel.net` 同口径过滤原始层） |
| `sel.fill_holes(geom_sel)` | `geometry` → `geometry` | 对 `geom_sel` 求值区间的上下界分别施加第 6 章 6.4.7 的 `Region.fill_holes()`：$(\operatorname{fill\_holes}(R^{\downarrow}), \operatorname{fill\_holes}(R^{\uparrow}))$，用于表达闭合保护环包围的内部区域；有缺口的环，其中央与外部连通，不被填上 |

16.3.5 **选择条件的文字写法**：与第 2 章 2.3.4 一致，程序内对任意选择条件值调用 `str()` 或 `repr()` 均返回固定占位字符串 `"<selection>"`，不暴露内部对象地址或实现私有 AST 节点名；诊断信息与检查报告（第 17 章）可直接展示选择表达式树的可读结构。

## 16.4 违例形式、四种结果与依赖型“未检查”

16.4.1 **违例闭点集与计数口径**：

- **有位置违例（positioned violation）**：每个有位置违例是由最终版图 $F$、连通规则与实例参数唯一决定的二维**闭点集**（正则区域、闭线段或孤立点，位于检查顶层 $T$ 的坐标系），绝不依赖实现如何将区域切分为 `BOUNDARY`（E3 H9）；
- **默认合并与计数规则**：除断言类别另有规定外（例如规范性附录 B B.3.2 中按电气连通块和悬空接入点逐项分列的 `assert_connected`），一个断言实例的全部有位置违例先取并集 $V = \bigcup_i V_i$，再按与第 6 章 6.3.4“点接触”相同的口径拆分为若干违例单元 $v_1, \dots, v_m$，该实例的有位置违例计数即等于 $m$：$V$ 的二维部分（$V$ 内部的闭包）按第 6 章 6.3.3 拆成几何连通块，每块一个单元；$V$ 中不属于二维部分的线段，共线且相连的合并为极大闭线段，每条一个单元；剩下的孤立点各为一个单元。只在孤立点处相接的部分不相连，各算一个单元，例如角对角相接的两块区域、端点相碰或交叉的两条不共线线段、只在一点碰到区域的线段；
- **无位置违例（positionless violation）**：无几何位置的违例没有点集，每一条独立构成一个违例单元，各计 `1`（例如 `assert_param_match`、`assert_count` 与附加的 `expect=N` 违例即属此类；`assert_keepout` 只产生有位置违例）；
- 单个断言实例的总违例数等于其全部有位置违例单元数与无位置违例单元数之和。

16.4.2 **四种结果与优先次序**：每个断言实例必须报告且只报告下列四种结果状态之一，严格按 **1 → 4 优先次序**裁决：

1. **`violation`（违例）**：本实例存在至少一个**已证实**（16.4.4）且**确定未被任何有效豁免压制**（16.6 节：未命中任何豁免，或在每条命中豁免中均已确定超出其 `max_hits` 配额，不含 16.6.3 仅因跨层跳过子断言或未检查候选配额竞争而压制状态未定的单元，亦不含 16.5.1 非 `"full"` 深度截断下单元身份或轮廓未稳定的候选违例）的违例单元；若本实例同时存在受看不透内容、未展开子结构边界或有限豁免配额竞争影响的未检查范围（例如 16.4.5 `assert_keepout` 中与 $U$ 完全隔离之外的未检查范围 $U$，或 16.4.4(1) `assert_isolated` 的已知短路块同时触及真实看不透乐观扩展），必须在报告中**并列列出该未检查范围**，不得隐藏（断言类别规定受影响时整体报 `unchecked` 或因 16.5.1 深度截断单元未稳定而保守报 `unchecked` 的，不产生混合结果，例如 16.4.4(1) 的 `assert_connected`）；
2. **`unchecked`（未检查）**：本实例不存在确定未豁免的已证实违例，但满足以下任一条件：（a）缺少所需工艺规则、连通规则，或在非 `"full"` 检查层级（16.5.1）下所需证据超出未展开子结构内容包络 `content_envelope`/接口声明所能证明的范围（含 16.5.1 第 4 项深度截断违例单元稳定性守卫）；（b）放置路径含透传放置（16.1.4）；（c）存在按 16.4.3–16.4.5 依赖判定落入未检查的几何、连通或选集计数范围（含已证实违例全部被豁免压制但仍存在非空 `unchecked_scope` 的情形，以及 16.6.3 有限 `max_hits` 豁免受跨层跳过子断言或 `unchecked` 竞争候选影响而无法确定是否压制剩余已证实违例的情形）；（d）检查阶段发生运行期内部求值失败（如依赖的 `chip_bounds()` 外框不可算，第 15 章 15.4.1）。凡报“未检查”者必须附非空的未检查原因与具体依赖来源，**绝不得**算作“满足”或“已豁免”；
3. **`waived`（已豁免）**：本实例无未豁免的已证实违例且无未检查部分，且存在至少一个已被有效豁免命中的已证实违例单元（报告附对应豁免及理由）；
4. **`satisfied`（满足）**：本实例全部检查已完成且违例单元数为 `0`。当选集为空（`selected == 0`，`selected` 的口径由各断言类别规定，`assert_keepout` 见 16.4.5）时，状态仍为 `satisfied`（带 `expect=N` 的，还须未违背该 `expect`），但报告必须如实标明 `selected = 0`（“空选集”）。

16.4.3 **“未检查”的依赖写法**：“未检查”的传播边界采用**依赖写法**。看不透的内容（第 0 章 0.6.22）包括：第 6 章 6.2.5 类别 P1/P2/P6/P7 路径、自相交多边形，以及有效变换含非 90° 整数倍旋转角的第 8 章 8.1.5 透传 `SREF`/`AREF`。有效变换只是 90° 整数倍旋转（含镜像）加正有理放大的透传引用看得透：其内容按精确变换（以检查顶层 $T$ 为层次根，同第 9 章 9.3.2 第 1 项）展开，与有效正交单位缩放放置一样计入层的上下界与确定连通图，与第 9 章 9.3.2 第 6 项的回读口径一致。下文 16.4.4 与附录 B 中与看不透图形并列的“透传引用”，都只指这类含非正交角度的透传引用。每项看不透内容 $u$ 对它所涉及的每一层 $L$ 具有唯一确定的有理保守包络 $B_{\text{op}}(u, L)$（取检查顶层 $T$ 的坐标系）：

- **看不透图形**：P2 圆端路径与 P6 无理斜向路径取第 6 章 6.2.5 规定的有理外框，自相交多边形取顶点精确有理外框，P1/P7 路径取全平面 $\mathbb{R}^2$；只对该图形所在的层 $L$ 计入；
- **含非正交角度的透传引用（本章自行定义，不引用第 9 章）**：对一条有效变换含非 90° 整数倍旋转角的透传 `SREF`（透传 `AREF` 的每个元素各作一项），令 $X_L$ 为所引用结构逐级展开后在层 $L$ 上的全部面积内容（其中的看不透图形与嵌套的看不透透传引用按本条取其包络）。$X_L$ 为空时，该引用对层 $L$ 不计入（例如旋转 30° 的宏只在 M1 上有图形，它对 M2 的贡献确定为空）；$X_L$ 含全平面包络时取 $\mathbb{R}^2$；否则 $B_{\text{op}}(u, L)$ 取顶点位于输出 `DBU` 网格上、包含 $X_L$ 经该引用及其上全部放置变换到 $T$ 后的精确像的最小轴对齐矩形。

**层的上下界**：对层 $L$（按底层 `(L, D)` 编号匹配，含别名，第 7 章 7.3.2）与最终版图中按放置来源选出的一组图形 $P$（例如 16.4.5 的三种 `scope`），下界 $L_P^{\downarrow}$ 为 $P$ 在 $L$ 上全部可精确区域化的面积图形（各取其所在 cell 负片裁剪后的结果，第 8 章 8.3）经路径变换至 $T$ 后的正则并；上界 $L_P^{\uparrow} = \operatorname{reg}\!\left(L_P^{\downarrow} \cup \bigcup_{u} B_{\text{op}}(u, L)\right)$，$u$ 取遍 $P$ 中对层 $L$ 计入的看不透内容。对一切与已知证据相容的物理实现，$P$ 在 $L$ 上的真实面积内容 $L_P$ 恒满足 $L_P^{\downarrow} \subseteq L_P \subseteq L_P^{\uparrow}$。

- **几何类断言的依赖边界**：几何类断言的依赖由其所涉各层的上下界决定（选择条件按 16.3.2 沿表达式树传播区间 $(R^{\downarrow}, R^{\uparrow}, \mathcal{U})$，包含一切嵌套的层依赖、显式窗口与 `sel.net` 连通依赖）；当某层上**仅有看不透内容而无已知几何**（$R^{\downarrow} = \emptyset$ 且 $R^{\uparrow} \neq \emptyset$）时，不得因 $R^{\downarrow}.\text{bbox}()$ 为 `None` 而丢失证据范围，应以 $R^{\uparrow}$（或无界 $\mathbb{R}^2$）保留未检查影响；位于无关层或对所涉断言不产生 $\Delta R = \operatorname{reg}(R^{\uparrow} \setminus R^{\downarrow}) \neq \emptyset$ 的看不透内容不得污染本实例；
- **连通类断言的依赖边界**：仅考虑位于第 15 章 15.5.3 定义的**连通相关层集合 $\mathcal{L}_{\text{conn}}$**（包含全部导体层、通孔层以及表级与规则级 `stop`/`within` 表达式读取的全部原始层）上的看不透图形、非正交透传引用（以及非 `"full"` 检查层级下在 $\mathcal{L}_{\text{conn}}$ 上非空的未展开子结构包络；位于无关层上的看不透图形或包络一律忽略）。对 `assert_isolated`，**无论是否指定了 `expect`**，只要已证实短路块或所选网络集合 $\mathcal{N}_{\text{sel}}$ 触及的任一连通块在 $G_{\text{opt}}$ 中发生乐观扩展/合并（$K^{\uparrow} \neq K$），或在 $G_{\text{opt}}$ 中存在至少一方属于 $\mathcal{N}_{\text{sel}}$ 的两个互异有效顶层网络新增汇入同一乐观分量，即产生 `unchecked_scope`（16.4.4(1)、附录 B B.3.1）；对 `assert_connected`，按 16.4.4(1) 双图确定块判据，仅当目标网络/引脚选集存在任意非确定附着或所附着连通块在 $G_{\text{opt}}$ 中发生扩展/合并（$K^{\uparrow} \neq K$）时才使整条实例进入 `unchecked`，远离目标网络连通块（含其接触通孔）与声明的孤立看不透图形不污染本实例。

示例：在五管 OTA 顶层的一处无关空闲区域放置一条 45° 斜向 `M4` 路径，该路径既不落在任何 `M1`/`M2` 几何断言的目标层与选择树区间内，也不与 OTA 的任何已知网络连通块在 $G_{\text{opt}}$ 中产生任何新增合并或附着，因此全部既有断言的“未检查”数均为 `0`。

16.4.4 **“与已知证据相容的所有连法”可判定判据、双图确定块与已知违例豁免边界**：任何违例单元仅在**与全部已知几何和全部看不透内容相容的所有可能物理实现下均必然成立**时，方称为**已证实违例（confirmed violation）**；除本条第 1 项明文规定的单调短路已知轮廓（`assert_isolated`）外，只要看不透内容可能改变该违例的成立性、独立身份或完整轮廓，即不得报为已证实违例或参与豁免配额消耗，而必须报为**“未检查”**。`assert_keepout` 的具体规则见 16.4.5；其余连通与几何断言按下列第 1–2 项判定：

1. **连通类断言的区间层运算、同谓词双图与双图确定块判据**：对连通相关层 $\mathcal{L}_{\text{conn}}$ 中的每一原始层与派生层表达式，按区间算术归纳构造下界（必有区域）与上界（最大可能区域）对 $(L^{\downarrow}, L^{\uparrow})$，保证对一切相容物理实现恒有 $L^{\downarrow} \subseteq L_{\text{true}} \subseteq L^{\uparrow}$ 且 $\operatorname{int}(L^{\downarrow}) \subseteq \operatorname{int}(L_{\text{true}}) \subseteq \operatorname{int}(L^{\uparrow})$：
   - **原始层 $L$**：取 16.4.3 对整张最终版图定义的层上下界，即 $L^{\downarrow}$ 为 $L$ 上全部可精确区域化已知图形之并，$L^{\uparrow}$ 为 $L^{\downarrow}$ 并上对 $L$ 计入的全部看不透图形与非正交透传引用的包络 $B_{\text{op}}(u, L)$；`chip_bounds()` 可算时其下界与上界均等于检查顶层外框区域；
   - **派生层与裁剪运算**（利用交、并、扩、缩的单调性与差集/`stop` 扣除的反单调性）：$(A \cap B)^{\downarrow} = \operatorname{reg}(A^{\downarrow} \cap B^{\downarrow})$、$(A \cap B)^{\uparrow} = \operatorname{reg}(A^{\uparrow} \cap B^{\uparrow})$；$(A \cup B)^{\downarrow} = \operatorname{reg}(A^{\downarrow} \cup B^{\downarrow})$、$(A \cup B)^{\uparrow} = \operatorname{reg}(A^{\uparrow} \cup B^{\uparrow})$；**$(A \setminus B)^{\downarrow} = \operatorname{reg}(A^{\downarrow} \setminus B^{\uparrow})$、$(A \setminus B)^{\uparrow} = \operatorname{reg}(A^{\uparrow} \setminus B^{\downarrow})$**（包括第 15 章 15.1.2/15.3.3 的表级导体 `stop` 扣除、通孔规则 `within` 求交与规则 `stop` 扣除：例如一条 45° `POLY` 路径跨过 `DIFF` 时，在 `sd = DIFF - POLY` 或 `stop={DIFF: POLY}` 的下界中扣除其上界包络，绝不把被 45° 栅极实际隔断的源漏误判为确定短路）；`grow`/`shrink` 分别作用于下界与上界；
   - **确定连通图 $G_{\text{known}}$ 与乐观连通图 $G_{\text{opt}}$（统一引用第 15 章 15.3.2–15.3.3 建边）**：
     - **$G_{\text{known}}$**：在全部有效导体与有效通孔的下界 $(C_{\text{eff}}^{\downarrow}, V_{k,\text{eff}}^{\downarrow})$ 上，直接按第 15 章 15.3.2–15.3.3 建边；
     - **$G_{\text{opt}}$**：在全部有效导体与有效通孔的上界 $(C_{\text{eff}}^{\uparrow}, V_{k,\text{eff}}^{\uparrow})$ 上，同样直接按第 15 章 15.3.2–15.3.3 建边，并为每条仅在上界新增的面积或边保留其贡献看不透来源集合 $\{u\}$（双图共用同一建边定义，当上下界相等时两图完全相同）；
   - **双图确定块与确定附着（闭合远端通孔经异层未知区桥接的完备定义）**：
     - **确定块（definite block）**：$G_{\text{known}}$ 的一个电气连通块 $K$ 称为**确定块**，当且仅当它在乐观连通图 $G_{\text{opt}}$ 中所属的唯一外包连通分量 $K^{\uparrow}$ 与 $K$ 拥有**完全相同的 `(导体标识, 单层规范 Region)` 块集合**（$K^{\uparrow} = K$）。注意：仅检查 $K$ 各层导体平面投影与不确定区不相交是不完备的——若一颗完全已知的通孔从 $K$ 的下层金属伸出到 $K$ 投影之外，并在上层金属的未知包络区与远端另一岛的已知通孔搭接，则 $K$ 本身虽不直接触碰上层未知包络，却会在 $G_{\text{opt}}$ 中经该已知通孔并入更大的 $K^{\uparrow} \supsetneq K$；以 $K^{\uparrow} = K$ 判定可充要地保证在一切相容物理实现下 $K$ 的真实连通分量恒等于它自己；
     - **确定声明与确定引脚接入点（definite attachment）**：一条网络声明（含面积 `pin`）或一个引脚接入点（含纯点 `label_pos` 引脚，第 15 章 15.5.2）称为**确定附着**，当且仅当它不处于非正交透传引用之下（注意：处于有效变换含非 90° 整数倍旋转角的非正交透传引用之下的纯点 `pin`，即使局部 `label_pos` 恰为 `(0, 0)` 使变换点为有理坐标，按 15.5.2–15.5.3 亦不进入 $G_{\text{known}}$，而以保持零维单点/一维线段/二维 `DBU` 矩形的闭集位置包络 $E_{\text{op}}(p_{\text{reg}})$ 在 $G_{\text{opt}}$ 中按闭集相交附着），在 $G_{\text{known}}$ 与 $G_{\text{opt}}$ 中按第 15 章 15.5.1–15.5.2 命中的连通分量集合完全相同，且所命中的每一个连通分量均为上述**确定块**（或**确定悬空**：在 $G_{\text{known}}$ 与 $G_{\text{opt}}$ 中命中的连通分量集合均为空集 $\emptyset$）；
   - **`assert_isolated`（单调增违例、已知轮廓豁免并存与所选网块数精确边界）**：设本实例的所选目标网络集合为 $\mathcal{N}_{\text{sel}}$（`nets=None` 取本子树全部有效电气网络，含纯点 `pin`；`nets=sel.self_nets()` 仅取含面积声明的网络，16.3.3）。**短路与乐观短路风险始终面向整张最终版图 $F$ 的全部互异有效顶层网络判定**（绝不因冲突另一方不在 $\mathcal{N}_{\text{sel}}$ 中而忽略）：在 `check_level = "full"` 下（或在非 `"full"` 检查层级下且已证实违例单元满足 16.5.1 第 4 项深度截断稳定性条件、不会被任何未展开子结构隐藏内容合并或改变轮廓/豁免配额时），若 $G_{\text{known}}$ 中某连通块 $K$ 同时附着了至少一个属于 $\mathcal{N}_{\text{sel}}$ 的网络与另一个互异有效顶层网络，其在 $G_{\text{known}}$ 中的已知导体投影并集按 16.4.1 拆分为**已证实违例单元**；**无论是否指定了 `expect`**，只要某个已短路块或 $\mathcal{N}_{\text{sel}}$ 触及块满足 $K^{\uparrow} \neq K$（须从 $G_{\text{opt}}$ 中 $K^{\uparrow} \setminus K$ 的真实连通边追踪远端通孔与异层未知来源，不得仅按二维投影邻域查找）、或在 $G_{\text{opt}}$ 中存在至少一方属于 $\mathcal{N}_{\text{sel}}$ 的两个互异有效顶层网络新增汇入同一乐观分量（含**未选网**经非正交透传纯点 `pin` 闭集包络乐观接入 $\mathcal{N}_{\text{sel}}$ 的确定块），均必须将贡献看不透来源（或未展开子结构放置）记入 `unchecked_scope`。**`selected_exact`（$\mathcal{N}_{\text{sel}}$ 触及的互异电气连通块数，绝不按 `pin` 数计）与 `expect` 的精确边界**：当且仅当 $\mathcal{N}_{\text{sel}}$ 自身集合确定、**本子树内属于 $\mathcal{N}_{\text{sel}}$ 的全部声明/`pin` 均为确定附着**，且 **$\mathcal{N}_{\text{sel}}$ 命中的每个连通块均满足 $K^{\uparrow} = K$**（注意：子图形包络仅落在已知同层无阻断导体块内部 $B_{\text{op}} \subseteq r^{\downarrow}$ 时并不改变上界块集，仍满足 $K^{\uparrow} = K$，只有伸出已知块边界、桥接他块或触及 `stop`/`within` 使乐观块集实际改变时才有 $K^{\uparrow} \neq K$；每个生成的 `content_envelope`（含 `overall` 与 `by_layer`）属第 17 章 17.5.1(1) 唯一必填包络证据字段，不再交付 `interface_summary`，离线检查器在执行任意 `check_level` 前必须按 17.5.1/17.7.1 对逻辑生成 DAG 自底向上校验 `content_envelope` 完整性，缺失、格式非法或漏包图形/子放置时立即报 `invalid_evidence` 退出码 `4` 拒绝，严禁静默缺省为空包络；在非 `"full"` 检查层级下，若已校验的必填 `content_envelope` 确证未展开子结构在 $\mathcal{L}_{\text{conn}}$ 各层无面积或其变换包络确证不改变 $K$，仍认定 $K^{\uparrow} = K$；若合法 `content_envelope` 某相关层为 `"unknown"` 或其包络足以使乐观块可能扩张/切割/桥接，保守标 `selected_exact = "unknown"`）时，`selected_exact` 为精确整数且 `expect=N` 正常比对（仅未选网 $n' \notin \mathcal{N}_{\text{sel}}$ 存在非确定乐观接入时不污染 $\mathcal{N}_{\text{sel}}$ 的 `selected_exact`；若此时 `expect` 不符则附加 1 个无位置违例，主状态升为 `violation` 并保留 `unchecked_scope`）；反之，只要**所选网 $\mathcal{N}_{\text{sel}}$ 自身**在本子树内含任意非确定附着（0.2 沿用不做跨网并集部分消解）、或其命中的任一块满足 $K^{\uparrow} \neq K$（含非 `"full"` 层级下合法包络为 `"unknown"` 或足以使乐观块改变而无法证明稳定），`selected_exact` 即标为 **`unknown`** 且不另产生无位置 `expect` 违例。`waiver(...)` 照常按稳定已证实违例在 $G_{\text{known}}$ 中的已知轮廓匹配压制；全部已证实违例被豁免压制但 `unchecked_scope` 仍非空时，按 16.4.2 主状态为 **`unchecked`**（不降为 `waived`）；
   - **`assert_connected`（网络名形式、引脚选集混网 `E16-2` 跨层级不漏报与收窄判据）**：
     - 对 `pin` 子类别 `Selection` 形式，在**全部 `check_level`（`0`、`<k>`、`"auto"`、`"full"`）**下均**必须先**基于完整引脚声明与 `netmap` 层次（含 `AREF` 逐元素映射及未展开子结构已登记的 `pin` 声明）求选集区间 $(S_{\text{must}}, S_{\text{may}}, \mathcal{U})$ 并校验确定下界 $S_{\text{must}}$ 的有效顶层网络集合 $N_{\text{must}}$（不得因存在未被 `target` 选中的其他子层引脚、因 `AREF` 阵列或因非 `"full"` 深度截断而跳过或漏检该检查）：若 $|N_{\text{must}}| \ge 2$（**确定混网**），在检查期立即报基本错误 **`E16-2`**（主位置取该 `assert_connected` 调用表达式起点；命令行退出码 `1`，保留已生成的有效 GDS 与求值报告，仅当前检查顶层置 `completed = false`、四态计数全置 `0`，第 17 章 17.3.1、17.7.1）；若 $|N_{\text{must}}| \le 1$ 且 $|N_{\text{may}}| \ge 2$（仅乐观上界可能混网），不报 `E16-2`，整条实例报 `unchecked`（当 $|S_{\text{must}}| < |S_{\text{may}}|$ 时同步保留有限集合区间 `selected_interval = [|S_must|, |S_may|]`）；
     - 对字符串网名形式（目标顶层网在本子树内的全部有效网络声明与全部已放置 `pin`，**含面积 `pin` 与纯点 `label_pos` 引脚**；注意纯点引脚参与本电气附着检查，仅不计入 16.3.3 `sel.self_nets()` 对象选择器）或通过同网校验的 `pin` 选集形式（$S_{\text{must}} = S_{\text{may}} = S$，含纯点 `label_pos` 引脚）：当且仅当选集确定且目标的全部有效声明/所选引脚接入点均为**确定附着**时，直接在 $G_{\text{known}}$ 上精确判定（违例单元正常参与豁免匹配与 `max_hits` 配额；`expect` 在网名形式下比对电气连通块数，在 `pin` 选集形式下比对选中引脚接入点数 `len(S)`）；**否则整条实例报 `unchecked`** 并列出涉事看不透来源（不产出混合结果；`pin` 选集精确已知 $S_{\text{must}} = S_{\text{may}} = S$ 时保留 `selected_exact = len(S)`，但即使 `expect != len(S)` 亦**严禁**另叠加无位置 `expect` 违例；选集本身满足 $|S_{\text{must}}| < |S_{\text{may}}|$ 时 `selected_exact` 标 `unknown` 并输出 `selected_interval = [|S_must|, |S_may|]`，详见附录 B B.3.2）。
2. **几何类断言的区间证明与计数收窄**：
   - **单调几何类**：`assert_keepout` 见 16.4.5；`assert_enclosure`（对未触及 $\Delta R_{\text{inner}}$ 的确定内块 $c$，`encloses(R_outer↑, c, d)` 为假即已证实违例，`encloses(R_outer↓, c, d)` 为真即已证实满足，余为未检查）、`assert_inside_ring`（`fill_holes` 单调递增：$\operatorname{reg}(G_d \setminus \operatorname{fill\_holes}(R_{\text{ring}}^{\uparrow}))$ 为已证实违例，$\operatorname{reg}(G_d \cap (\operatorname{fill\_holes}(R_{\text{ring}}^{\uparrow}) \setminus \operatorname{fill\_holes}(R_{\text{ring}}^{\downarrow})))$ 为未检查范围，已落入 $\operatorname{fill\_holes}(R_{\text{ring}}^{\downarrow})$ 内的器件绝不受无关看不透图形污染）、`assert_area`（连通块扣洞面积在包含关系下单调递增：对确定选中的下界块 $c^{\downarrow}$ 及其所属上界包络连通块 $c^{\uparrow}$，$\text{area}(c^{\downarrow}) \ge \text{min\_area}$ 且 $\text{area}(c^{\uparrow}) \le \text{max\_area}$ 即确定满足；$\text{area}(c^{\uparrow}) < \text{min\_area}$ 或 $\text{area}(c^{\downarrow}) > \text{max\_area}$ 即已证实违例，按可证明独立的上界块至多计 1 个违例单元并保留 $c^{\uparrow}$ 包络保守豁免/未检查边界；介于两者之间或仅可能选中的未证满足块进入未检查范围，详见附录 B B.2.6）；
   - **空间局域化几何类（`assert_width`、`assert_space`、`assert_symmetric`）**：令 $\Delta R = \operatorname{reg}(R^{\uparrow} \setminus R^{\downarrow})$ 为目标选择的不确定区域。对 `width`/`space`，取影响邻域 $U_{\text{zone}} = \Delta R.\text{grow}(d)$（$\Delta R = \emptyset$ 时为空）：凡在 $R^{\downarrow}$ 上检出且与 $U_{\text{zone}}$ 完全不相交（$v \cap U_{\text{zone}} = \emptyset$）的违例分量，其所涉边对与遮挡/跨空隙区域在一切相容解释下均不变，判为**已证实违例**；凡触及 $U_{\text{zone}}$ 的候选违例及 $U_{\text{zone}}$ 与证据窗口相交部分进入**未检查范围**。对 `symmetric`，令 $U_{\text{sym}} = \Delta R \cup \operatorname{mirror}_{\text{axis}}(\Delta R)$：$\operatorname{reg}(V(R^{\downarrow}) \setminus U_{\text{sym}})$ 为已证实违例，$U_{\text{sym}}$ 涉及范围进入未检查范围；
   - **计数（`assert_count`、通用 `expect=N`、各类 `selected`）**：
     - **有限对象集合（`device`、`pin`、`net`）**：保留精确区间 $[|S_{\text{must}}|, |S_{\text{may}}|]$，仅当 $N < |S_{\text{must}}|$ 或 $N > |S_{\text{may}}|$ 时才报已证实 `expect` 违例（并列出未检查范围），当 $|S_{\text{must}}| \le N \le |S_{\text{may}}|$ 且 $|S_{\text{must}}| < |S_{\text{may}}|$ 时报 `unchecked`；
     - **几何连通块数与电气连通块数**：只要选集受不确定区影响（几何类存在与选集相关的 $\Delta R \neq \emptyset$；连通类目标网络/选集存在任意非确定块或非确定附着），**计数直接报 `unchecked`，不给出上下界，也不据此判定 `expect` 违例**。

验收示例：
- **例 1（全已知图精确边界）**：同网 `n` 下层金属 `[0, 2]^2`、上层金属 `[2, 3]×[0, 1]`、通孔 `[1, 2]×[0, 1]`，全场无任何看不透内容。全部声明与连通块均为确定对象，通孔与上层仅共边 `x = 2` 不内部相交，按 15.3.3 两图相同，`assert_connected("n")` 报**已证实 `violation`**（2 个违例单元）；
- **例 2（三岛部分可能桥接）**：同网 `A`、`B`、`C` 三岛在 $G_{\text{known}}$ 中互不相通，唯一不透明桥可能连 `A` 与 `B`。因 `A`、`B` 在 $G_{\text{opt}}$ 中合并为更大分量（$K^{\uparrow} \neq K$）而非确定块，整网 `assert_connected("n")` 报 **`unchecked`**，依赖写出该不透明桥；
- **例 3（非正交透传基数与纯放大对照）**：顶层目标层有已知方块 `[0, 1]^2`，另在原点放置 `angle = 30` 的透传引用（子块 `[5, 6]×[0, 1]`，旋转后是与已知方块分离、顶点含无理坐标的四边形；按 16.4.3，`dbu = 1` 时其包络为 `[3, 6]×[2, 4]`）。因 $\Delta R \neq \emptyset$ 影响目标几何选集，`assert_count(..., expect=2)` 报 **`unchecked`**。若改为只放大的正交 `mag = 2` 引用，它按 16.4.3 看得透，展开为分离的 `[10, 12]×[0, 2]`，选集精确为 2 个连通块，同一断言为 `satisfied`；
- **例 4（单条面积声明跨非正交透传派生导体一对多附着）**：顶层 `M` 放 `[0, 16]×[0, 16]` 附唯一 `net="n"`，唯一导体为 `M & X`。若 `X` 来自原点 `angle = 30` 的非正交透传子结构（子内含三块分离 `X` 矩形），则该声明在 $G_{\text{known}}$ 中无导体而在 $G_{\text{opt}}$ 中附着于包络块（非确定附着），故 `assert_connected("n", expect=3)` 整网与计数均报 **`unchecked`**，绝不按单条声明给出错误上界或误报 `expect` 违例（反之若 `X` 来自 `angle = 0, mag = 2` 的纯正交有理放大引用，按 16.4.3 它看得透，展开为三块确定导体，单条面积声明确定附着三块，报已证实断路违例而 `expect=3` 相符）；
- **例 5（四岛两桥分组）**：同网四个已知岛 `A`、`B`、`C`、`D` 各有声明，两处不透明桥分别触及 `A/B` 与 `C/D`。四块在 $G_{\text{opt}}$ 中均发生扩展（$K^{\uparrow} \neq K$），整网 `assert_connected` 报 **`unchecked`**；
- **例 6（孤岛旁非正交透传引用可能扩展轮廓）**：同网已知岛 `C = [0, 2]^2` 与远处 `x = 100` 的另一岛，`C` 旁在 `(2, 0)` 放置 `angle = 45` 的透传引用，其内有同层矩形 `[0, 2]×[0, 1]`（`dbu = 1` 时包络 `[1, 4]×[0, 3]` 与 `C` 重叠，使 $C^{\uparrow} \supsetneq C$），配合豁免窗 `[3, 4]×[0, 1]`。因 `C` 不是确定块，整网 `assert_connected` 报 **`unchecked`**，避免轮廓未定时错误执行豁免匹配或配额统计；
- **例 7（远端已知通孔经异层未知区桥接反例）**：已知 `M1` 两分离岛 `A = [0, 2]^2`、`B = [8, 10]×[0, 2]` 均附 `net="n"`；两颗**完全已知**的通孔 `V12` 位于 `[1, 2]×[1, 4]` 与 `[8, 9]×[1, 4]`（下端与 `M1` 内部重叠，上端伸出 `M1` 投影至 `y ∈ [3, 4]`）；而在 `M2` 层仅有一条包络为 `[0, 10]×[3, 4]` 的圆端 `P2` 路径（其在 `M2` 上的未知包络与 `M1` 两岛的平面投影 `y ∈ [0, 2]` 完全不相交）。在 $G_{\text{known}}$ 中 `M2` 下界为空，`A`、`B` 是两个只含 `M1` 的分离块；但在 $G_{\text{opt}}$ 中 `M2` 上界包络经两颗已知远端通孔把 `A`、`B` 并入同一分量 $K^{\uparrow} \supsetneq K$。按双图判据 $K^{\uparrow} \neq K$，`A`、`B` 均非确定块，`assert_connected("n")` 报 **`unchecked`**，绝不误报确定断路；
- **例 8（45° 透传子实例纯点 `pin` 在 `assert_isolated` 四种选集下的 `selected_exact` 与 `expect` 区分）**：顶层 `M` 放唯一确定导体 `[0, 2]^2` 标 `net="A"`，并以 `place(CHILD(), x=1, y=1, angle=45, netmap={"B": "B"})` 放置子结构 `CHILD`；`CHILD` 无任何面积图形（`M`/`S` 层面积 `content_envelope` 均为空），仅在局部 `(0, 0)` 放置纯点 `pin("B", layer=M, label_pos=(0, 0))`（或置于标记层 `S` 并配 `pin_map={S: M}`）。在非 `"full"` 层级（如 `check_level = 0`）与 `check_level = "full"` 下，$K = \{(M, [0, 2]^2)\}$ 均被证明满足 $K^{\uparrow} = K$，且 `CHILD` 纯点 `pin` 仅在 $G_{\text{opt}}$ 以点包络 `[1, 1]×[1, 1]` 闭集乐观附着于 $K$（`"full"` 依赖记该透传放置、点包络 `[1, 1, 1, 1]` 及引脚层 `M` 或 `S`，`check_level = 0` 记该透传放置）：（1）`assert_isolated("A")`（或 `assert_isolated(sel.self_nets())`）属**未选网 `B` 可能接入**：各层级均报 `status = "unchecked"`、**`selected_exact = 1`**（若附加 `expect=2` 则产出 1 个无位置 `expect` 违例，`status = "violation"` 并保留 `unchecked_scope`）；（2）`assert_isolated("B")`（仅选 `B`，所选网自身附着非确定）、`assert_isolated()`（默认全子树电气网络 `{"A", "B"}`）及 `assert_isolated(["A", "B"])` 均因**所选网集合含非确定附着的 `"B"`**（不做跨网并集部分消解），在各层级下均报 `status = "unchecked"`、**`selected_exact = "unknown"`**，且传入任何 `expect=N` 均不产生无位置违例；（3）**对照（区分内部包含不扩张、实际越界扩张、合法零面积包络与篡改必填 `content_envelope` 损坏）**：若 `CHILD` 虽含 `M` 层面积图形但其变换后 `DBU` 包络完全落于原已知块 `[0, 2]^2` 内部（且无 `stop` 切割），则 $M^{\uparrow} = [0, 2]^2 = M^{\downarrow}$ 仍满足 $K^{\uparrow} = K$，`"full"`（及必填 `content_envelope` 确证包络落于 `[0, 2]^2` 内的非 `"full"` 层级）仍得 `selected_exact = 1`；只有当 `CHILD` 的 `M` 层图形包络**伸出 `[0, 2]^2` 之外（或桥接他块 / 触及阻断层 / `bounds` 为 `"unknown"`）足以使乐观块几何可能扩张或合并（无法证明 $K^{\uparrow} = K$）**时，`assert_isolated("A")` 在对应层级下 `selected_exact` 才变为 `"unknown"`。离线证据中无面积层记 `overall: null`、`by_layer` 为空或 `bounds: null` 属合法零面积包络且保持 `selected_exact = 1`；若**删除、置假或低估篡改必填字段 `content_envelope`**（使其未能覆盖直接图形、特殊层图形、看不透包络或子引用变换包络），离线检查器必须按第 17 章 17.5.1/17.7.1 在运行前自底向上校验中立即报 `invalid_evidence`（退出码 `4`）拒绝，绝不得将其缺省为空包络或伪报通过。

16.4.5 **区域避让断言 `assert_keepout`**：类别名 `cls` 为 `"keepout"`，检查所选来源在指定层上的面积图形是否伸进禁布区。它取代早期草案的 `keepout(routing, blocked)` 与 `no_foreign`。

```python
assert_keepout(layer, region, scope, *, name=None)
```

1. **参数**：按 Starlark 规则绑定：`layer`、`region`、`scope` 可按位置或按名传入，`name` 只能按名传入。
   - `layer`：层值，按底层 `(L, D)` 编号匹配，含别名（第 7 章 7.3.2）；允许普通层和全部非输出特殊层（`L <= -1, 0 <= D <= 65535`，如阻挡层）。传入负片层（`D < 0`）或非层值报 `E16-2`。
   - `region`：禁布区，类型为 `Region`，或按第 6 章精确转为区域的 `Box`、`Polygon`；坐标为执行断言的 cell 的局部坐标。无法区域化时给出与显式转换相同的错误（例如自相交多边形报 `E6-1`）；其他类型报 `E16-2`。登记时按 16.2.2 取快照，保留精确轮廓，绝不退化为外接矩形。空区域与零面积 `Box` 合法（见第 4 项）。
   - `scope`：字符串 `"own"`、`"self"`、`"outside"` 或 `"global"`（第 2 项）；其他值或非字符串报 `E16-2`。
   - `name`：断言名字，按 16.2.4。
   - 本断言不接受选择条件，也没有 `expect` 参数；登记成功后返回 `None`。

2. **来源范围按放置归属划分**：设断言实例的放置路径为 $\pi$（16.1.3）。最终版图 $F$（16.1.2）中的每个面积图形都属于某个结构的一次展开出现；从检查顶层 $T$ 到该结构的放置路径 $\rho$ 称为该图形的**来源路径**（摊平放置拷入目标结构的图形归属目标结构的路径；外部 GDS 内部的结构按其放置段计）。`scope` 按来源路径选出来源 $P$：
   - `"own"`（仅当前实例自身直接放置）：$\rho = \pi$ 的图形（含在本结构内 `place(..., flatten=True)` 拷入的图形，**不含**未摊平子结构引用——即使子结构声明了 `@cell(..., check_flatten=True)` 亦不归入父实例的 `"own"`）；
   - `"self"`（当前实例及其子树）：$\rho$ 以 $\pi$ 为前缀（含 $\rho = \pi$）的图形，即本实例自身与全部后代的图形；
   - `"outside"`（当前实例子树以外）：$\rho$ 不以 $\pi$ 为前缀的图形，包括祖先结构自身的图形和兄弟实例的图形；同一 cell 的另一次放置（含同一 `AREF` 的其他元素）也按外部处理；
   - `"global"`（全局）：$F$ 中该层的全部图形。

   归属只看图形由哪一棵放置子树贡献，不按几何求差：在 `scope="outside"` 下，外部金属即使与本实例的金属完全重合，也会命中。负片只切本 cell 自己的图形（第 8 章 8.3.3），因此每个图形的来源路径唯一。执行断言的 cell 本身就是检查顶层（$\pi = ()$）时，`"outside"` 的来源为空，`"self"` 与 `"global"` 的来源相同。

3. **违例**：令 $R$ 为 `region` 经路径 $\pi$ 变换到 $T$ 坐标系后的精确区域（$\pi$ 含透传放置时，本实例按 16.1.4 报“未检查”），$(A^{\downarrow}, A^{\uparrow})$ 为来源 $P$ 在 `layer` 上的下界与上界（16.4.3）。
   - **重叠**：只有正面积的正则交才算伸进禁布区；仅共边或仅在角点接触不算违例（与第 6 章 `intersects` 的内部相交一致）。
   - **违例点集**：$V = \operatorname{reg}(A^{\downarrow} \cap R)$。没有看不透内容时 $A^{\downarrow} = A^{\uparrow}$，$V$ 就是来源图形与禁布区的全部正则交。
   - **未检查范围**：$U = \operatorname{reg}((A^{\uparrow} \cap R) \setminus V)$。
   - **违例单元与计数**：按 16.4.1 将 $V$ 拆成违例单元 $v_1, \dots, v_m$。与 $U$ 不相交（$v_i \cap U = \emptyset$）的分量是已证实违例单元，其存在、独立身份与完整轮廓在一切相容实现下不变（16.4.4）；与 $U$ 相交或相接的分量并入未检查范围，不报为已证实违例，也不消耗豁免配额。违例计数等于已证实违例单元数。
   - **结果**：按 16.4.2 裁决；存在未豁免的已证实违例且未检查范围非空时，两者并列报告。

4. **`selected` 与证据窗口**：`selected` 为 $R$ 的几何连通块数；$R$ 由登记快照精确决定，不受看不透内容影响。$R$ 为空时 `selected = 0`，实例为 `satisfied` 并标“空选集”。证据窗口为 $R$：只有对 `layer` 计入、且使 $U$ 非空的看不透内容才影响本实例，其他层或禁布区以外的看不透内容不污染本实例（16.4.3）。

5. **示例**（虚构层号与尺寸）：例 1 禁止外部实例在窗口内放入任何 M2；例 2 只禁止新增 M2 面积。

```python
from __future__ import laylark_0_2

M2 = layer(22, 0)  # 虚构层号

@cell(tech=BaseTech, name="sense_a")
def SENSE_A():
    win = box((0, 0), (8, 4))
    place(box((1, 1), (7, 3)), layer=M2)        # 本 cell 自己的 M2
    # 例 1：窗口内不得有来自本实例子树以外的 M2
    assert_keepout(M2, win, scope="outside", name="no_outside_m2")

@cell(tech=BaseTech, name="sense_b")
def SENSE_B():
    win = box((0, 0), (8, 4))
    place(box((1, 1), (7, 3)), layer=M2)
    own = region(M2, window=win)                # 图形放完后回读窗口内的自身 M2（第 9 章 9.1.4）
    # 例 2：窗口减去自身金属作为禁布区，检查最终版图
    assert_keepout(M2, win - own, scope="global", name="no_new_m2")
```

   在例 1 中，父层若恰好在该实例的 `(1, 1)–(7, 3)` 处再画一块完全重合的 M2，这块金属来自子树以外，仍报 1 个违例单元；父层金属只与窗口边界相接时不算违例。在例 2 中，完全重合处已从禁布区扣除，不命中；父层金属伸出 `(1, 1)–(7, 3)` 进入窗口的部分按它与 `win - own` 的正则交报告。例 2 的回读须写在本 cell 全部图形放置之后，否则之后放置的自身金属也会被当作新增面积报告；自身金属完全占满窗口时禁布区为空，实例为 `satisfied`（空选集）。

6. **已知误报与漏报（资料性说明）**：
   - *可能误报*：（1）禁布区覆盖了合法接入区时，接入走线会被报告；应从 `region` 中减去接入区，例如 `blk - p.shape`，其中 `p` 为相应的 pin 对象（第 13 章）。（2）抽象 IP 换成完整掩膜 IP 后，写在 IP 外层且取 `scope="global"` 的禁布断言会命中完整 IP 的内部金属。语言不为抽象 IP 增设排除机制：可把断言写在直接放置该 IP 的包装 cell 中并取 `scope="outside"`（IP 自身图形属于子树，不命中；包装 cell 自己的图形也不受检查），也可在换件时修改断言，或写普通豁免并注明原因、换件前集中复查（16.6.4）。
   - *接受的漏报*：只查伸进禁布区的面积，不查与禁布区之间的最小间距；`"self"` 不查子树以外的来源，`"outside"` 不查子树自身；例 2 的写法有意不报与自身金属完全重合的外部金属。

## 16.5 检查层级（`check_level`）、`check_flatten` 展开计费、截断稳定性与缓存等价

16.5.1 **统一检查层级 `check_level`、`@cell(..., check_flatten=False)` 逐边展开计费与截断稳定性（取代原 `screening`/`full` 双档 `check_mode`）**：合规检查器以统一规范配置项 `check_level` 控制几何展开深度与子结构断言求值范围（命令行参数统一为 `--check-level 0 | <k> | auto | full`，默认 `"auto"`；不再设 `--full`、`check_mode` 或 `all` 别名；报告根与各顶层 `tops[].summary` 均须显式标明生效 `check_level`，第 17 章 17.3.1）：

1. **三类 `check_level` 取值语义**：
   - **非负整数层级 `0`、`1`、`<k>`（$k \in \mathbb{Z}_{\ge 0}$）**：确定性有界深度展开层级。检查顶层 $T$ 自身处于深度 `0`（初始剩余深度预算为 $k$），沿未摊平结构放置树按本条第 2 项**逐边独立计费**展开结构几何，且**仅评估检查顶层 $T$ 自身登记的断言实例（$\pi = ()$）**；
   - **`"auto"`（默认层级，方案 B：自动展开深度策略由实现定义，第 0 章 0.2.2–0.2.3）**：面向日常自底向上组装早筛的默认层级。自动展开策略（如基于实例规模、几何复杂度或层依赖的自适应预算）由实现定义，但**必须**同时满足：（a）**强制展开下界**：至少展开检查顶层 $T$ 自身，以及从一切已展开父结构出发经 `check_flatten == True` 边可达的全部零代价子生成链（效果不弱于 `check_level = 0` 的必展开下界）；（b）**顶层评估范围**：仅评估检查顶层 $T$ 自身的断言实例（$\pi = ()$），按第 3 项完整统计全树 `skipped_subcell_assertions`；（c）**相对 `"full"` 的完全可靠性与深度截断稳定性**（第 4 项）；（d）**报告披露义务**：必须在检查报告中显式披露所采用的 `"auto"` 策略标识与版本、阈值/预算配置以及本次实际展开边界摘要（第 17 章 17.3.1）；
   - **`"full"`（完整复核层级）**：从检查顶层 $T$ 完整展开全部可达层次几何、网络声明与器件关联，对**全部可达断言实例**（含 $\pi = ()$ 与全部子结构实例 $\pi \neq ()$）按 16.1–16.4 完整语义逐一求值，此时 `skipped_subcell_assertions` 恒为 `0`。
2. **`@cell(..., check_flatten=False)` 的逐边独立计费展开规则**：在有界深度层级（非负整数 $k$，或 `"auto"` 的局部深度预算）下，从任意**已展开**父结构 $P$（剩余深度预算为 $b \ge 0$）沿一条未摊平结构放置边 $e: P \to G$ 下钻时：
   - **普通生成（`G.check_flatten == False`，含全部外部 GDS `gds_file` 导入结构）**：跨过边 $e$ 消耗 `1` 级深度预算——当 $b \ge 1$ 时展开 $G$ 自身直接放置几何，并以剩余预算 $b - 1$ 继续考察 $G$ 内部的下层放置边；当 $b == 0$ 时 $G$ **不展开内部详细几何**，在本次检查中作为**未展开子结构（截断黑盒边界）**，仅消费其已校验的必填 `content_envelope`（第 17 章 17.5.1(1)，不再交付 `interface_summary`）与完整声明树（已放置 `pin`、网络/器件声明、`netmap`/`devmap` 等），且**严禁穿透该未展开父结构 $G$ 去展开其内部深层标记了 `check_flatten=True` 的后代**；
   - **检查透明生成（`G.check_flatten == True`）**：跨过边 $e$ 消耗 **`0` 级深度预算**——即使父结构当前剩余预算 $b == 0$（例如 `check_level = 0` 下的检查顶层 $T$），检查器仍**透明展开 $G$ 自身的直接几何与接口声明**，并以**不变的剩余预算 $b$** 继续考察 $G$ 内部的下层放置边（因此 $G$ 内继续放置的 `check_flatten=True` 子生成仍以 `0` 代价链式展开，而 $G$ 内放置的普通 `check_flatten=False` 孙生成照常消耗 $b$ 并在 $b == 0$ 时停止展开）；
   - **`AREF`、透传放置、`place(..., flatten=True)` 与 `own` 归属不变式**：`AREF` 阵列放置与 `SREF` 适用完全相同的逐边计费规则，展开后仍完整保留每个 `(col, row)` 阵列元素的独立放置段身份、参数变换与网络/器件绑定（16.1.3–16.1.4）；有效变换含非 90° 整数倍旋转角的非正交透传引用即使目标 `check_flatten=True`，其面积几何仍按 16.4.3 计入非正交透传包络 $B_{\text{op}}$，穿过透传放置段的子断言在 `"full"` 下仍按 16.1.4 判为 `unchecked`；`check_flatten=True` **仅影响检查器的层级展开计费**，不改变求值期回读、输出 GDS 层次或图形的放置来源路径 $\rho$——子生成 $G$ 内的图形在父结构 $P$ 的 `sel.own(...)` 与 `assert_keepout(..., scope="own")` 中**仍不属于 $P$ 的 `own` 图形**（只有源码显式 `place(..., flatten=True)` 拷入 $P$ 的图形才属于 $\rho = \pi_P$，16.3.2、16.4.5）。
3. **非 `"full"` 层级的评估范围、全树子断言跳过统计与跨层级不变式**：
   - 在一切非 `"full"` 检查层级（`0`、`<k>`、`"auto"`）下，**即使全部或部分子结构已因 $k \ge 1$、`check_flatten=True` 或 `"auto"` 策略而展开了内部几何，检查器仍只评估检查顶层 $T$ 自身的断言实例（$\pi = ()$）**；
   - 在**全部 `check_level`**（`0`、`<k>`、`"auto"`、`"full"`）下，检查器在执行豁免目标消歧（16.2.4）、作用域 `path` 匹配、未使用豁免分类与 `max_hits` 配额竞争（16.6.2–16.6.3）以及跳过计数之前，**必须先在完整可达逻辑生成 DAG 与完整展开放置树（包含未展开黑盒子树及 `AREF` 的 `cols * rows` 元素重数）上建立完整可达断言声明与实例索引**；
   - 非 `"full"` 层级下，全部 $\pi \neq ()$ 的可达子单元断言实例（含 `check_flatten=True` 子结构内的断言实例，按 `AREF` `cols * rows` 展开重数计）统一作为**主动跳过子单元断言数 `skipped_subcell_assertions`**（及按语句汇总的 `by_statement[].skipped_count`，第 17 章 17.3.1–17.3.2）单独统计——**绝不**计入 `satisfied`、`violation`、`unchecked`、`waived` 四态计数，亦**绝不**混入异常中止产生的 `unvisited_instances`；同时每条语句的 `by_statement[].exec_count` 与 `summary.unexecuted_statements` 在同一检查顶层的所有 `check_level` 下**严格不变**。
4. **相对 `"full"` 的可靠性与深度截断违例单元稳定性守卫**：
   - **保留真实看不透部分确定规则**：对最终版图中真实存在的看不透图形与非正交透传引用（在 `check_level = "full"` 下亦不可精确区域化），继续严格按 16.4.3–16.4.5 与附录 B 报告确定违例部分与 `unchecked_scope`；
   - **非 `"full"` 深度截断稳定性条款**：在非 `"full"` 层级（`0`、`<k>`、`"auto"`）下，未展开普通子结构（`check_flatten=False` 且深度预算耗尽）的隐藏内容在 `"full"` 下是确定已知版图。凡某未展开子结构已校验的必填 `content_envelope` 与当前顶层断言（$\pi = ()$）的真实层/网络/范围依赖相交，且其隐藏几何或内部连通/阻断层在 `"full"` 完整展开后**可能改变实例状态、将截断视图中分离的候选违例分量合并、改变任一违例单元的规范身份 `unit_id`/完整轮廓，或改变豁免区域相交命中与有限 `max_hits` 配额归属**时，检查器**严禁**提前产出在 `"full"` 下可能被推翻、合并或改变配额的不稳定/相反确定结论（`satisfied`、`waived` 或不稳定 `violation` 单元），而**必须**保守地将受影响实例（或与不确定区严格空间隔离之外的受影响部分）判为 **`unchecked`**，并在 `unchecked_scope.sources` 中列出涉事未展开子结构放置来源；
   - **确定混网 `E16-2` 跨层级不漏报**：因完整已放置 `pin` 声明与逐层 `netmap`（含 `AREF` 逐元素绑定及未展开子树登记的 `pin`）在完整声明层次中精确已知，凡顶层 `assert_connected(pin_selection)` 可由完整声明层次与已知几何下界确定 $|N_{\text{must}}| \ge 2$ 的确定混网，在任意 `check_level`（`0`、`<k>`、`"auto"`、`"full"`）下均**必须**按 16.4.4(1) 报基本错误 `E16-2`，绝不因 `AREF` 或深度截断而漏报。

16.5.2 **逐实例语义与优化等价验收**：本章 16.1–16.4 节及附录 B 定义的完整展开逐实例检查是 `check_level = "full"` 的规范性语义基准（非 `"full"` 检查层级 `0`、`<k>`、`"auto"` 下的顶层实例亦须满足 16.5.1 第 4 项相对该基准的完全可靠性与截断稳定性）。检查器实现可以采用层次化检查、区域索引或结果缓存（例如几何类 `own`/`self` 范围按 `(结构, 断言)` 缓存，连通类按“本实例子树各声明落在哪些最终连通块的划分 + 这些连通块上网络名归属”作键；实现策略留资料性附录 F），但任何优化**必须**在全部已检查实例（包括大规模 `AREF` 阵列，如 64×64 阵列）上产生与逐实例基准**完全相同**的状态、选集对象数、违例点集、违例计数、豁免命中目标与未检查范围。仅检查外框内部有无上层图形的朴素缓存是不合规的（会遗漏外框外经上层金属绕行桥接子结构内部的情形）。

## 16.6 豁免

16.6.1 **豁免声明语法与三选一必填约束**：豁免是配套于断言的声明语句，通过内置函数 `waiver(...)` 在活动 `@cell` $W$（或其辅助函数）中登记（不在活动 `@cell` 或处于禁止求值期报 `E3-6`；求值实参期间同样适用 16.2.1 禁止修改已有未冻结容器的约束 `E16-1` 以及 16.2.2 登记快照规则），并随 $W$ 的每一次放置产生豁免实例。`waiver(...)` 的参数如下：

```python
waiver(
    reason,              # string，必填且非空：豁免理由（供评审与报告记录）
    target=None,         # string，可选：目标具名断言名（本地名或 16.2.4 跨模块/跨挂载根外部限定名）
    cls=None,            # string，可选：断言类别名（与 target 二选一；不可同时省略也不可同时给出）
    params=None,         # dict，可选（仅与 cls 联用）：要匹配的断言可比参数子集（登记时按 16.2.2 取快照；禁止传 selection）
    region=None,         # Box | Polygon | Region，可选：W 局部坐标系中的非空豁免区域（保留精确多边形快照，禁止退化为 bbox）
    path=None,           # placement，可选：当前 cell 本次生成中的单个直接放置句柄 p 或阵列元素 arr[col, row]，匹配该放置子树
    max_hits=None,       # int >= 0，可选：预期命中违例上限
)
```

0.2 的豁免不设外部 GDS 的版本绑定机制（把豁免绑定到特定放置、源根 cell 与文件版本），`path` 只限定作用范围（16.6.4）。合法性约束（违反任意一条在登记期报基本错误 `E16-4`）：

1. `reason` 必须为非空 `string`；`waiver(...)` 登记成功后返回 `None`；
2. 必须且只能指定 `target`（按断言名字，须符合 16.2.4 六种合法格式之一；形态 4 `@<slot>/<rel_path>:...` 登记期解析若遇未挂载槽位报 `E4-9`、未命中重定向且含跨根 `_` 私有路径段报 `E4-2`）或 `cls`（按断言类别）二者之一；指定 `target` 时不得同时给出 `params`。`cls` 必须是 Laylark 0.2 全部 **11 个规范性断言类别名**之一（旧名 `"short"`、`"open"`、`"same_net"` 或未知类别名一律报 `E16-4`），且 `params` 的键只允许取下表对应类别的可比参数白名单（仅当目标断言实例实际采用含有该参数的签名分支且参数值为非 `Selection` 值时才可匹配；若断言把层槽位写成了 `Selection` 表达式树，须改用具名 `target=` 引用；向 `params` 传入 `Selection`、函数/闭包、表外键名如 `"name"` 或非法值类型一律报 `E16-4`）：

   | 类别名 `cls` | `params` 允许的可比参数键白名单 |
   | --- | --- |
   | `"keepout"` | `layer`、`region`、`scope` |
   | `"width"` | `layer`（仅层值简写分支）、`d`、`window`、`expect` |
   | `"space"` | `layer`（仅层值简写分支）、`d`、`window`、`expect` |
   | `"enclosure"` | `outer`、`inner`（均仅限层值简写分支）、`d`、`expect` |
   | `"symmetric"` | `target`（仅层值简写分支）、`axis`、`expect` |
   | `"inside_ring"` | `ring`（仅层值简写分支）、`expect` |
   | `"area"` | `target`（仅层值简写分支）、`min_area`（`>= 0`）、`max_area`（`> 0`，同时给出时须 `min_area <= max_area`）、`window`、`expect` |
   | `"isolated"` | `expect` |
   | `"connected"` | `target`（仅字符串网名分支）、`expect` |
   | `"param_match"` | `param_name`、`actual`、`expected`、`device_name`、`expect` |
   | `"count"` | `expect` |
3. **`target`、`region`、`path` 三项范围限定必须至少提供其一**——即按类别豁免（未给 `target`）时，`region` 与 `path` 不得同时省略（防止无界按类别全树静音）；
4. 给出 `region` 时须为非空可区域化几何值（空区域或零面积 `Box` 报 `E16-4`）；给出 `path` 时须为在当前 `@cell` 本次生成中已产生的**单个直接结构放置句柄 `p`**（单个 `SREF`、整个 `AREF` 句柄或单元素虚拟句柄 `arr[col, row]`，第 8 章 8.1.2、8.1.4；0.2 不接受句柄列表，传入列表、非本 cell 生成的句柄或非法类型一律报 `E16-4`；因第 5 章 5.2.4 cell 封闭性，父 cell 不持有封闭子 cell 内的孙句柄，如需只豁免更深层特定孙实例应在对应子 cell 内登记豁免或配合 `region` 收窄）；给出 `max_hits` 时须为非负离散整数（运行时类型为 `int` 且 `max_hits >= 0`；负数或非 `int` 类型含 `num` 均报 `E16-4`）。

16.6.2 **只向下作用与逐个违例命中规则**：

- **只向下作用**：设豁免实例登记于逻辑生成 $W$，从检查顶层 $T$ 到 $W$ 的放置路径为 $\pi_w$。该豁免实例**只能**作用于放置路径 $\pi_a$ 以 $\pi_w$ 为前缀的断言实例（含 $\pi_a = \pi_w$ 本层，绝不能向上豁免祖先结构的断言；包装 cell 的豁免可作用于其所放置的子结构，维持只向下方向）；
- **逐个违例单元判定**：豁免对断言实例的每一个**已证实违例单元** $v$（16.4.1 的单个违例单元、16.4.4(1) 中 `assert_isolated` 的已知短路块轮廓、`assert_connected` 全确定下的单个确定连通块或确认悬空接入点/声明，或单个无位置违例）分别判定命中。当且仅当下列条件**全部成立**时，豁免实例 $w$ 候选命中违例单元 $v$：
  1. **目标相符（全树声明索引跨模块消歧与可比参数白名单）**：
     - 若 $w$ 指定了 `target`：基于在**全部 `check_level` 下预先对完整可达生成 DAG / 完整展开放置树建立的可达断言声明索引**按 16.2.4 规则匹配目标断言名（类内 `@cell` 方法的 `<CellName>` 固定为 `DefClass.Method`）；若使用了未带完整 `(root_id, rel_path)` 的简称且在 $\pi_w$ 向下完整放置子树（包含未被几何展开的截断子结构子树）内匹配到两个及以上不同 `@cell` 定义来源（`cell_source` 不同），按 16.2.4 判定目标多义并使 $w$ 失效（确定压制数为 `0`，确定归入 `unused = True` 并报告全部冲突来源）；
     - 若 $w$ 指定了 `cls`：断言类别相同，且 `params` 中列出的每个键在断言实例经换名与变换后的有效参数中按下列唯一比较语义相等（未列出的参数不限制）：
       - 精确有理数或整数（如 `d`、`min_area`、`max_area`、`expect`）：精确数学值相等（`==`）；
       - 网络名字符串（如 `assert_connected` 字符串网名分支的 `target`）：先将豁免中本地名经 $\pi_w$ 换名为检查顶层 $T$ 网名，与断言实例经 $\pi_a$ 换名后的顶层网名精确相等；普通标识字符串（如 `assert_keepout` 的 `scope`，`assert_param_match` 的 `param_name`、`device_name`）：Unicode 码点精确相等；
       - 层值（如 `layer`、`outer`、`inner`、`ring`，及 `assert_symmetric`/`assert_area` 层简写分支的 `target`）：按底层 `(L, D)` 编号精确相等（第 7 章 7.3.3）；
       - 轴参数 `axis`（`("x", c)` / `("y", c)`）：分别经 $\pi_w$ 与 $\pi_a$ 变换至检查顶层 $T$ 坐标系后精确相等；
       - 纯几何值（`Box`/`Polygon`/`Region`，如 `region`、`window`）：转为精确 `Region` 并分别经 $\pi_w$ 与 $\pi_a$ 变换至 $T$ 坐标系后按点集相等（`==`，第 6 章 6.3.2）比较；
       - 布尔值、`None` 及由上述基本值组成的有限容器（如 `assert_param_match` 的 `actual`/`expected`）：递归精确相等；
       - `Selection` 类型不可比较，已在登记期禁止传入 `params`（`E16-4`；匹配含选择条件的断言须用具名 `target=`）；
  2. **区域相交（若写了 `region`）**：将 `region` 经 $\pi_w$ 变换至检查顶层 $T$ 坐标系得正则闭集 $R_w$；$v$ 必须为有位置违例，并按违例点集维度判定：**二维面违例或一维闭线段违例**须满足 $v \subseteq R_w$，或 $v \cap R_w$ 含正面积区域或正长度边段（只在有限个孤立点处相接不命中，与第 6 章 6.3.4“点接触”及 16.4.1 的拆分口径一致）；**零维孤立点违例**（如确认悬空的纯点 `label_pos` 引脚，B.3.2）当且仅当严格位于 $R_w$ 的拓扑内部（$p \in \operatorname{int}(R_w)$）时命中，仅落在 $R_w$ 边界上不命中。无位置违例**绝不**会被带有 `region` 的豁免命中（实现可另行记录按闭包含 $v \subseteq R_w$ 判定的对照命中数供报告对比）；
  3. **路径前缀相符（若写了 `path`）**：断言实例路径 $\pi_a$ 去掉前缀 $\pi_w$ 后的相对路径以 `path` 句柄对应的放置段（对整个 `AREF` 句柄则匹配该阵列的任意 `(col, row)` 展开元素，对单元素句柄 `arr[col, row]` 仅匹配该特定下标元素）开头；
  4. **仅写 `target`（未写 `region` 与 `path`）**：命中该具名断言在 $\pi_w$ 及其全部下层实例中的全部已证实违例单元（包括有位置违例与无位置违例，如草案中的 `expect` 违例），报告必须将该条豁免显著标示为**“范围不限（全部压掉）”**（若同时设置了 `max_hits`，仍并列标明范围不限、实际压制数与超限数，第 17 章 17.3.4）；
- **未使用的豁免（`unused`，与 16.6.3、第 17 章 17.3.4(4) 统一口径）**：豁免实例未压制任何违例不报基本错误；其布尔分类 `unused` 严格按下列确定性规则判定：
  - **目标多义失效（16.2.4）或零配额（`max_hits == 0`）**：在一切相容情况下均确定无法压制任何违例（`suppressed_count == 0`），**确定判为 `unused = True`**（并分别标明目标多义冲突来源或零配额原因）；
  - **有效非零配额豁免（`max_hits is None` 或 `max_hits >= 1`）**：**当且仅当**最终确定压制违例数 `suppressed_count == 0`，**且不存在任何有限配额竞争未定命中，同时在 $\pi_w$ 向下完整放置子树（16.2.4 全树可达断言声明索引）内亦不存在任何可能匹配该豁免的非 `"full"` 主动跳过子断言或 `unchecked` 候选断言（即 16.6.3 竞争候选集 $\mathcal{P}_{\text{comp}}(w) = \emptyset$）**时，方判为 **`unused = True`** 并附具体原因（如对应违例已修复、范围与类别不匹配或所指断言已不存在）；反之，只要 `suppressed_count == 0` 但存在配额竞争未定命中、或向下作用域内存在可能匹配的主动跳过子断言/`unchecked` 候选断言（$\mathcal{P}_{\text{comp}}(w) \neq \emptyset$），**必须置 `unused = False`**，绝不得误报该豁免未使用（第 17 章 17.3.4(4)）。

16.6.3 **命中上限（`max_hits`）、严格全序平局规则与多豁免独立配额**：

- 每个豁免实例的 `max_hits` 跨该豁免实例所候选命中的**全部断言实例的全部已证实违例单元**累计计数；超出 `max_hits` 之后的候选违例不被该豁免压制，仍保持违例（除非被另一条未超限的豁免命中）；
- **严格全序规范排序键（彻底消除全部平局）**：将单个豁免实例候选命中的全部已证实违例单元按下列四级严格全序键升序排列，前 `max_hits` 个消耗配额并标记为被该豁免压制：
  1. **位置标志**：有位置违例（`0`）排在无位置违例（`1`）之前；
  2. **完整规范几何键（仅对有位置违例，区分全部外轮廓与内洞）**：先按违例闭点集外接矩形 `(xmin, ymin, xmax, ymax)` 精确有理四元组字典序升序，再依次按完整规范几何编码字典序升序——区域部分按第 6 章 6.3.4–6.3.5 排序的各连通块 `(规范外轮廓顶点元组, 按 6.3.4 排序的规范洞轮廓元组之元组)` 序列（彻底区分外轮廓相同但内洞不同的形状），随后是按规范端点对 `(min(p, q), max(p, q))` 排序的闭线段序列与按 `(x, y)` 排序的孤立点序列；
  3. **实例与语句键**（无位置违例直接比较本项，有位置违例几何键相同时作次级键）：依次按 **断言实例放置路径 $\pi_a$ 规范字典序（每段 `(root_id, 规范模块相对路径, 行号, 列号, 动态放置序号, col, row, flatten_copy)`，非摊平放置的 `flatten_copy` 取 `-1` 排在非负摊平复制序号 `0, 1, ...` 之前） → 断言语句源码位置 `(root_id, 规范模块相对路径, 行号, 列号)` → 本次逻辑生成内断言执行序号 → 违例子类型序号（主体违例为 `0`，附加 `expect` 违例为 `1`）** 升序排列；
  4. **单元内唯一判别键 `unit_key`**（当同一断言实例在同一几何位置或同为无位置违例产生多个独立单元时彻底消除平局）：
     - **电气连通块类主体违例（`assert_connected`、`assert_isolated`）**：对正常连通块单元，取标号 `0` 加上该电气连通块 $K$ 内全部 `(导体层来源键, 单层导体块外框与含洞规范轮廓编码)` 按升序排列的规范元组（其中原始层标号 `0` 按底层 `(L, D)` 整数对升序、派生层标号 `1` 按规则表内派生层名 `name` 码点序升序）；对确认悬空声明或悬空引脚接入点单元（B.3.2），取标号 `1` 加上 `(原始逻辑层 (L, D), 声明/放置语句源码位置, 执行序号, 所属放置路径, 声明几何或点坐标规范编码)`；
     - **参数比对类主体违例（`assert_param_match`）**：取二元组 `(器件规范身份, 参数键名)` 按 Unicode 码点字典序升序（直接值形式器件规范身份为 `""`；器件比对形式取该比对目标的规范网表器件路径或本地器件名与参数键名）；
     - **其他按违例单元唯一区分的几何类或单单元类**（含 `assert_keepout`、`assert_width`、`assert_space`、`assert_enclosure`、`assert_symmetric`、`assert_inside_ring`、`assert_area`、`assert_count`）：取空元组 `()`。
- **多条豁免重叠时的独立配额语义**：当两条不同豁免实例 $w_1, w_2$ 均候选命中同一违例单元 $v$ 时，每条豁免各自独立按上述严格全序键对其自身候选集合应用各自的 `max_hits` 配额，互不抢占配额；只要至少一条豁免在其确定配额内压制 $v$，$v$ 即判为已豁免，且所有确定压制 $v$ 的豁免均记录在报告的 `waived_by` 列表中（保证结果完全不依赖豁免声明的枚举次序）；
- **有限配额（`max_hits = K`）遇跳过子断言或未检查候选时的竞争可靠性规则**：当 `K == 0` 时，该豁免在任何实现下均不能压制违例，确定满足 `suppressed_count = 0`、`overflow_count = hit_count`、`unused = True`，不产生配额竞争未定单元。对 `K >= 1` 的有效豁免 $w$，设 $\mathcal{C}_{\text{det}}(w)$ 为确定命中 $w$ 的全部已证实违例单元有序列表，$\mathcal{P}_{\text{comp}}(w)$ 为基于 16.2.4 **全树可达断言声明索引**在 $w$ 向下完整作用范围（`target` 或 `cls`+`params`，及可选 `path`/`region`）内检出的可能产生额外匹配违例但当前未求值或含不确定性的候选来源——包括非 `"full"` 检查层级（`check_level` 为 `0`、`<k>`、`"auto"`）下被主动跳过的匹配子结构断言，以及**一切 `unchecked_scope` 非空且其不确定范围可能与 $w$ 的 `region` 重叠（或无界）的匹配断言实例**（含**同时具有已证实违例单元与非空 `unchecked_scope` 的混合实例**，不得因该实例已有其他已证实违例而忽略其 `unchecked_scope` 竞争！亦含 `"full"` 层级下路径经过 16.1.4 透传放置而判 `unchecked`、缺少正交变换后 `effective_params["region"]` 的子断言实例——对这类透传子断言须按可能与 $w$ 区域重叠保守计入或按子放置包络判不相交，绝不得因缺失正交变换区域而崩溃或漏记竞争）。当 $\mathcal{P}_{\text{comp}}(w) \neq \emptyset$ 时，`hit_count` 只统计确定命中的 $|\mathcal{C}_{\text{det}}(w)|$，`suppressed_count`（及 `suppressed_geometry`、`waived_by`）**只统计在 $\mathcal{P}_{\text{comp}}(w)$ 一切相容实现下最坏排序名次仍 $< K$ 的确定压制单元**，`overflow_count` **只统计在 $\mathcal{C}_{\text{det}}(w)$ 内部零基名次已 $\ge K$ 的确定超限单元** $\max(0, |\mathcal{C}_{\text{det}}(w)| - K)$；其余名次可能被 $\mathcal{P}_{\text{comp}}(w)$ 挤出前 $K$ 名的单元为**配额竞争未定单元**（不计入确定 `suppressed_count` 亦不计入确定 `overflow_count`；所属断言实例保留原始 `confirmed_violation_count`、`violations[]` 及未被确定压制的 `unwaived_violation_count`，在 `unchecked_scope` 中记录配额竞争原因与 $\mathcal{P}_{\text{comp}}(w)$ 候选来源，无其他确定未豁免违例时按 16.4.2 主状态判为 **`unchecked`**，且 $w$ 的 `unused` 置为 **`False`**，不得误判为已豁免、确定超限或豁免未用；不受竞争候选影响的具名本地豁免则 $\mathcal{P}_{\text{comp}}(w) = \emptyset$，照常确定压制）。

注（平局消除验收）：（1）同一 `assert_connected` 实例在 `M1 (20, 0)` 与 `M2 (22, 0)` 两层各有一个完全同形同位置的方块 `[0, 1]^2` 且无通孔时，第 4 级 `unit_key` 依 `(0, (20, 0), ...) < (0, (22, 0), ...)` 唯一排序，在 `max_hits = 1` 下所有合规实现必然压制 `M1` 块而保留 `M2` 块；（2）同一器件 `M0` 的 `w` 与 `l` 两个参数同时不符时，第 4 级 `unit_key` 依 `("M0", "l") < ("M0", "w")` 唯一排序，在 `max_hits = 1` 下所有实现必然压制 `"l"` 而保留 `"w"`。

16.6.4 **豁免不绑定版本与压掉几何审计**：

- **不绑定版本**：0.2 的豁免不设外部 GDS 的版本绑定机制（把豁免绑定到特定放置、源根 cell 与文件版本），`path` 只限定作用范围；更换外部 GDS（例如把抽象宏换成完整宏，或换成新版文件）不会因版本变化自动撤销旧豁免。`gds_file(..., md5=...)`（第 12 章）只校验实际读入的文件，豁免不使用它。
- **压掉几何审计义务**：每条有效豁免在检查报告中均必须写出其实际压掉的每一个违例单元的**完整几何**（完整外框、精确面积及可引用完整轮廓，而不只是豁免框自身），详见第 17 章 17.3.4。
- **使用建议（资料性说明）**：在每条豁免旁用注释写明适用原因（`reason` 记录在报告中）；换件或交付前集中复查全部豁免，移除已不适用的条目。报告中列为“未使用”的豁免（16.6.2）是复查的起点，但换件后仍命中的旧豁免不会自动列为未使用，需要人工判断。

注：原草案 16.6.4 的外部宏版本绑定（`bind_external`、检查期版本失配状态）已删除，首版暂缓该机制；对应错误码 `E16-5` 已作废（16.8）。

16.6.5 **仅限本语言断言**：豁免仅作用于本语言声明的断言，语言与检查器不接受官方签核工具（DRC/LVS）的规则名，也不替代官方签核豁免。

## 16.7 宽度与间距早筛定位

16.7.1 **纯几何早筛与保守下界**：内置的 `assert_width` 与 `assert_space` 断言是设计意图级的纯几何早筛，不替代官方 DRC：

- `assert_space` 始终保持纯几何语义，不按网络电位区分同电位与异电位间距；当某工艺对同一层（如双阱）区分同电位较小间距与异电位较大间距时，工艺接口**仅导出无条件保守下界**（较小的同电位间距）供早筛使用，将介于下界与异电位规则之间的违例留作可接受漏报交官方 DRC 签核（遵循“宁愿漏报，不要误报”，避免工艺专用规则误报）；
- `assert_width` 与 `assert_space` 不覆盖宽金属分段间距、平行长边规则、条件化最小面积或芯片密度规则（通用连通块面积上下界由独立的 `assert_area` 检查，附录 B B.2.6；复杂条件化规则交官方 DRC）。

16.7.2 **第三边遮挡、跨空隙过滤、非平行边与窗口边界处理**：为消除传统纯边对扫描在平行金属条、阶梯图形、斜边与局部窗口裁切上产生的严重误报，检查器对 `assert_space` 实施精确有理**第三边金属遮挡**、对 `assert_width` 实施精确有理**跨空隙过滤**，并统一规定非平行相向边对的最短欧氏线段标记与窗口简写排除人工窗口裁切边的规则，具体几何判定式见规范性附录 B B.2.1–B.2.2。

示例：组合选择条件、预期个数、具名断言与普通豁免（扩展名 `.lyk`，虚构层号）：

```python
from __future__ import laylark_0_2

M1 = layer(20, 0)  # 虚构层号
M2 = layer(22, 0)

@cell(tech=BaseTech, name="analog_core")
def ANALOG_CORE(macro: Structure, ring_box: Box) -> Structure:
    place(macro, x=0, y=0, netmap={"vdd": "VDD", "vss": "VSS"})
    # 组合选择条件：窗口内相对本结构子树新增、且属于 VDD 网络的 M2 面积
    extra_vdd = (sel.final(M2, window=ring_box) - sel.self(M2)) & sel.net("VDD", layer=M2)
    assert_count(extra_vdd, expect=0, name="extra_vdd_m2")
    # 断言 + 通用预期个数修饰（省略窗口以允许父层闭合护环包住本子结构器件）
    assert_inside_ring(
        devices=sel.self_devices(cls="nmos", body="VSS"),
        ring=M1,
        expect=4,
        name="nmos_in_guard_ring",
    )
    assert_connected("VDD", name="core_conn_vdd")
    # 豁免理由：抽象宏没有内部 VDD 连接，两侧 VDD 在抽象视图上分开。
    # 豁免不绑定宏版本（16.6.4）：换成完整宏或交付前须复查并删除本条。
    waiver(
        target="core_conn_vdd",
        max_hits=2,
        reason="abstract macro lacks internal VDD tie; review when swapping macro",
    )
```

## 16.8 本章基本错误

本章规定下列基本错误（第 20 章统一编号）：

- **E16-1（断言或豁免参数求值期修改已有值）**：在求值断言或豁免语句的参数表达式期间，对任意已存在的未冻结可变容器执行原地修改操作（16.2.1、16.6.1；同期执行放置或声明按第 3 章 3.4.5 报 `E3-6`）。
- **E16-2（非法的断言参数、选择条件或混网引脚选集）**：（1）*登记/构造期*：断言登记或 `sel.*` 构造时收到类型不符或取值非法的参数，包括 `assert_keepout` 的 `layer` 为负片层或非层值，`region` 不是 `Region`、`Box`、`Polygon`，`scope` 不是 `"own"`、`"self"`、`"outside"`、`"global"` 之一（16.4.5）；空字符串或含空白、限定分隔符（`:`、`/`、`@`）的非法断言名 `name`；任意深度携带函数/闭包的值参数（16.2.2、16.2.4）；`assert_width`/`assert_space` 的 `d <= 0`、`assert_enclosure` 的 `d < 0`、`assert_area` 的 `min_area < 0`、`max_area <= 0`、`min_area` 与 `max_area` 同时省略或 `min_area > max_area`、显式 `Selection` 目标同时传非 `None` `window`、非非负 `int` 的 `expect`、非法 `assert_symmetric` 轴参数、`assert_connected` 的 `target` 既非非空 `str` 亦非 `pin` 子类别 `Selection`、`assert_isolated` 的 `nets` 既非 `None` 亦非非空 `str` / 非空字符串 `list` / `net` 子类别 `Selection`、向 `sel.region_of(device_sel, layer=...)` 传入非 `None` `layer`、跨子类别执行选择条件 `&`/`|`/`-` 运算等（16.2.3、16.3.1、16.3.3–16.3.4、附录 B）；（2）*检查期*：`assert_connected(pin_selection)` 在检查顶层换名后选集下界 $S_{\text{must}}$ 中存在两个及以上互异有效顶层网络（$|N_{\text{must}}| \ge 2$，确定混网，16.4.4(1)、附录 B B.3.2；主位置取该 `assert_connected` 调用表达式起点，中止当前检查顶层并返回命令行退出码 `1`，保留已生成的有效 GDS 与求值报告，第 17 章 17.3.1、17.7.1）。
- **E16-3（重复的断言名字）**：在同一次 `@cell` 逻辑生成内动态登记了两条具有相同本地断言名 `name` 的断言标注（互斥分支仅执行其中一支不触发本错误，16.2.4）。
- **E16-4（非法的豁免声明）**：豁免缺少非空 `reason`、`target` 与 `cls` 未二选一、`target` 字符串不符合 16.2.4 六种合法限定名语法（如含已取消的 `::`、路径段含 `:`、空段或非法 `@<slot>/...` 路径语法；形态 4 `@<slot>/...` 语法合法但槽位未挂载报 `E4-9`、未命中重定向且含跨根 `_` 私有路径段报 `E4-2`）、按 `target` 却同时给 `params`、`cls` 不是 16.6.1 所列 11 个规范性断言类别名之一（含使用已废弃旧名 `"short"`/`"open"`/`"same_net"`）、`params` 含 `Selection`/函数/16.6.1 类别白名单以外的键或非法类型/取值（含 `cls="area"` 中 `min_area < 0`、`max_area <= 0` 或 `min_area > max_area`）、`target`/`region`/`path` 三项全部省略、`region` 为空或零面积、`path` 非当前 cell 本次生成的单个合法直接放置句柄（含误传句柄列表），或 `max_hits` 为负整数或非 `int` 类型（16.2.4、16.6.1–16.6.2）。
- **E16-5**［已作废］：原为“非法的豁免外部宏版本绑定”；首版取消豁免的版本绑定，本码不再使用（16.6.4）。
