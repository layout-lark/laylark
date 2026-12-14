# Laylark

**Closed, deterministic layout for analog and mixed-signal ICs.**

Laylark is a restricted programming language (a modified Starlark dialect with Python syntax) for describing how analog and mixed-signal IC layouts are made. It runs in its own closed, deterministic interpreter with exact `int` and rational `num` arithmetic (no `float`), strict `GRID` checks, order-independent local negative layers (`L.neg`), no solver, and opt-in process interfaces, netlists, connectivity rules, and 10 normative assertions.

- **Website**: [https://layout-lark.github.io/laylark/](https://layout-lark.github.io/laylark/en/) ([中文](https://layout-lark.github.io/laylark/zh/))
- **Online 0.1 specification**: [https://layout-lark.github.io/laylark/spec/](https://layout-lark.github.io/laylark/spec/index.html) ([128 error codes](https://layout-lark.github.io/laylark/spec/20-errors.html) · [`laylark_builtins.pyi`](https://layout-lark.github.io/laylark/spec/builtins.html))
- **Cases & WebGL2 viewer**: [https://layout-lark.github.io/laylark/en/gallery.html](https://layout-lark.github.io/laylark/en/gallery.html) (SKY130, GF180MCU, dual-process OTA2, and scenario cases)
- **For AI agents**: [https://layout-lark.github.io/laylark/llms.txt](https://layout-lark.github.io/laylark/llms.txt)

## Release scope

This initial public release publishes the **Laylark 0.1 frozen specification baseline**, the **official brand logo source**, and the **static website** (including pre-built interactive case scenes and the online specification reader). The reference Python prototype, conformance suite, and Rust implementation are not included in this initial release and will be published separately.

## Repository layout

| Path | Contents | License |
| --- | --- | --- |
| [`docs/spec/`](docs/spec/README.md) | Laylark 0.1 frozen specification (Chapters 0–21, Appendices A–I; Chinese working text; prelude MD5 `5ed1f90002c14c8cc21ba981302bcc17`) and read-only [`laylark_builtins.pyi`](docs/spec/laylark_builtins.pyi) | [CC-BY-4.0](docs/spec/LICENSE) |
| [`brand/`](brand/README.md) | Official Laylark logo written in Laylark 0.1 ([`laylark-logo.lyk`](brand/laylark-logo.lyk), 4 entries) and Warm Blueprint layer styles ([`laylark-logo.styles.json`](brand/laylark-logo.styles.json)) | [MIT](LICENSE) |
| `site/` | Pre-built static website deployed to GitHub Pages (EN/ZH pages, online 0.1 spec reader, WebGL2 case viewer, and `llms.txt`) | [MIT](LICENSE) |
| [`.github/workflows/pages.yml`](.github/workflows/pages.yml) | GitHub Actions workflow deploying `site/` to GitHub Pages | [MIT](LICENSE) |

## Brand logo as Laylark code

The official Laylark logo in [`brand/laylark-logo.lyk`](brand/laylark-logo.lyk) is itself a valid Laylark 0.1 program on a 22.5 × 22.5 μm square canvas with four verified `@entry` targets (`official_logo`, `official_small`, `tapeout_dual`, and `mono_single`) and a `laylark-layer-styles/1` style file ([`brand/laylark-logo.styles.json`](brand/laylark-logo.styles.json)).

## Licensing

- **Code, brand sources, and website**: [MIT License](LICENSE)
- **Language specification (`docs/spec/`)**: [Creative Commons Attribution 4.0 International (CC-BY-4.0)](docs/spec/LICENSE)

---

## 中文导引

**Laylark** 是一门面向模拟与混合信号集成电路版图的封闭、确定性描述语言（Python 语法的 Starlark 改造方言），以精确 `int`/`num` 有理数、严格 `GRID` 判网、本层顺序无关负片 `L.neg`、零求解器以及按需叠加的工艺接口、网表与 10 类规范性断言为核心。

- **在线官网**：[https://layout-lark.github.io/laylark/zh/](https://layout-lark.github.io/laylark/zh/)（[英文版](https://layout-lark.github.io/laylark/en/)）
- **Laylark 0.1 在线语言规范**：[https://layout-lark.github.io/laylark/spec/index.html](https://layout-lark.github.io/laylark/spec/index.html)（含 [128 项基本错误总表](https://layout-lark.github.io/laylark/spec/20-errors.html) 与 [`laylark_builtins.pyi`](https://layout-lark.github.io/laylark/spec/builtins.html)）
- **开源工艺案例与 WebGL2 查看器**：[https://layout-lark.github.io/laylark/zh/gallery.html](https://layout-lark.github.io/laylark/zh/gallery.html)
- **本仓内容**：首批公开包含冻结的 Laylark 0.1 语言规范（[`docs/spec/`](docs/spec/README.md)，中文工作文本，前导库 MD5 `5ed1f90002c14c8cc21ba981302bcc17`）、官方标志真源（[`brand/`](brand/README.md)）与静态官网（`site/`）；参考原型与 Rust 实现将在后续发布。
- **许可证**：代码、标志源码与站点采用 [MIT](LICENSE)，语言规范（`docs/spec/`）采用 [CC-BY-4.0](docs/spec/LICENSE)。
