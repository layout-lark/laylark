"""Validate release versions and notes, package the Laylark CLI, compute SHA-256 sums, and smoke-test builds.

Uses only Python 3.11+ standard library modules. Adapted from RNL's scripts/release.py (MIT).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parent.parent
TARGETS = (
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
)
SEMVER = re.compile(
    r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*)?"
)
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
NOTICE_TEXT = (
    "Laylark Core CLI (laylark)\n"
    "Dual-licensed under the MIT License (LICENSE-MIT) or the Apache License,\n"
    "Version 2.0 (LICENSE-APACHE), at your option.\n"
    "Laylark 0.2 language specification: Creative Commons Attribution 4.0 International (CC-BY-4.0).\n"
    "https://github.com/layout-lark/laylark\n"
)


def _locked_versions(lock_path: Path, package_name: str) -> list[str]:
    data = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    return [
        str(pkg.get("version"))
        for pkg in data.get("package", [])
        if pkg.get("name") == package_name and pkg.get("version") is not None
    ]


def validate_core(root: Path = ROOT) -> str:
    cargo_toml = root / "impl/Cargo.toml"
    cargo_lock = root / "impl/Cargo.lock"
    runtime_pkg = root / "packages/runtime/package.json"
    viewer_pkg = root / "packages/viewer/package.json"

    version = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if not SEMVER.fullmatch(version):
        raise ValueError(f"Invalid Core SemVer version in impl/Cargo.toml: {version!r}")

    locked = _locked_versions(cargo_lock, "laylark-cli")
    if locked != [version]:
        raise ValueError(
            f"impl/Cargo.lock locks laylark-cli at {locked}, expected [{version!r}]"
        )

    runtime_ver = json.loads(runtime_pkg.read_text(encoding="utf-8")).get("version")
    if runtime_ver != version:
        raise ValueError(
            f"packages/runtime/package.json version {runtime_ver!r} differs from Core version {version!r}"
        )

    viewer_ver = json.loads(viewer_pkg.read_text(encoding="utf-8")).get("version")
    if viewer_ver != version:
        raise ValueError(
            f"packages/viewer/package.json version {viewer_ver!r} differs from Core version {version!r}"
        )

    return version


def validate_viewer(root: Path = ROOT) -> str:
    cargo_toml = root / "viewer/desktop/Cargo.toml"
    tauri_conf = root / "viewer/desktop/tauri.conf.json"
    cargo_lock = root / "viewer/desktop/Cargo.lock"

    version = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))["package"]["version"]
    if not SEMVER.fullmatch(version):
        raise ValueError(f"Invalid Viewer SemVer version in viewer/desktop/Cargo.toml: {version!r}")

    tauri_ver = json.loads(tauri_conf.read_text(encoding="utf-8")).get("version")
    if tauri_ver != version:
        raise ValueError(
            f"viewer/desktop/tauri.conf.json version {tauri_ver!r} differs from Viewer version {version!r}"
        )

    locked = _locked_versions(cargo_lock, "laylark-viewer")
    if locked != [version]:
        raise ValueError(
            f"viewer/desktop/Cargo.lock locks laylark-viewer at {locked}, expected [{version!r}]"
        )

    return version


def validate(
    line: str,
    tag: str | None = None,
    require_notes: bool = False,
    root: Path = ROOT,
) -> str:
    if line == "core":
        version = validate_core(root)
    elif line == "viewer":
        version = validate_viewer(root)
    else:
        raise ValueError(f"Unknown release line: {line!r}")

    expected_tag = f"{line}-v{version}"
    if tag and tag != expected_tag:
        raise ValueError(f"Tag {tag!r} does not match {line} version {version!r} (expected {expected_tag!r})")

    notes = root / "release-notes" / line / f"{version}.md"
    if require_notes and (not notes.is_file() or not notes.read_text(encoding="utf-8").strip()):
        raise ValueError(f"Missing or empty release notes: {notes}")

    return version


def write_github_output(version: str, output_path: str | Path | None = None) -> None:
    target = output_path or os.environ.get("GITHUB_OUTPUT")
    if not target:
        return
    prerelease = "true" if "-" in version else "false"
    with open(target, "a", encoding="utf-8", newline="\n") as out:
        out.write(f"version={version}\n")
        out.write(f"prerelease={prerelease}\n")


def sums(directory: Path) -> Path:
    directory = Path(directory)
    files = sorted(
        (p for p in directory.iterdir() if p.is_file() and p.name != "SHA256SUMS.txt"),
        key=lambda p: p.name,
    )
    if not files:
        raise ValueError(f"No release files in {directory}")
    dest = directory / "SHA256SUMS.txt"
    dest.write_text(
        "".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in files),
        encoding="utf-8",
        newline="\n",
    )
    return dest


def _copy_lf_text(src: Path, dst: Path) -> None:
    text = src.read_bytes().replace(b"\r\n", b"\n").decode("utf-8")
    dst.write_text(text, encoding="utf-8", newline="\n")


def package(exe: Path, target: str, out: Path, root: Path = ROOT) -> Path:
    exe = Path(exe)
    out = Path(out)
    if target not in TARGETS:
        raise ValueError(f"Unsupported target {target!r}; expected one of {TARGETS}")
    if not exe.is_file():
        raise ValueError(f"CLI binary not found: {exe}")

    lic_mit = root / "impl/LICENSE-MIT"
    lic_apache = root / "impl/LICENSE-APACHE"
    for lic in (lic_mit, lic_apache):
        if not lic.is_file():
            raise ValueError(f"Missing required license file: {lic}")

    out.mkdir(parents=True, exist_ok=True)
    bin_name = "laylark.exe" if "windows" in target else "laylark"

    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        (stage / bin_name).write_bytes(exe.read_bytes())
        _copy_lf_text(lic_mit, stage / "LICENSE-MIT")
        _copy_lf_text(lic_apache, stage / "LICENSE-APACHE")
        (stage / "NOTICE.txt").write_text(NOTICE_TEXT, encoding="utf-8", newline="\n")

        files = sorted((p for p in stage.iterdir() if p.is_file()), key=lambda p: p.name)
        if "windows" in target:
            dest = out / f"laylark-{target}.zip"
            with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as archive:
                for path in files:
                    archive.write(path, path.name)
        else:
            dest = out / f"laylark-{target}.tar.gz"
            with tarfile.open(dest, "w:gz") as archive:
                for path in files:
                    entry = archive.gettarinfo(str(path), arcname=path.name)
                    entry.mode = 0o755 if path.name == "laylark" else 0o644
                    entry.uid = 0
                    entry.gid = 0
                    entry.uname = ""
                    entry.gname = ""
                    with path.open("rb") as source:
                        archive.addfile(entry, source)

    sums(out)
    print(dest)
    return dest


def _run_cli(exe: Path, args: list[str], cwd: Path) -> subprocess.CompletedProcess[bytes]:
    cmd = [os.fspath(exe), *args]
    if exe.suffix.lower() == ".py":
        import sys
        cmd = [sys.executable, "-B", os.fspath(exe), *args]
    return subprocess.run(cmd, cwd=cwd, capture_output=True, check=False)


def smoke(exe: Path, version: str, root: Path = ROOT) -> None:
    exe = Path(exe).resolve()
    if not exe.is_file():
        raise ValueError(f"CLI binary not found: {exe}")

    ver_res = _run_cli(exe, ["--version"], root)
    expected_ver = f"laylark {version} (language 0.2)".encode("utf-8")
    if ver_res.returncode != 0 or ver_res.stdout.strip() != expected_ver or ver_res.stderr.strip():
        raise RuntimeError(
            f"Unexpected --version output (rc={ver_res.returncode}): "
            f"stdout={ver_res.stdout!r} stderr={ver_res.stderr!r} expected={expected_ver!r}"
        )

    logo_master = root / "brand/laylark-logo.lyk"
    if not logo_master.is_file():
        raise ValueError(f"Missing smoke-test layout: {logo_master}")
    raw_logo = logo_master.read_text(encoding="utf-8")

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        if "from __future__ import laylark_0_2" in raw_logo:
            logo_path = logo_master
        else:
            logo_path = tmp_dir / "laylark-logo.lyk"
            logo_path.write_text(
                raw_logo.replace("from __future__ import laylark_0_1", "from __future__ import laylark_0_2", 1),
                encoding="utf-8",
                newline="\n",
            )

        chk = _run_cli(exe, ["check", os.fspath(logo_path)], root)
        if chk.returncode != 0:
            raise RuntimeError(
                f"laylark check failed (rc={chk.returncode}): stdout={chk.stdout!r} stderr={chk.stderr!r}"
            )

        out_dir = tmp_dir / "build"
        bld = _run_cli(
            exe,
            ["build", os.fspath(logo_path), "--entry", "official_logo", "--out-dir", os.fspath(out_dir), "--check"],
            root,
        )
        if bld.returncode != 0:
            raise RuntimeError(
                f"laylark build failed (rc={bld.returncode}): stdout={bld.stdout!r} stderr={bld.stderr!r}"
            )

        gds_path = out_dir / "layout.gds"
        evd_path = out_dir / "check-evidence.json"
        if not gds_path.is_file() or not evd_path.is_file():
            raise RuntimeError(f"laylark build did not emit layout.gds and check-evidence.json in {out_dir}")

        asr = _run_cli(
            exe,
            ["assert", os.fspath(gds_path), os.fspath(evd_path), "--check-level", "full"],
            root,
        )
        if asr.returncode != 0:
            raise RuntimeError(
                f"laylark assert failed (rc={asr.returncode}): stdout={asr.stdout!r} stderr={asr.stderr!r}"
            )

        png_path = tmp_dir / "logo.png"
        rnd_png = _run_cli(
            exe,
            ["render", os.fspath(logo_path), "--entry", "official_logo", "--annotate", "-o", os.fspath(png_path)],
            root,
        )
        if rnd_png.returncode != 0 or not png_path.is_file() or not png_path.read_bytes().startswith(PNG_MAGIC):
            raise RuntimeError(
                f"laylark render PNG failed (rc={rnd_png.returncode}): "
                f"stdout={rnd_png.stdout!r} stderr={rnd_png.stderr!r}"
            )

        svg_path = tmp_dir / "logo.svg"
        rnd_svg = _run_cli(
            exe,
            ["render", os.fspath(logo_path), "--entry", "official_logo", "--annotate", "-o", os.fspath(svg_path)],
            root,
        )
        if rnd_svg.returncode != 0 or not svg_path.is_file() or b"<svg" not in svg_path.read_bytes():
            raise RuntimeError(
                f"laylark render SVG failed (rc={rnd_svg.returncode}): "
                f"stdout={rnd_svg.stdout!r} stderr={rnd_svg.stderr!r}"
            )

    print(f"Smoke passed: {exe}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)

    check = commands.add_parser("validate", help="Validate version consistency, tag, and release notes")
    check.add_argument("line", choices=("core", "viewer"))
    check.add_argument("--tag")
    check.add_argument("--require-notes", action="store_true")

    pack = commands.add_parser("package", help="Package CLI binary with licenses and SHA256SUMS.txt")
    pack.add_argument("--exe", type=Path, required=True)
    pack.add_argument("--target", choices=TARGETS, required=True)
    pack.add_argument("--out", type=Path, required=True)

    test = commands.add_parser("smoke", help="Smoke-test an extracted CLI binary on brand/laylark-logo.lyk")
    test.add_argument("--exe", type=Path, required=True)
    test.add_argument("--version", required=True)

    checksums = commands.add_parser("sums", help="Write deterministic sorted SHA256SUMS.txt in directory")
    checksums.add_argument("directory", type=Path)

    args = parser.parse_args(argv)
    if args.command == "validate":
        version = validate(args.line, args.tag, args.require_notes)
        print(version)
        write_github_output(version)
    elif args.command == "package":
        package(args.exe, args.target, args.out)
    elif args.command == "smoke":
        smoke(args.exe, args.version)
    elif args.command == "sums":
        sums(args.directory)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
