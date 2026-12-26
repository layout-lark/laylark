# SKY130 数据来源

`sky130_opdk/impl.lyk` 里的层号、规则值和标准单元尺寸摘自下列开源仓库。这些仓库都以 Apache License 2.0 发布，许可证全文见同目录的 `LICENSE`。本目录只收录摘出的数值（写在 `impl.lyk` 里，每个值旁注明 PDK 自己的规则编号），不收录任何 PDK 文件、GDS、规则文件或 PCell 代码。

| 仓库 | 提交 | 日期 | 用到的文件 | 摘出的内容 |
|---|---|---|---|---|
| https://github.com/google/skywater-pdk | `7198cf647113f56041e02abf3eb623692820c5e1` | 2023-05-29 | `docs/rules/gds_layers.csv` | 各层的 GDS 层号与数据类型（drawing、pin、label） |
| 同上 | 同上 | 同上 | `docs/rules/periphery-rules.rst` | 前端与后端规则值：difftap、poly、licon、li、ct、m1–m5、via–via4、nsdm/psdm、nwell、npc |
| https://github.com/efabless/sky130_klayout_pdk | `dace518392e9f0e98422359cc7063cd4e281b564` | 2025-01-29 | `tech/sky130/drc/sky130A_mr.drc` | MIM 规则值 capm.1、capm.3、capm.4、capm.5、capm.2b_a（periphery 表里这几条是 N/A）；也用它做 DRC 检查 |
| https://github.com/efabless/sky130_klayout_pdk | 同上 | 同上 | `tech/sky130/python/cells/res_poly_child.py`（第二轮） | 精密多晶电阻端头的 licon 与电阻体的间隙 0.02、端头 licon 间距 0.52（periphery 表只给 licon 尺寸 0.19×2.0 和各宽度的 licon 个数）；第二轮也用它的 PCell 生成对照版图，不收录生成的 GDS |
| https://github.com/google/skywater-pdk | `7198cf647113f56041e02abf3eb623692820c5e1` | 2023-05-29 | `docs/rules/periphery-rules.rst`（第二轮） | 精密多晶电阻 rpm.1a–1f（允许的电阻宽度）、rpm.3–rpm.5、licon.1b/1c、poly.9；层 poly.res（66/13）、urpm（79/20） |
| https://github.com/google/skywater-pdk | `7198cf647113f56041e02abf3eb623692820c5e1` | 2023-05-29 | `docs/rules/periphery-rules.rst` 的 hvi、hvnwell、hvdifftap、hvpoly、hvntm 各节（第二轮） | g5v0d10v5 器件的规则：hvdifftap.14/15a/15b/17–20/22–24、hvpoly.13/14、hvnwell.8/9、hvi.1、hvntm.1/3/4；层 hvi（75/20）、hvntm（125/20） |
| https://github.com/efabless/sky130_klayout_pdk | `dace518392e9f0e98422359cc7063cd4e281b564` | 2025-01-29 | `tech/sky130/python/cells/`（`fet.py`、`draw_fet.py`、`gr.py`、`draw_guard_ring.py`、`cap.py`、`draw_cap.py`、`res_poly_child.py`；第二轮） | 只用来生成对照版图（高压 MOS、接触环、MIM、多晶电阻），不收录生成的 GDS |
| https://github.com/google/skywater-pdk-libs-sky130_fd_sc_hvl | `4fd4f858d16c558a6a488b200649e909bb4dd800` | 2020-11-03 | `cells/inv/sky130_fd_sc_hvl__inv_1.lef`（第二轮） | 高压标准单元高度 4.07、格点宽 0.48（site unithv），用作电压类别 `hv` 的 `sc_height`、`sc_site` |
| https://github.com/google/skywater-pdk-libs-sky130_fd_sc_hd | `ac7fb61f06e6470b94e8afdf7c25268f62fbd7b1` | — | `sky130_fd_sc_hd__inv_1` 的 GDS 与 LEF | 标准单元高度 2.72、格点宽 0.46、met1 电源轨宽 0.48 |

说明：

- 选用的变体是 sky130A（open_pdks 的默认变体），器件是 1.8 V 核心管。
- `mim_level = 3`：met3 作下极板，capm 作上极板，经 via3 接到 met4。
- 宽金属间距（m1.3ab、m2.3ab 的 0.28，m3.3cd、m4.5ab 的 0.4）写在 `metal_space` 方法里，不在规则表里。
- 标准单元只取了外形尺寸。反相器本身由共用代码按规则画出，没有复制库里单元的几何。
- 第二轮的多晶电阻用 xhigh_po（urpm，2000 Ω/□）：电阻宽度只能取 0.35、0.69、1.41、2.85、5.73 之一，写在 `pres_widths` 里。旧规则文件 `sky130.lydrc` 只对 rpm（86/20）标记的电阻豁免端头长条 licon，urpm 电阻会报 licon.1 和 licon.7；PDK 自己的 res_poly PCell 在旧文件下报同样的错，新规则文件 `sky130A_mr.drc` 不报。
- 第二轮加了电压类别 `hv`（g5v0d10v5，5 V 栅氧，hvi 之下）。高压反相器按 hvl 库的单元高度与格点宽画，电源轨仍用核心反相器的画法（hvl 库把 VPWR、VGND 放在离边 0.255 处，另有 0.23 宽的衬底轨，这里没有照搬）。
- 旧规则文件 `sky130.lydrc` 的 hvnwell.8（高压 n 阱到其他 n 阱 2.0）写成 `hvi.and(nwell).separation(nwell, 2.0)`，在本案例的版图上不报：用 KLayout 的 Python 接口按同一表达式算得 0 处，而普通的 n 阱间距检查得 2 处。新规则文件只查 hvi.1、hvi.2a、hvntm.1、hvntm.2。

## 层样式文件

`sky130_opdk/display/sky130.styles.json`（`laylark-layer-styles/1`，见 `viewer/style-format.md`）是 PDK 自带的 KLayout 层属性文件转换来的。实现类里的 `tool_config = {"viewer": "display/sky130.styles.json"}` 把它指给 viewer（参见 `docs/spec/18-tech.md` §18.1.3）。包根里只加了这个文件与实现类里的这一行。它是上面“只收录摘出的数值”之外唯一一份由 PDK 文件整体转换来的文件；原文件同样以 Apache License 2.0 发布。

| 仓库 | 提交 | 日期 | 用到的文件 | 怎样得到 |
|---|---|---|---|---|
| https://github.com/efabless/sky130_klayout_pdk | `dace518392e9f0e98422359cc7063cd4e281b564` | 2025-01-29 | `tech/sky130/sky130.lyp` | `python viewer/styles/convert/lyp.py sky130.lyp --origin "…"`，没有手改 |

- 颜色、图案、线型、分组都照原文件；KLayout 自带的图案按名字引用，文件自己的图案与线型写成位图。
- 原文件里 KLayout 特有、本格式没有的内容（标签页、`#` 层的写法细节等）放在各条目的 `x.klayout` 里，转回 `.lyp` 时用；`viewer/tests/styles/convert/test_lyp.py` 在设了 `LAYLARK_OPEN_PDKS` 时检查往返无损。
