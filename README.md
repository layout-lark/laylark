# Laylark

<a href="https://plain-analog.github.io/" rel="noopener">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://plain-analog.github.io/badges/v1/included-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://plain-analog.github.io/badges/v1/included-light.svg">
    <img alt="PlainAnalog Included" src="https://plain-analog.github.io/badges/v1/included.svg" height="24">
  </picture>
</a>

**Laylark** is a closed, deterministic layout description language and native Rust toolchain for analog and mixed-signal integrated circuits, paired with headless PNG/SVG plotting, a Tauri 2 native Desktop Viewer for large GDSII streams, and a WebAssembly browser viewer.

- **Website & Guided Tour**: <https://layout-lark.github.io/laylark/> ([English](https://layout-lark.github.io/laylark/en/) · [简体中文](https://layout-lark.github.io/laylark/zh/))
- **Laylark 0.2 Specification**: <https://layout-lark.github.io/laylark/spec/index.html> ([中文参考译本](https://layout-lark.github.io/laylark/spec/zh/index.html) · [`laylark_builtins.pyi`](https://layout-lark.github.io/laylark/spec/laylark_builtins.pyi))
- **Online WebAssembly Viewer**: <https://layout-lark.github.io/laylark/viewer/index.html>
- **CLI & Desktop Viewer Downloads**: <https://github.com/layout-lark/laylark/releases> (`core-v*` and `viewer-v*`)
- **npm Packages**: `@laylark/runtime` · `@laylark/viewer`
- **AI Agent Quick Reference**: <https://layout-lark.github.io/laylark/llms.txt> · [`skills/laylark/`](skills/laylark/SKILL.md)

---

## Repository Layout

| Directory | Contents |
| --- | --- |
| [`impl/`](impl/) | Rust workspace for the Laylark 0.2 interpreter, checker, GDSII streamer, headless PNG/SVG renderer, formatter, LSP, local server, and WebAssembly binding (`laylark-wasm`). |
| [`viewer/`](viewer/) | Shared Workbench UI (`viewer/ui/`), layer style definitions (`viewer/styles/`), and standalone Tauri 2 native desktop application (`viewer/desktop/`). |
| [`packages/`](packages/) | Publishable JavaScript/TypeScript packages: [`@laylark/runtime`](packages/runtime/) (WebAssembly Worker session) and [`@laylark/viewer`](packages/viewer/) (browser host & `?embed=1` mount API). |
| [`docs/spec/`](docs/spec/) | Authoritative English Laylark 0.2 Language Specification (31 chapters & appendices), [`docs/spec/zh/`](docs/spec/zh/) Chinese reference translation, and read-only [`laylark_builtins.pyi`](docs/spec/laylark_builtins.pyi). |
| [`conformance/`](conformance/) | Laylark 0.2 (`2026.12-r1`) conformance test suites across syntax, evaluation, geometry, hierarchy, netlists, assertions, and offline replay. |
| [`stdlib/`](stdlib/) | Pure-Laylark standard library packages (`stdlib/geometry`, `stdlib/text`). |
| [`examples/open-pdk/`](examples/open-pdk/) | Portable CMOS / analog device interfaces and open-source SKY130 & GF180MCU implementations (`OTA2`, `SHOWCASE`, device generators). |
| [`editors/vscode/`](editors/vscode/) | VS Code syntax highlighting and `laylark lsp` client extension. |
| [`skills/laylark/`](skills/laylark/) | Self-contained AI coding agent skill bundle (language rules, 11 normative assertions, CLI/render/viewer workflows, and verified `.lyk` examples). |
| [`site/`](site/) | Zero-dependency Python static site and online specification builder (`python -B site/build.py`). |
| [`brand/`](brand/) | Executable Laylark 0.2 source ([`brand/laylark-logo.lyk`](brand/laylark-logo.lyk)) and Warm Blueprint layer styles for the official Laylark mark. |
| [`release-notes/`](release-notes/) | Bilingual release notes for `core-v*` (`release-notes/core/`) and `viewer-v*` (`release-notes/viewer/`). |

## Quickstart

```bash
# 1. Check syntax, imports, and full evaluation without writing files
laylark check brand/laylark-logo.lyk --deep

# 2. Build uncompressed GDSII, manifest, evidence, and assertion reports
laylark build brand/laylark-logo.lyk --entry official_logo --out-dir out --check

# 3. Replay all normative design-intent assertions offline at full depth
laylark assert out/layout.gds out/check-evidence.json --check-level full

# 4. Render high-resolution headless PNG or SVG plots with fitted legends
laylark render brand/laylark-logo.lyk --entry official_logo --annotate -o out/logo.png
```

> **Note on Design-Intent Assertions**: Laylark's 11 normative built-in assertions (`assert_keepout`, `assert_width`, `assert_space`, `assert_enclosure`, `assert_area`, `assert_symmetric`, `assert_inside_ring`, `assert_isolated`, `assert_connected`, `assert_param_match`, `assert_count`) verify declared design intent (`docs/spec/17-reports.md` §17.6.1). Final physical and electrical tape-out signoff requires official foundry DRC and LVS tools.

## Building from Source

```bash
# Native CLI (`laylark`)
cargo build --manifest-path impl/Cargo.toml --locked --release -p laylark-cli
cargo test --manifest-path impl/Cargo.toml --locked

# WebAssembly module (`laylark_wasm.wasm`)
cargo build --manifest-path impl/Cargo.toml --locked --profile wasm --target wasm32-unknown-unknown -p laylark-wasm

# Desktop Viewer (`laylark-viewer`, Tauri 2)
node viewer/desktop/scripts/stage-ui.mjs
cargo test --manifest-path viewer/desktop/Cargo.toml --locked
```

---

## 中文简介

**Laylark** 是一门面向模拟与混合信号集成电路版图的封闭、确定性版图描述语言（`.lyk`，受限 Python 语法方言），配套原生 Rust 命令行工具链（`laylark`）、无头高分辨率 PNG/SVG 出图（`laylark render`）、面向大规模芯片级 GDSII 流式浏览的 Tauri 2 原生桌面端查看器（`laylark-viewer`）以及零安装 WebAssembly 在线查看器。

- **双轨发行版**：`core-v*` 发布四平台原生 `laylark` CLI 与 `@laylark/runtime`、`@laylark/viewer` npm 包；`viewer-v*` 发布 Windows（单文件 `.exe` / NSIS / MSI）、Linux（`.AppImage` / `.deb`）与 macOS（`arm64` / `x86_64` `.dmg`）桌面端安装包。
- **许可证**：
  - Rust 核心工具链（[`impl/`](impl/)）与原生桌面端（[`viewer/desktop/`](viewer/desktop/)）：**MIT OR Apache-2.0**（见 [`LICENSE`](LICENSE) 与 [`LICENSE-APACHE`](LICENSE-APACHE)）
  - JavaScript/TypeScript 包（[`packages/`](packages/)）、品牌标志（[`brand/`](brand/)）与网站（[`site/`](site/)）：**MIT**
  - Laylark 0.2 语言规范（[`docs/spec/`](docs/spec/)）：**CC-BY-4.0**（见 [`docs/spec/LICENSE`](docs/spec/LICENSE)）
