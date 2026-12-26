# Laylark Viewer · Tauri 2 Native Desktop App

Standalone Tauri 2 native desktop application packaging the Laylark 0.2 workbench (`viewer/ui/`) with the 100% same native Rust core (`laylark-serve`, `laylark-eval`, `laylark-check`, `laylark-raster`, `laylark-view`, `laylark-record`, `laylark-host-fs`) as `laylark view`.

## Architecture & Guarantees

- **Standalone Cargo workspace**: `viewer/desktop/Cargo.toml` defines its own `[workspace]` and `Cargo.lock` so Tauri/WebView2/Win32 dependencies stay completely isolated from `impl/`.
- **In-process native core (no loopback port)**: `src/core_thread.rs` runs a dedicated single owner thread (`laylark-core`, 64 MiB stack) owning `Budget`, active `Design`, and `Engine`, reusing `impl/crates/laylark-serve/src/queries/` directly with zero duplication. Switching or closing a design cleanly drops the active `Engine`, `Design`, all `Lease`s, and the old `Budget` before creating a fresh `Budget`.
- **Zero-base64 IPC**: Binary payloads (`record`, `gds`, `replay_interval`, LLDB vector/tile frames from `control`) stream over Tauri 2 `tauri::ipc::Response` (`InvokeResponseBody::Raw`) directly to `ArrayBuffer`.
- **Zero background network egress & strict whitelist**: Cold startup and normal viewing make zero external network requests, with no telemetry, no CDN assets, and no background polling. The only permitted external endpoints are explicit user-triggered **Help > Check for Updates…** (`connect-src` allows `https://api.github.com`) and opening release pages in the system default browser (`capabilities/default.json` restricts `opener:allow-open-url` strictly to `https://github.com/layout-lark/laylark/*`).
- **OS file associations (`.lyk`, `.gds`, `.gdsii`)**:
  - **Windows NSIS (`nsis-hooks.nsh`) & WiX MSI (`file-associations.wxs` + `tauri.windows.conf.json`)**: Register ProgID `LaylarkViewer.Layout` and `Capabilities\FileAssociations` plus `OpenWithProgids` for `.lyk`, `.gds`, and `.gdsii` without overwriting existing defaults or `UserChoice`. Users can open Windows Default Apps directly via **File > File Associations…** (`open_default_apps`).
  - **macOS (`tauri.macos.conf.json`, `src/macos.rs`)**: Declares `.lyk`, `.gds`, and `.gdsii` associations and handles Finder `RunEvent::Opened` (both cold launch and hot open via `opened-files`).
  - **Linux (`tauri.linux.conf.json`)**: Declares `.lyk`, `.gds`, and `.gdsii` associations for `appimage` and `deb` bundles.
- **Self-contained frontend**: `build.rs` (and `scripts/stage-ui.mjs`) stages `viewer/ui/` into `gen/frontend/` (`index.html` + `assets/*`) so `viewer/ui/index.html` stays 100% unchanged across `laylark view`, web Worker, and desktop builds.
- **Persisted settings**: Only UI preferences and recent file paths are saved to `settings.json` under Tauri's `app_config_dir()` (or `LAYLARK_VIEWER_TEST_CONFIG_DIR` for isolated test runs) using an advisory lock and atomic temp-file replacement. Corrupt files are reported and preserved untouched.

## Usage

```sh
# Open with empty Welcome screen (Open File / Open Folder / Recent / Drag & Drop)
laylark-viewer

# Open a single .lyk file
laylark-viewer path/to/design.lyk

# Open an Appendix E.5 eval-config.json (with optional @entry override)
laylark-viewer site/src/cases/eval-config.json --entry sky_ota2

# Open a workspace folder (auto-detects eval-config.json or main.lyk)
laylark-viewer path/to/workspace/

# Expose WebView2 DevTools on loopback for automated CDP E2E tests
laylark-viewer --remote-debugging-port=9222 site/src/cases/eval-config.json
```

## Offline sidebar panel

Run the first command and open the printed URL in Chrome if using `--no-browser`.
Keep the tab open. Use its port and key for subsequent invocations.

```sh
laylark-viewer --panel-push --no-browser path/to/design.lyk
laylark-viewer --panel-exec --port PORT --key KEY state
laylark-viewer --panel-exec --port PORT --key KEY set-view --json factor=1.25
laylark-viewer --panel-exec --port PORT --key KEY --out shot.png export-png
laylark-viewer --panel-pull --port PORT --key KEY
```

Each invocation binds IPv4 loopback for one job. Push waits up to 60 seconds
for evaluation, presentation, cache verification and an IndexedDB commit.
Pull and exec wait 15 seconds by default and accept `LAYLARK_PANEL_KEY`.
Use `--timeout SEC` to override. Keep the URL private. Reloading works after
the process exits. Clearing site data removes the cached workspace.

Push accepts a source file, workspace folder, eval-config.json or a local
workspace envelope. Grant external config roots and local envelope directories
with repeated `--allow DIR`. Remote files and standalone GDS are unsupported.
The current comment slot is empty, so pull creates no output file.

## Building

Cargo runs the same Node.js staging script as Tauri. To embed the offline
runtime, build the Wasm profile first or set `LAYLARK_WASM_PATH` to a release
artifact. A GUI-only build can use `--wasm FILE` or a sibling
`laylark_wasm.wasm` at panel launch.

```sh
cargo build --manifest-path impl/Cargo.toml --locked --profile wasm --target wasm32-unknown-unknown -p laylark-wasm
```

From the repository root:

```sh
# Run native Rust unit & integration tests
cargo test --manifest-path viewer/desktop/Cargo.toml

# Build debug executable (core crates compiled with opt-level = 2)
cargo build --manifest-path viewer/desktop/Cargo.toml

# Build release executable
cargo build --release --manifest-path viewer/desktop/Cargo.toml
```

### Windows Toolchains (MSVC vs GNU)

- **MSVC (`x86_64-pc-windows-msvc`)**: Statically links the WebView2 loader into `laylark-viewer.exe`, producing a single standalone executable (recommended for release installers via `npm install && npx tauri build` inside `viewer/desktop/`).
- **GNU (`x86_64-pc-windows-gnu`)**: Builds cleanly without Visual Studio Build Tools and places `WebView2Loader.dll` next to `laylark-viewer.exe` (keep the DLL beside the executable when running). Both builds require the Windows WebView2 Runtime (preinstalled on Windows 10/11).

### Regenerating Icons

Official icons in `icons/` are generated reproducibly from `brand/exports/laylark-logo-transparent-1024.png`:

```sh
python -B viewer/desktop/scripts/gen-icons.py
```

### Real WebView2 End-to-End Tests

On Windows with WebView2 Runtime installed and Node 22+:

```sh
node viewer/desktop/tests/webview2.mjs
```
