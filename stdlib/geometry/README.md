# geometry 0.1.0

把 `stdlib/` 加入包搜索路径，在模块顶层按版本导入。几何计算使用精确 μm，涉及 `GRID` 的函数在入口或 cell 求值时调用。包内没有工艺阈值。

```python
G = use("geometry", version="0.1.0")
```

## 阵列与焊盘

- `cut_boxes(area, size, space) -> list[Box]` 在 `Box` 内排布尽可能多的矩形。尺寸和边到边间距各自可给一个数或一对 `(x, y)`，均须为 `GRID` 的整数倍。尺寸为正，间距可为零。窗口为 `None` 或任一轴放不下时返回带标签的空列表。窗口端点先向内取整到网格。居中时低端取剩余格数的一半向下取整，奇数余量多出的一格留在高端。显式指定 `grid_sites` 的左下角原点，按 y 升序逐行、行内 x 升序返回。
- `bbox_of(shapes) -> Box | None` 合并各图形的 `.bbox()`，跳过返回 `None` 的项。保留点或线外框。没有可用外框时返回 `None`。
- `widen(b, wmin) -> Box` 将正面积矩形的宽和高分别补到至少 `wmin`。每侧增加整数个网格步，两端等量，中心不变。原始端点的离网偏移会保留。
- `legal_pad(b, wmin, min_area, vertical) -> Box` 先调用 `widen`，面积不足时沿指定方向对称补齐。`vertical=True` 补上下，`False` 补左右。最小宽度和面积均须非负。工艺特有的间距切换、非对称扩展和原装 PCell 舍入留在调用方。

例如在 `GRID = 1` 的入口内，`G.cut_boxes(box((-11, -9), (0, 0)), (2, 3), (2, 1))` 得到三列两行。第一孔左下角是 `(-11, -8)`，最后一孔右上角是 `(-1, -1)`。

## 带层图形组

沿用 `layrec` 的普通字典表示，键为 `Layer`，值为按绘制顺序排列的图形列表。空组写作 `{}`。同一组可包含不同形状和记录级图形。以下调用只构造或查询值。

| 函数 | 结果 |
| --- | --- |
| `add(r, layer, *gs)`、`put(r, layer, *gs)` | 分别追加、替换该层图形。传入一列孔时用 `*cuts` 展开。替换时保留层顺序，零个图形得到空列表。 |
| `merged(*records)` | 逐层合并。按层首次出现顺序保留键，层内按各组和各图形的输入次序追加。 |
| `shapes(r, layer)` | 返回该层图形列表，缺层返回空列表。 |
| `moved(r, dx, dy)`、`oriented(r, o)` | 整组平移、绕原点作八姿态变换。 |
| `bbox(r, layer=None)` | 所选层或全组的联合外框，无可用外框时返回 `None`。 |
| `region_of(r, layer)` | 将该层图形逐个转区域并求并。缺层、空列表返回 `None`，只有空区域时返回空区域。无面积的文字沿用 `region` 的错误。 |

新组的每层都有独立列表，包括未编辑的层和原先共用列表的层。组内的列表允许混放不同图形，`cut_boxes` 返回的带标签列表可直接传入。只有 `place_rec(r)` 在活动 cell 中按上述顺序调用 `place`，并返回一份独立的组供后续查询。

```python
# Inside a cell, with the layers and dimensions supplied by the caller.
cuts = G.cut_boxes(window, size, space)
if cuts:
    pad = G.legal_pad(G.bbox_of(cuts), min_width, min_area, True)
    group = G.add({lower: [pad], via: cuts}, upper, pad)
    G.place_rec(group)
```

## 验证

在仓库根目录执行下列命令。测试从本地 Git 对象提取指定版本的解释器到临时目录，通过真实的 `use`、`@entry` 和 `@cell` 加载本包。省略 `--prototype-ref` 时使用当前检出的原型。

```sh
python -I -B stdlib/geometry/test_geometry.py --prototype-ref 7d42992 -v
python -I -B stdlib/geometry/test_geometry.py --prototype-ref 8966954 --round2 -v
```

`--round2` 另验直接实参的嵌套标签、展开实参和只读折点。包哈希包含根目录下的文档与测试，固定依赖时使用完整目录。
