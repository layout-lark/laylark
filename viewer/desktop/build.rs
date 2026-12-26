use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities/default.json");

    for path in ["../ui", "../../packages/runtime", "scripts/stage-ui.mjs"] {
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-env-changed=LAYLARK_WASM_PATH");
    let wasm = std::env::var_os("LAYLARK_WASM_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            manifest_dir.join("../../impl/target/wasm32-unknown-unknown/wasm/laylark_wasm.wasm")
        });
    println!("cargo:rerun-if-changed={}", wasm.display());
    let status = std::process::Command::new("node")
        .arg("scripts/stage-ui.mjs")
        .status()
        .expect("Node.js is required to stage the viewer UI");
    assert!(status.success(), "viewer UI staging failed");

    tauri_build::build();
    // Run AFTER `tauri_build::build()` because on Windows GNU, `tauri_build` is what copies
    // `WebView2Loader.dll` out of `webview2-com-sys` into `<build-dir>/<profile>/`.
    stage_gnu_test_webview2_loader();
}

/// On Windows GNU toolchains, `tauri_build::build()` places `WebView2Loader.dll` in
/// `<build-dir>/<profile>/`. Mirror it into `<build-dir>/<profile>/deps/` (for `cargo test`) and
/// into `<target-dir>/<profile>/` + `<target-dir>/<profile>/deps/` (beside `laylark-viewer.exe`
/// and test binaries, including when Cargo's `build-dir` differs from `target-dir`).
fn stage_gnu_test_webview2_loader() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "gnu" {
        return;
    }
    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    let Some(build_profile_dir) = Path::new(&out_dir)
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return;
    };

    let mut src = build_profile_dir.join("WebView2Loader.dll");
    if !src.is_file() {
        let Some(found) = find_webview2_loader_in_build_dir(build_profile_dir) else {
            return;
        };
        sync_file(&found, &src);
        src = build_profile_dir.join("WebView2Loader.dll");
    }

    let build_deps_dst = build_profile_dir.join("deps").join("WebView2Loader.dll");
    sync_file(&src, &build_deps_dst);

    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".into());
    let target_root = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
                .join("target")
        });
    let target_triple = std::env::var("TARGET").ok();
    let uses_triple_dir = target_triple.as_deref().is_some_and(|triple| {
        build_profile_dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == triple)
    });
    let final_profile_dir = if uses_triple_dir {
        target_root
            .join(target_triple.as_deref().unwrap())
            .join(&profile)
    } else {
        target_root.join(&profile)
    };

    let final_dst = final_profile_dir.join("WebView2Loader.dll");
    if final_dst != src {
        sync_file(&src, &final_dst);
    }
    let final_deps_dst = final_profile_dir.join("deps").join("WebView2Loader.dll");
    if final_deps_dst != build_deps_dst {
        sync_file(&src, &final_deps_dst);
    }
}

fn find_webview2_loader_in_build_dir(build_profile_dir: &Path) -> Option<PathBuf> {
    let target_arch = match std::env::var("CARGO_CFG_TARGET_ARCH").ok()?.as_str() {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => return None,
    };
    let build_dir = build_profile_dir.join("build");
    let new_layout_dir = build_dir.join("webview2-com-sys");
    let (search_dir, new_layout) = if new_layout_dir.is_dir() {
        (new_layout_dir, true)
    } else {
        (build_dir, false)
    };
    for entry in fs::read_dir(search_dir).ok()?.flatten() {
        let path = entry.path();
        if !new_layout && !path.to_string_lossy().contains("webview2-com-sys") {
            continue;
        }
        let candidate = path
            .join("out")
            .join(target_arch)
            .join("WebView2Loader.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn sync_file(src: &Path, dst: &Path) {
    let bytes = fs::read(src).unwrap_or_else(|e| panic!("failed to read {}: {e}", src.display()));
    if let Ok(existing) = fs::read(dst)
        && existing == bytes
    {
        return;
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|e| panic!("failed to create {}: {e}", parent.display()));
    }
    fs::write(dst, bytes).unwrap_or_else(|e| panic!("failed to write {}: {e}", dst.display()));
}
