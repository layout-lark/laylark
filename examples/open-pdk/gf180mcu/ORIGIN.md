# GF180MCU 数据来源

`gf180_opdk/impl.lyk` 里的层号、规则值和标准单元尺寸摘自下列开源仓库。这些仓库都以 Apache License 2.0 发布，许可证全文见同目录的 `LICENSE`。本目录只收录摘出的数值（写在 `impl.lyk` 里，每个值旁注明 PDK 自己的规则编号），不收录任何 PDK 文件、GDS、规则文件或 PCell 代码。

| 仓库 | 提交 | 日期 | 用到的文件 | 摘出的内容 |
|---|---|---|---|---|
| https://github.com/google/gf180mcu-pdk | `de3240d7529a6970437ac3344820aaae7839f215` | 2023-05-31 | `docs/physical_verification/design_manual/tables_clear/06_Drawn_layer10.csv` | 各层的 GDS 层号与数据类型，含 (L, 10) 标签层、CAP_MK、PR_bndry；第二轮加 SAB、RES_MK、Dualgate（55/0）、V5_XTOR（112/1） |
| https://github.com/google/globalfoundries-pdk-libs-gf180mcu_fd_pr | `9f992d5a9186d1f7820c58f039c484ad35b2edea` | 2023-05-31 | `rules/klayout/drc/rule_decks/*.drc` 中各条规则的说明与数值 | DF、PL、NP/PP、CO、NW、M1–M5、MT、V1–V5、MIMTM 规则值（3.3 V 列） |
| 同上 | 同上 | 同上 | `rules/klayout/drc/rule_decks/p+_poly_resistor.drc`、`sab.drc`（第二轮） | 无硅化物 p+ 多晶电阻 PRES.1、PRES.2、PRES.5、PRES.6、PRES.7、PRES.9a；层 SAB（49/0）、RES_MK（110/5） |
| 同上 | 同上 | 同上 | `cells/klayout/pymacros/cells/res.py`、`draw_res.py`（第二轮） | 只用来生成对照版图，不收录生成的 GDS |
| 同上 | 同上 | 同上 | `rules/klayout/drc/rule_decks/dualgate.drc`，以及 `comp.drc`、`poly2.drc`、`nwell.drc` 的 5 V 列（第二轮） | DV.3、DV.5、DV.6、DV.8；DF.1a、DF.2a、DF.3a、DF.4c、DF.4d、DF.16、DF.17、PL.1、PL.2、PL.5a、PL.5b、NW.2a、NW.2b 的 5 V 值 |
| 同上 | 同上 | 同上 | `cells/klayout/pymacros/cells/draw_mos.py`、`mimcap.py`、`draw_mimcap.py`（第二轮） | 5 V 器件画 Dualgate 与 V5_XTOR 两层（从这里确认）；也用 MOS 与 MIM 的 PCell 生成对照版图，不收录生成的 GDS |
| 同上 | 同上 | 同上 | `tech/klayout/gf180mcu.lyp` | 核对标签层 |
| 同上 | 同上 | 同上 | `rules/klayout/drc/gf180mcu.drc` | 只用来做 DRC 检查 |
| https://github.com/google/globalfoundries-pdk-libs-gf180mcu_fd_sc_mcu7t5v0 | `43beb45e4d323a76239de436db2df6732e9a689b` | — | `inv_1` 的 LEF、5LM_9K 7 轨 tech LEF | 标准单元高度 3.92、格点宽 0.56、Metal1 电源轨宽 0.6 |

说明：

- 核心器件用 3.3 V 规则（不画 Dualgate）；第二轮加的电压类别 `hv` 是 5 V 器件（Dualgate 加 V5_XTOR，规则取 5 V 列，单元高度与格点宽同 mcu7t5v0）。标准单元库 mcu7t5v0 是 5 V 库，这里只借用它的单元高度和格点宽，反相器本身按 3.3 V 规则由共用代码画出。
- 金属叠层取 6LM（Metal1–Metal5 加 9 kÅ MetalTop），MIM 用方案 B（Metal5 下极板，FuseTop 上极板，经 Via5 接 MetalTop），`mim_level = 4`。没有取 open_pdks 的 5LM 变体（gf180mcuC/D），原因是上面那份 KLayout 规则文件在 5LM 下把顶层金属当作 Metal5（81/0）检查 V4.4，而 MT 系列规则又检查 MetalTop（53/0），两者对不上；6LM 是该规则文件的默认叠层，没有这个问题。
- 扩散区和接触孔区（tap）在 GF180MCU 是同一层 COMP，所以 `diff` 与 `tap` 指向同一层。
- 4×4 及以上的接触孔和通孔阵列要用更大间距（CO.2b、Vn.2b），写在 `cut_space` 方法里；宽金属间距（Mn.2b）写在 `metal_space` 方法里。
- MIMTM.8a 规定的是面积下限 25 µm²，这里按正方形取边长 5 µm 作 `mim_w_min`。

## 层样式文件

`gf180_opdk/display/gf180mcu.styles.json`（`laylark-layer-styles/1`，见 `viewer/style-format.md`）是 PDK 自带的 KLayout 层属性文件转换来的。实现类里的 `tool_config = {"viewer": "display/gf180mcu.styles.json"}` 把它指给 viewer（参见 `docs/spec/18-tech.md` §18.1.3）。包根里只加了这个文件与实现类里的这一行。它是上面“只收录摘出的数值”之外唯一一份由 PDK 文件整体转换来的文件；原文件同样以 Apache License 2.0 发布。

| 仓库 | 提交 | 日期 | 用到的文件 | 怎样得到 |
|---|---|---|---|---|
| https://github.com/google/globalfoundries-pdk-libs-gf180mcu_fd_pr | `9f992d5a9186d1f7820c58f039c484ad35b2edea` | 2023-05-31 | `tech/klayout/gf180mcu.lyp` | `python viewer/styles/convert/lyp.py gf180mcu.lyp --origin "…"`，没有手改 |

- 颜色、图案、线型、分组都照原文件；KLayout 自带的图案按名字引用，文件自己的图案与线型写成位图。原文件有一个空的自定义线型，存成实线，原样记在 `x.klayout.dash` 里。
- 原文件里 KLayout 特有、本格式没有的内容放在各条目的 `x.klayout` 里，转回 `.lyp` 时用；`viewer/tests/styles/convert/test_lyp.py` 在设了 `LAYLARK_OPEN_PDKS` 时检查往返无损。
