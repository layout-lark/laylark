# Laylark 0.2 网站

默认构建本地草稿，输出到 `site/dist/`。构建和发布预览都不会部署网站，也不写入其他仓库。

## 构建与预览

在仓库根目录运行。构建脚本只用 Python 3.11+ 标准库。完整构建及测试还需要同一版本的 Rust CLI 和经过路径重映射的 Wasm 模块。已有合格产物时，可以跳过 Cargo 步骤。

```powershell
$env:CARGO_TARGET_DIR = Join-Path ([IO.Path]::GetTempPath()) ("laylark-site-" + [guid]::NewGuid())
cargo build --manifest-path impl/Cargo.toml --locked --release -p laylark-cli
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
try {
    $env:CARGO_ENCODED_RUSTFLAGS = @(
        "--remap-path-prefix=$HOME=/user"
        "--remap-path-prefix=$cargoHome=/cargo"
        "--remap-path-prefix=$($PWD.Path)=/src"
        "--remap-path-prefix=$env:CARGO_TARGET_DIR=/target"
    ) -join [char]31
    cargo build --manifest-path impl/Cargo.toml --locked --profile wasm --target wasm32-unknown-unknown -p laylark-wasm
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
}
$env:LAYLARK_BIN = Join-Path $env:CARGO_TARGET_DIR 'release/laylark.exe'
$env:LAYLARK_WASM = Join-Path $env:CARGO_TARGET_DIR 'wasm32-unknown-unknown/wasm/laylark_wasm.wasm'
python -B site/build.py --check
python -B site/build.py --status
python -B -m unittest discover -s site -p "test_*.py"
python -B site/build.py
python -B site/build.py --publish --out "$env:CARGO_TARGET_DIR/public-preview"
python -B -m http.server 8642 --bind 127.0.0.1 --directory site/dist
```

打开 <http://127.0.0.1:8642/>。根页优先采用上次选择的语言，其次采用浏览器语言，默认英语。查看器通过 HTTP 加载 ES 模块、Worker 和 Wasm。完成测试后可清理本次创建的临时目录。

Rust 的报错位置可能将本机绝对路径写入 Wasm。上面的参数同时作用于依赖和项目源码，使用字符 31 分隔参数以支持带空格的路径。重叠时后面的映射优先。草稿和发布构建在复制前检查二进制内容，公开目录自检还会重新扫描每个 `.wasm` 文件。如发现用户目录、仓库或 Cargo 路径，请按上方命令重新编译并确认 `--wasm` 指向新产物。

- `--laylark-bin PATH` 优先于 `LAYLARK_BIN`。未指定时先查 `impl/target/release/laylark[.exe]`，再查 PATH。
- `--wasm PATH` 优先于 `LAYLARK_WASM`。默认在 `impl/target/wasm32-unknown-unknown/` 下依次查找 `wasm/` 与 `release/` 中的 `laylark_wasm.wasm`。
- `--check` 和 `--status` 无需 CLI 或 Wasm，不写文件。发布语言的缺译和过期键均应为零。
- `--out DIR` 会清空并重建目标目录，请选用专用输出目录。`--publish` 移除草稿徽标和 `noindex`，切换公开页脚，仅在内容页和规范页触发本地 `laylark:pageview` 事件。两种模式均使用系统字体，不发送外部请求。
- `--base-url URL` 为 `llms.txt` 填入以斜线结尾的站点地址。`--incubating` 加入尚未发布的语言。

## 从源码到版图

`build.py` 为每个正例运行 `laylark build`、`laylark check` 和离线 `laylark assert`。`scripts/artifacts.py` 用 GDSII 图元、I-06 求值记录中的放置来源、E.2 结构清单、E.3 检查证据与 E.4 报告生成绘图数据。反例须返回指定的错误码。双语示例只允许注释不同。

`src/cases/eval-config.json` 挂载应用和器件库。应用通过 `load("@cells/…", …)` 装配八个入口（含双工艺 `INV_STAGE` 反相器级 8/8 全深度断言、双工艺 `SHOWCASE`、双工艺 `OTA2` 25/25 全深度断言及双工艺多根阵列）。工艺数据和器件生成器改编自 `examples/open-pdk/`，数值来源与许可见各工艺目录的 `ORIGIN.md` 和 `LICENSE`。几何辅助函数改编自 `stdlib/geometry/`。每张卡片使用原工艺的图层样式和 CLI 生成的几何。双工艺 OTA2 共用 `app/ota.spi`，仅在 `full` 深度断言结果均为 25 项满足时展示该计数。

`scripts/viewer_stage.py` 将 `viewer/ui/`、`viewer/styles/`、`packages/runtime/`、`packages/viewer/` 的浏览器资源和本地 Wasm 放入 `dist/viewer/`。案例 JSON 携带源文件、E.5 配置和样式。案例页通过 `?embed=1` 与显式父页面来源装载工作区。Worker 使用 512 MiB 预算上限构建 LLDB v1 显示数据，支持 WebGL2 与 Canvas 2D，点击 Run check 可离线生成 E.4.2 报告。

## 页面与结构件

| 页面 | 内容 |
| --- | --- |
| `index.html` | 标志源码彩蛋、真实跨工艺 `INV_STAGE` 切换与双向高亮、六项对照、简要时间线 |
| `language.html` | 0.2 语言导览、模块挂载、11 类规范性断言和规范目录 |
| `spec/` | 从 `docs/spec/` 自适应渲染 31 篇章节与附录（当 `docs/spec/` 切换为英文权威版且存在 `docs/spec/zh/` 时同步输出 `spec/zh/` 中文参考译本），清除内部注记。130 个错误码中 110 个有效、20 个作废保留。附录 I 前导库 MD5 为 `7095291bba5ab78d7a3f0021c7bbeb1b`。类型桩可浏览与下载 |
| `gallery.html` | SKY130 与 GF180MCU 八个工作区（`INV_STAGE`、`SHOWCASE`、双工艺 `OTA2`、多根阵列）和交互查看器 |
| `tools.html` | Rust 工具链、无头 `laylark render` PNG/SVG 出图、原生桌面端与 Wasm 查看器、2026.12-r1 一致性测试套件 |
| `agents.html`、`llms.txt` | AI Agent 视觉闭环工作流、受控桥接与面板模式、可运行示例、规则与实际诊断 |
| `timeline.html` | 按月记录公开里程碑，列出后续候选方向 |

各页共用的结构件，都照 RNL：

- **顶栏**（`src/_layout.html`）：标志与字标、“草稿”标记、页面菜单（首页、语言、案例、工具、Agent、GitHub，GitHub 指向 `https://github.com/layout-lark/laylark`）、目录按钮（有目录条的页才有）、语言菜单、深浅主题切换；顶栏下是阅读进度条。窄屏时页面菜单收进左上角的按钮，宽度阈值按语言写在 `i18n/languages.json` 的 `nav_breakpoint`；1000px 以下目录条收进目录按钮。
- **首页 hero**：眉题与状态标签、铭牌（`hero-brand`）、副题、按钮，右侧是项目标题栏（`titleblock`）。
- **子页 hero**：眉题、大标题、导语（`tour-hero`）。
- **目录条**（`#toc`）：正文左侧，滚动时标出当前一节。
- **编号的节**（`section.sheet`，`sheet-no` 写 `01 · 示例` 这样的编号）。
- **时间线**（`ol.tl`）：首页显示最近 3 个里程碑、“完整进度”链接和下一步候选；进度页显示全部。
- **翻译提示**：页面没有完全译成本语言时，hero 下方的提示（见下文）。
- **页脚**：草稿/发布声明（`--publish` 切换）、另见（完整进度、`llms.txt`、GitHub、代码与站点 MIT · 规范 CC-BY-4.0）。

## 改文字：每页的文字在哪

**英文是源语言，写在 `src/`；中文在 `i18n/zh/site/` 的目录里，按英文原文对照。** 改一段文字，要同时动英文和它的中文：

| 要改的文字 | 英文在 | 中文在 |
| --- | --- | --- |
| 某页正文、标题与描述（文件开头注释里的 `title:`、`description:`） | `src/<页>.html` | `i18n/zh/site/<页>.html.json` |
| 顶栏、页脚、跳到正文 | `src/_layout.html` | `i18n/zh/site/_layout.html.json` |
| 主题按钮的提示 | `src/assets/site.js` | `i18n/zh/site/assets/site.js.json` |
| 时间线的条目 | `src/timeline.json` | `i18n/zh/site/timeline.json.json` |
| 案例卡片的标题、说明、标签 | `src/cases.json` | `i18n/zh/site/cases.json.json` |
| 规范目录的“性质”一栏 | `src/spec.json` | `i18n/zh/site/spec.json.json` |
| 规范目录的英文章名 | `src/spec.json` 的 `title_en` | 中文章名取自 `docs/spec/` 各章首行，不用改 |
| 顶栏菜单、时间线的“下一步”“完整进度”、代码与版图的图注、案例卡片的元信息、规范目录表头等构建脚本生成的短句 | `i18n/languages.json` 里英文条目的 `messages` | `i18n/zh/site/messages.json`，按消息名对照 |
| 示例代码与注释 | `src/examples/NAME.lyk`；中英注释不同的写成 `NAME.en.lyk` 与 `NAME.zh.lyk` | 同左 |
| `llms.txt` | `src/llms.txt` | 只有英文 |

写法：

- 源文件里每段要翻译的文字写成 `<en>…</en>`，在正文、属性值、脚本字符串里都一样，例如 `<h2><en>Why a language for layout</en></h2>`、`aria-label="<en>Contents</en>"`。
- 目录是一个 JSON 对象，键是英文原文（连续空白算一个空格），值是译文：`{"Why a language for layout": "为什么要一门版图语言"}`。值为 `null` 表示还没译，显示英文；`""` 表示有意留空。
- **改了英文，目录里旧的键就不再匹配**：把它改成新英文、改好译文。`python -B site/build.py --status` 会把旧键列为 stale，把没有译文的新英文列为 missing。
- 同一个文件里同一句英文要译成两种说法时，给其中一处写上下文：`<en ctx=tour-map>The language</en>`，目录里的键是 `tour-map|The language`。
- 译文保留英文里的占位符（`{{llms}}` 这类）和元素的开闭（`<code>…</code>`、`<b>…</b>`）；脚本里的译文不能多出直引号和反斜杠（用 `’ “ ”`）。
- 只给某一种语言看的内容放在 `<!--zh-CN-->…<!--/zh-CN-->` 之间，别的语言看的替代内容放在 `<!--not-zh-CN-->…<!--/not-zh-CN-->` 之间。
- 一时图方便，也可以先在源文件里写成 `<zh>中文</zh><en>English</en>`，再运行 `python -B site/scripts/migrate_site.py`，它把中文移进对应目录、源文件只留英文。构建拒绝留在源文件里的 `<zh>`。

## 校验

`python -B site/build.py --check`（也是单元测试的一项）检查：

- 每个分组以英文结尾，没有写在英文旁边的译文，没有落单、嵌套或重复的语言标记；
- 目录是合法 JSON，值是字符串或 `null`；译文的占位符不超出英文，元素开闭与英文一致；目录对应的源文件存在；
- 数据文件（`timeline.json` 等）只有英文；时间线的日期只到月；
- 校验案例标识和工艺、示例版本标记，以及规范目录与源文件的一一对应关系。
- 英文页没有中文字符；任何页面都没有标成别的语言（`lang=`）的内容，语言菜单里的语言名除外；
- 每页正好一个 `{{translation-notice}}`，外框里顶栏后正好一个 `{{ai-translation-notice}}`。

## 翻译机制

照搬 RNL 的做法：

- **语言登记表** `i18n/languages.json`：语言代码、本名、简称、`html_lang`、浏览器语言匹配（`matches`）、系统字体、菜单收起的宽度、英文的共用消息；`status: "published"` 的语言才进菜单和根页的语言协商，否则只在 `--incubating` 时构建。中文的共用消息在 `i18n/zh/site/messages.json`，不写在登记表里。
- **目录** `i18n/<语言>/site/<src 下的路径>.json`，每个源文件一个。
- **翻译不足的提示**：一页（连同外框与脚本）的分组译出不到 80% 时整页显示英文，hero 下方用英文说明“本页尚无某语言版本”；80% 以上但不全时照常显示，缺的部分用英文，提示更淡。标了 `ai_translated` 的语言在每页顶栏下另有一条“由 AI 从英文译出”的提示。
- **浏览器语言协商**：根页 `index.html` 先看上次在语言菜单里的选择（`localStorage` 的 `laylark-site-language`），再看浏览器语言，最后用英文；没有脚本时去 `en/`。切换语言时停在同一节。
- **机制代码** `scripts/site_i18n.py`（登记表、分组、目录、提示、语言菜单）与 `scripts/migrate_site.py`（迁移），改编自 RNL 的同名脚本。

加一种语言：在 `i18n/languages.json` 加一条（先不写 `status`），在 `i18n/<代码>/site/` 下按需建目录，用 `--incubating` 构建预览；译够了再把 `status` 改成 `published`。详见 [`i18n/README.md`](i18n/README.md)。

## 内容从哪来，怎样保证不说错

- 语言规则以 `docs/spec/` 为准。断言只验证设计意图（§17.6.1），最终物理和电气签核需要官方 DRC 和 LVS 工具。
- 可运行的示例和案例必须随构建验证。区分求值错误、断言违例和未检查的实例。
- 时间线只列能公开的里程碑与下一步候选，日期只记到月（`YYYY-MM`）。不写会话、服务器、人名、内部工单，也不写保密工艺数据。

## 源文件

| 路径 | 内容 |
| --- | --- |
| `build.py` | 构建脚本，只用标准库 |
| `scripts/site_i18n.py`、`scripts/migrate_site.py`、`scripts/spec_md.py` | 翻译机制、迁移脚本，以及纯 Python 规范 Markdown / 轻量公式渲染与内部注记清洗器 |
| `i18n/languages.json`、`i18n/<语言>/site/` | 语言登记表与各语言的目录 |
| `src/_layout.html` | 各页共用的外框：图标、顶栏、页脚 |
| `src/*.html` | 各页正文；开头的注释块写 `title:` 与 `description:` |
| `src/examples/` | 示例：`NAME.lyk`；中英注释不同的写成 `NAME.en.lyk` 与 `NAME.zh.lyk`；预期报错的写成 `NAME.err.lyk`；有多个入口的按入口各跑一次 |
| `src/cases.json`、`src/timeline.json`、`src/spec.json` | 案例说明、时间线、规范章节（只有英文） |
| `src/llms.txt` | `llms.txt` 的源文件 |
| `src/assets/` | `site.css`（样式；`{{brand-css}}` 填入官方标志 Warm Blueprint 配色，`{{locale-css}}` 按语言填入字体与菜单宽度）、`site.js`（主题、菜单、目录、进度条、Hero 标志源码彩蛋、代码与版图互相高亮、案例查看器）、`languages.css` 与 `languages.js`（语言菜单）；`favicon.svg` 由构建从 `site/src/laylark-logo.lyk` 自动生成 |
| `test_build.py` | 单元测试 |

输出：`dist/<语言>/` 下是各页与该语言的 `assets/`，`dist/index.html` 是根页，`dist/spec/` 是 Laylark 0.2 在线只读规范站（31 章 + `builtins.html` + `laylark_builtins.pyi`），`dist/viewer/` 是查看器（各语言共用），`dist/llms.txt`。

### 标记

| 标记 | 替换成 |
| --- | --- |
| `{{demo:NAME}}`、`{{pdk-demo}}` | 代码与版图并排双向高亮（`{{pdk-demo}}` 为首页 SKY130 / GF180MCU 跨工艺实时切换舞台） |
| `{{code:NAME}}`、`{{code:NAME:A-B}}` | 示例的代码（第 A 到 B 行） |
| `{{output:NAME}}`、`{{error:NAME}}` | Rust CLI 的输出、报错 |
| `{{layout:NAME}}`、`{{layout:A B}}` | Rust CLI 算出的版图；给两个时同一比例并排 |
| `{{fig:NAME}}`、`{{scene:PROJECT:ENTRY}}` | 精简内联版图 SVG（用于首页优势对比舞台；后者取自已导出案例并保留真实 PDK 配色） |
| `{{src:PATH:A-B}}` | 仓库里某个文件的原文 |
| `{{cases}}`、`{{cases:open-pdk}}`、`{{cases:scenario}}`、`{{timeline:short}}`、`{{timeline:full}}`、`{{spec-entry}}`、`{{spec-index}}`、`{{viewer-lang}}` | 由数据文件或当前语言/规范目录模式生成的部分 |
| `{{translation-notice}}` | 翻译不足的提示，每页一个，放在 hero 之后 |
| `{{llms}}` | `llms.txt` 的地址 |

## 视觉与许可证

- 标志：官方定稿云雀标志直接由 `site/src/laylark-logo.lyk`（1:1 正方形画布 `1.5..24`）经 Rust CLI 求值并按 `brand/laylark-logo.styles.json` Warm Blueprint 配色生成（Hero 使用 `official_logo`，顶栏/页脚与 `favicon.svg` 使用 `official_small`）；字标 “Lay**lark**”，后半用主色。点击首页 Hero 标志可展开查看真实 `.lyk` 源码。
- 颜色：暖纸色底；主色赭石（第一层金属），第二色青绿（第二层金属），通孔是交叉线的绯红。版图里同一层号在全站用同一种颜色与斜线填充。节号前的小方块、时间线的节点、阅读进度条都用斜线填充，像版图上的图形。
- 母题：hero 的淡点阵，取制造网格之意。
- 许可证：代码、标志与站点采用 MIT；语言规范采用 CC-BY-4.0。

不使用 RNL 的标志、配色与字体；只沿用它的页面结构和机制。
