# text 0.1.0

纯 Laylark 0.1 的曼哈顿多边形文字。将 `stdlib/` 加入包搜索路径，在模块顶层导入。涉及 `GRID` 的函数在入口或 cell 求值时调用。

```python
from __future__ import laylark_0_1
T = use("text", version="0.1.0")
M = layer(1, 0)

@cell(tech=BaseTech, name="MARK")
def mark():
    # 正片标题，以字形母版组成层次结构。
    place(T.text_cell("LAYLARK\n2026", M, height=20, font="bold", align="bc"), x=60, y=20)
    # 同层负片刻字，直接提交几何。
    place(box((0, 0), (120, 14)), layer=M)
    place(T.text_region("LAYLARK 0.1", stroke=1, origin=(2, 2)), layer=M.neg)
```

## 字形与量测

- `list_fonts()` 返回 `("mono", "bold")`。两套字形均覆盖可打印 ASCII、`µ`（U+00B5）、`Ω` 和 `±`。未知字符默认报错，可用 `fallback="?"` 替换。单字接口只接受一个非换行字符。
- `glyph_region(ch, ...)`、`text_region(text, ...)` 返回不带层的 `Region`。`measure_text(text, ...)` 同步计算实际墨迹的 `Box`，等于文字区域的 `.bbox()`。空串及纯空白返回空区域，量测为 `None`。
- `glyph_cell(ch, layer, ...)` 和 `text_cell(text, layer, ...)` 返回可放置的结构。段落内相同字符只生成一次，重复位置用 SREF 引用。两级名称使用 `txt_g_`、`txt_s_` 加 `arg_hash()`。非空结构以实际墨迹设置外框。空格只步进。两者都接受普通层和非输出特殊层（如 `layer(-1, 0)`）。负片只作用于当前 cell，因此传入负片层会报 `E2-9`。要对父层镂空，请在父 cell 内用 `place(T.text_region(...), layer=M.neg)`。

## 尺寸与排版

| font | 字格宽 × 高 | 默认字间、行间净距 |
|---|---|---|
| mono（默认） | 7 × 10 | 1 格 |
| bold | 15 × 20 | 2 格 |

每格边长为 `stroke`。可用第二个位置参数 `height`（PCell 中在层参数之后）指定标称字高，或用关键字 `stroke` 指定基本格宽。两者都省略时取 `stroke=GRID`，同时传值报错。字高除以行格数须得到正的 `GRID` 整数倍，全程精确计算。粗体主要笔划宽三格。可自定 `letter_spacing`、`line_spacing`，均为实际长度，至少一格且须对齐 `GRID`。

段落按 `\n` 自上向下分行。`align` 首字母为下、中、上（`b/c/t`），次字母为左、中、右（`l/c/r`），默认 `bl`。纵向按整段标称高度、横向按每行字格总宽对齐，计入首尾空白，不计末尾间距。居中时半跨度向下取整到 `GRID`。先对齐，再绕原点施加 `R0`、`R90`、`R180`、`R270`、`MX`、`MY`、`MXR90` 或 `MYR90`，最后平移至网格上的 `origin=(x, y)`（默认零）。单字几何固定左下对齐，单字 PCell 在放置时指定姿态。两种 PCell 的平移均由外层 `place` 指定。

## 扩展与验证

在 `fonts/` 增加字体模块，以字符映射到矩形列表，每个矩形用左下角为原点的整格坐标 `(左, 下, 右, 上)` 描述。由 `pkg.lyk` 加载并在 `_FONTS` 注册宽、高、默认净距和映射表。

在仓库根运行 `python -I -B stdlib/text/test_text.py -v`。测试对每个字符独立执行 `--check-level full` 下的 `assert_width` 和 `assert_space`，另从 GDS 边界复原单位格检查角点接触、负片面积和层次摊平结果。字库测试覆盖基本格规则，流片前仍需按目标工艺复核间距、密度等要求。
