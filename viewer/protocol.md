# 后端协议：工作区进，场景文档出

状态：早期过渡构建请求协议（`laylark-build/1`）存档说明。

> **历史过渡协议说明**：本文记录早期 `laylark-build/1` 构建帧协议；Laylark 0.2 正式工具链（原生桌面端、WebAssembly Worker 核心与静态站点读取器）均已切换至求值记录与 `LLDB v1` 显示会话协议（参见 [`README.md`](README.md)）。下文仅作格式演进存档保留。

界面经外壳（`ui/shell.js`）请求后端。后端拿一个工作区和一个入口，求值，交回一份 `laylark-scene/1` 场景文档（[`scene-format.md`](scene-format.md)）。

本文写两层：

- **构建请求**：后端本身的协议。本机程序与原型之间用它；正式核心的浏览器后端（Worker 里的 WebAssembly）与桌面后端将来实现同一个请求。
- **本机程序的 HTTP 接口**：页面与 `local/serve.py` 之间的接口，本机外壳 `ui/shells/local.js` 用它。

## 1. 构建请求 `laylark-build/1`

请求是 UTF-8 JSON：

```json
{"format": "laylark-build/1",
 "workspace": {"root": "主文件所在目录（绝对路径）", "main": "top.lyk",
               "paths": ["包搜索路径", "..."], "gds_paths": ["GDS 搜索路径", "..."]},
 "entry": "main",
 "edits": {"pkg/a.lyk": "未保存的文本"},
 "limits": {"steps": 20000000, "depth": 400},
 "omit_files": ["页面已有的文件", "..."]}
```

- 文件路径都相对 `root`，用 `/` 分隔。包括 `main`、`edits` 的键、`omit_files`，以及回复里的全部文件与位置。
- `edits` 是页面上改过而没保存的文本，求值时代替磁盘上的内容，不写盘。
- `entry` 为 `null` 时用唯一的入口。
- `limits` 是原型已有的步数与深度上限。

回复是一帧：

```text
"LLRS" | u32 元数据长度 | 元数据（UTF-8 JSON） | laylark-scene/1 容器（成功时）
```

元数据：

```json
{"format": "laylark-build-result/1", "ok": true, "entry": "main", "size": 293000,
 "timings": {"import": 0.1, "eval": 1.7, "view": 0.3, "scene": 0.1},
 "log": [], "problems": [], "warnings": []}
```

- `problems` 里每条有 `severity`、`kind`、`code`、`message`，可选 `loc {file, line, col}`、`hint`、`context`、`limit`、`trace`。
- `kind` 的取值：`error` 基本错误；`abort` 资源中止；`unimplemented` 原型尚未实现；`host` 宿主错误。本机程序还可能给 `timeout` 超时、`cancelled` 被更新的请求取代。
- `warnings` 为可选顶层数组（`laylark-build-result/1` 兼容扩展，版本号不变），与 `problems` 分流、与 `eval-report` 的分类告警字段分开：
  - 新后端无告警时返回 `[]`；旧后端可省略该键。页面把缺键与 `[]` 区分处理，缺键时不推断已采集或无告警。
  - 每项为 `{"severity": "warning", "code": "warning:int-from-num" | "warning:bbox-redefined", "message": "...", "loc": {"file": "...", "line": 1, "col": 1}, "previous_loc": {"file": "...", "line": 1, "col": 1} | null}`，`loc` / `previous_loc` 坐标口径与 `problems[].loc` 一致。
  - 按动态执行顺序排列、不去重；构建失败时保留已发生的告警；告警本身不改变 `ok` 或场景数据（仍保留场景的实际几何 `bbox`）。
- 失败时 `ok` 为 false，帧里没有场景。

早期后端子进程的处理方式：

- 从标准输入读一个请求，向标准输出写一帧，然后退出。
- `edits` 的做法：在这个进程里包一层 `open`，读到这些文件时给页面传来的文本，原型本身不改。

## 2. 本机程序的 HTTP 接口

`local/serve.py` 只监听 `127.0.0.1`。

### 2.1 启动、会话密钥与请求检查

1. 程序打印一次性地址 `http://127.0.0.1:PORT/__start?t=TOKEN`。令牌只能用一次，而且只有对的令牌才算用掉。
2. 打开它会被转到 `/?shell=local#k=KEY`（若启动时指定了 `MAIN.lyk`、`--project` 或 `--entry`，则附上 `project=` / `entry=` 查询参数）。会话密钥放在网址片段里，片段不会发给任何服务器。
3. 页面把密钥存进本标签页的 `sessionStorage`，以后每个请求都在 `X-Laylark-Key` 头里带上（`ui/shells/local-key.js`）。不用 cookie，因为浏览器会把 cookie 发给同一地址的所有端口。

每个请求还要过这些检查：

- `Host` 只能是 `127.0.0.1`、`localhost` 或 `[::1]`，端口不限。这样可以防 DNS 重绑定，又允许 `ssh -L` 改端口。
- 有 `Origin` 时，必须是本机地址且同源。
- 请求体上限 64 MiB，只收 `application/json`。

### 2.2 接口

| 方法与路径 | 请求 | 回复 |
| --- | --- | --- |
| `GET /`、页面文件 | — | `ui/` 下的 `.html`、`.js`、`.css`、`.svg`，不需要密钥；不带查询的 `/` 转到 `/?shell=local` |
| `GET /api/projects` | — | `[{id, title, group}]` |
| `GET /api/project?id=` | — | `{id, title, main, entries, files: [{path, text, md5}]}` |
| `POST /api/build` | `{project, entry, edits}` | 第 1 节的回复帧，`application/octet-stream` |
| `POST /api/read` | `{project, paths}` | `{files: [{path, text, md5}]}`，按磁盘上现在的内容 |
| `POST /api/save` | `{project, files: [{path, text, md5}], overwrite}` | 200 `{files: [{path, md5}]}`，或 409 `{conflicts: [{path, md5}]}` |
| `GET /api/bench-scene?name=` | — | `bench/out/NAME.llsc`，只用于测渲染 |

- **构建**：本机程序把项目换成第 1 节的工作区，交给后端子进程。
  - 总有一个已经导入原型的子进程预先等着。
  - 超过墙钟超时（缺省 60 s）就杀掉，回复 `timeout`。
  - 新的构建请求到达时，杀掉还在跑的那个，旧请求回复 `cancelled`。
  - 回复里的场景不带项目自己的文件（`omit_files`），因为页面已有。
- **保存**：只写项目目录里已有的 `.lyk` 文件。
  - 每个文件带页面读入时的 MD5。有一个文件在磁盘上已经不是那个内容，就一个也不写，回复 409；页面问覆盖、重读还是取消，选覆盖时带 `overwrite: true` 再发一次。
  - 写回时沿用文件原来的换行符。
- **只读写项目目录**：`save` 与 `build` 的 `edits` 只接受项目目录（主文件所在目录，以及项目列出的其他目录，例如开源工艺案例的 `common/`）之下的 `.lyk` 路径；`project` 与 `read` 另允许只读读取同范围内的 `.spi` 配套网表文件（返回带 `"readonly": true`）。绝对路径、`..` 越界、非允许后缀、以及尝试修改/保存 `.spi` 一律 400。
- 回复都带 `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`，另有 `nosniff`、`no-referrer`、`no-store`。

## 3. 静态外壳读的文件

`local/export_static.py` 预先跑好构建，写出页面和 `data/static.json`：

```json
{"format": "laylark-static/1",
 "projects": [{"id": "...", "title": "...", "group": "...", "main": "top.lyk", "entries": ["main"],
               "files": [{"path": "top.lyk", "text": "..."}],
               "builds": {"main": {"meta": {...}, "scene": "scenes/ID--main.llsc"}}}]}
```

- `meta` 是第 1 节的元数据。
- `scene` 指向一个单独的场景容器文件；构建失败时为 `null`。

## 4. 留给以后的

- **增量**（V3）：请求可以带上次场景的摘要，回复只带改了的结构。
- **查询**：点选、框选、精确连通追踪（Mark Net，含 `stop`/`within`/`pin_map` 与纯点 pin 闭集附着）等须由后端基于精确几何与连通规则应答；页面不得由浮点显示场景反推精确连通。
- **能力守门与抗伪造**：现行 `laylark-scene/1` 缺少精确连通规则、版本化检查证据与统一逻辑生成身份对照表，本机外壳、静态外壳与 `sceneCapabilities()` 一律将 `connectivity`、`assertions`、`check_full` 报为 `false`，绝不伪造电气或断言能力。
- **检查证据与身份映射**：`laylark check`（初筛 / `--full`）证据叠加须通过后端新协议与统一逻辑生成身份接入，不得凭旧场景的字符串 `gen_id` 或同名同号硬连；非阻断求值告警已通过第 1 节 `laylark-build-result/1` 的可选 `warnings` 字段兼容传递。
- **监视文件变化**：本机程序发现磁盘上的文件改了，主动告诉页面。
- **在图上编辑写回**（V6）。
