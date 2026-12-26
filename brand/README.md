# brand：Laylark 官方标志真源

Laylark 官方标志本身就是一段合规的 Laylark 0.1 源码（[`laylark-logo.lyk`](laylark-logo.lyk)），配合 Warm Blueprint 层样式文件（[`laylark-logo.styles.json`](laylark-logo.styles.json)）。标志以 `CANVAS = box((1.5, 1.5), (24, 24))`（22.5 × 22.5 μm，1:1 正方形）为画布，`M1`（31/0 赭橙）作鸟身、`M2`（32/0 墨青）作振翼、负片 `L.neg` 挖出鸟眼与金属开槽、读回自动居中的 `VIA`（41/0 绛红白叉）连接两层金属，全图仅含 90°/135°/225°/270° 边角。

## 四个入口

一份源码通过抽象工艺接口 `LarkSpec` 与四个 `@entry` 产出不同场景的标志版图：

| 入口（`--entry`） | 用途 | 几何特点 | 全展开断言（`--check-level full`） |
| --- | --- | --- | --- |
| `official_logo` | 正式官方标志（≥ 36 px，官网 Hero、头像与展示） | 双层 `M1` + `M2` + 读回居中单大 `1.8 × 1.8 μm` `VIA` + `M2.neg` 双羽槽 + `M1.neg` 尾槽 | 5/5 `satisfied` |
| `official_small` | 缩小版（≤ 32 px，顶栏 24 px、页脚与 Favicon 16 px） | 去掉翅膀两条开槽（`wing_slotted = False`），保留单大过孔与尾槽，小尺寸锐利不糊 | 5/5 `satisfied` |
| `tapeout_dual` | 双层实际流片版 | 保留羽槽与尾槽，过孔位替换为顶层金属 `M2.neg` `1.8 × 1.8 μm` 挖空方窗，无 `VIA` 层 | 2/2 `satisfied` |
| `mono_single` | 官方黑白单色标与单层顶金属流片版 | 纯单层 `M1`，翼根负片隔槽 + `2.2 × 2.2 μm` 翼位方窗，无开槽 | 2/2 `satisfied` |

## 组织头像 PNG

[`brand/exports/`](exports/) 目录包含由 `official_logo` 导出的四款 1024×1024 PNG，均为圆角方形和圆形头像裁切预留了安全边距。

- `laylark-logo-light-1024.png`（浅色）
- `laylark-logo-dark-1024.png`（深色）
- `laylark-logo-die-1024.png`（裸片）
- `laylark-logo-transparent-1024.png`（透明背景）

## 复验说明

> 首批公开仓库包含 Laylark 0.1 语言规范、官方标志真源与预构建静态网站；参考原型与查看器样式校验工具链将在后续随实现仓库一并发布。

在配备 Laylark 0.1 参考原型与样式校验工具链的环境中，可按下列命令全量复验全部四个入口与层样式文件（4 入口均全部 `satisfied`，样式文件通过 `laylark-layer-styles/1` level 2 校验）：

```powershell
# 需配备后续发布的 Laylark 0.1 参考原型（laylark CLI / Python 模块）与查看器工具链
foreach ($e in @('official_logo', 'official_small', 'tapeout_dual', 'mono_single')) {
    python -B -m laylark check --check-level full brand/laylark-logo.lyk --entry $e
}
node viewer/styles/check.mjs brand/laylark-logo.styles.json
```

官网首页与顶栏/页脚展示的标志及 `favicon.svg` 均由构建流程直接求值 `brand/laylark-logo.lyk`（`official_logo` 与 `official_small`）生成，不维护手工 SVG 副本。
