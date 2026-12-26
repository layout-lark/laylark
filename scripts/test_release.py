"""Unit tests for scripts/release.py (validation, packaging, checksums, and smoke tests)."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import release  # noqa: E402


def _make_repo_fixture(
    root: Path,
    *,
    core_version: str = "0.2.0",
    cli_lock_version: str | None = None,
    runtime_version: str | None = None,
    viewer_pkg_version: str | None = None,
    desktop_version: str = "0.2.0",
    tauri_version: str | None = None,
    desktop_lock_version: str | None = None,
    core_notes: str | None = "# Laylark Core 0.2.0\n\nRelease notes.\n",
    viewer_notes: str | None = "# Laylark Viewer 0.2.0\n\nRelease notes.\n",
) -> Path:
    cli_lock_version = core_version if cli_lock_version is None else cli_lock_version
    runtime_version = core_version if runtime_version is None else runtime_version
    viewer_pkg_version = core_version if viewer_pkg_version is None else viewer_pkg_version
    tauri_version = desktop_version if tauri_version is None else tauri_version
    desktop_lock_version = desktop_version if desktop_lock_version is None else desktop_lock_version

    (root / "impl").mkdir(parents=True, exist_ok=True)
    (root / "impl/Cargo.toml").write_text(
        f'[workspace]\nmembers = ["crates/laylark-cli"]\n\n'
        f'[workspace.package]\nversion = "{core_version}"\n',
        encoding="utf-8",
        newline="\n",
    )
    (root / "impl/Cargo.lock").write_text(
        f'version = 4\n\n[[package]]\nname = "laylark-cli"\nversion = "{cli_lock_version}"\n',
        encoding="utf-8",
        newline="\n",
    )
    (root / "impl/LICENSE-MIT").write_text("MIT License\n", encoding="utf-8", newline="\n")
    (root / "impl/LICENSE-APACHE").write_text("Apache License 2.0\n", encoding="utf-8", newline="\n")

    for pkg_name, pkg_ver in (("runtime", runtime_version), ("viewer", viewer_pkg_version)):
        pkg_dir = root / "packages" / pkg_name
        pkg_dir.mkdir(parents=True, exist_ok=True)
        (pkg_dir / "package.json").write_text(
            json.dumps({"name": f"@laylark/{pkg_name}", "version": pkg_ver}, indent=2) + "\n",
            encoding="utf-8",
            newline="\n",
        )

    desktop_dir = root / "viewer/desktop"
    desktop_dir.mkdir(parents=True, exist_ok=True)
    (desktop_dir / "Cargo.toml").write_text(
        f'[package]\nname = "laylark-viewer"\nversion = "{desktop_version}"\n',
        encoding="utf-8",
        newline="\n",
    )
    (desktop_dir / "tauri.conf.json").write_text(
        json.dumps({"productName": "Laylark Viewer", "version": tauri_version}, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    (desktop_dir / "Cargo.lock").write_text(
        f'version = 4\n\n[[package]]\nname = "laylark-viewer"\nversion = "{desktop_lock_version}"\n',
        encoding="utf-8",
        newline="\n",
    )

    if core_notes is not None:
        notes_dir = root / "release-notes/core"
        notes_dir.mkdir(parents=True, exist_ok=True)
        (notes_dir / f"{core_version}.md").write_text(core_notes, encoding="utf-8", newline="\n")

    if viewer_notes is not None:
        notes_dir = root / "release-notes/viewer"
        notes_dir.mkdir(parents=True, exist_ok=True)
        (notes_dir / f"{desktop_version}.md").write_text(viewer_notes, encoding="utf-8", newline="\n")

    (root / "brand").mkdir(parents=True, exist_ok=True)
    (root / "brand/laylark-logo.lyk").write_text(
        "from __future__ import laylark_0_2\n\n@entry(tech=BaseTech, dbu=0.001, grid=0.005)\ndef official_logo():\n    pass\n",
        encoding="utf-8",
        newline="\n",
    )
    return root


class ReleaseValidationTests(unittest.TestCase):
    def test_validate_core_and_viewer_happy_paths_and_github_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_repo_fixture(Path(tmp), core_version="0.2.0", desktop_version="0.2.0-rc.1",
                                      viewer_notes="# RC1\n\nNotes.\n")
            self.assertEqual(
                release.validate("core", tag="core-v0.2.0", require_notes=True, root=root),
                "0.2.0",
            )
            self.assertEqual(
                release.validate("viewer", tag="viewer-v0.2.0-rc.1", require_notes=True, root=root),
                "0.2.0-rc.1",
            )

            gh_out = Path(tmp) / "github_output.txt"
            release.write_github_output("0.2.0", gh_out)
            release.write_github_output("0.2.0-rc.1", gh_out)
            self.assertNotIn(b"\r\n", gh_out.read_bytes())
            self.assertEqual(
                gh_out.read_text(encoding="utf-8").splitlines(),
                ["version=0.2.0", "prerelease=false", "version=0.2.0-rc.1", "prerelease=true"],
            )

    def test_real_repo_viewer_validates_cleanly(self):
        ver = release.validate("viewer", require_notes=True, root=release.ROOT)
        self.assertEqual(
            release.validate("viewer", tag=f"viewer-v{ver}", require_notes=True, root=release.ROOT),
            ver,
        )

    def test_rejects_mismatched_versions_tags_semver_and_missing_notes(self):
        cases = [
            ("bad_core_semver", dict(core_version="0.2"), "core", None, False, "Invalid Core SemVer"),
            ("bad_cli_lock", dict(cli_lock_version="0.1.9"), "core", None, False, "impl/Cargo.lock"),
            ("bad_runtime_pkg", dict(runtime_version="0.2.1"), "core", None, False, "packages/runtime"),
            ("bad_viewer_pkg", dict(viewer_pkg_version="0.0.0"), "core", None, False, "packages/viewer"),
            ("bad_core_tag", dict(), "core", "core-v0.2.1", False, "does not match core version"),
            ("wrong_line_tag", dict(), "core", "viewer-v0.2.0", False, "does not match core version"),
            ("missing_core_notes", dict(core_notes=None), "core", "core-v0.2.0", True, "Missing or empty release notes"),
            ("empty_core_notes", dict(core_notes="   \n"), "core", "core-v0.2.0", True, "Missing or empty release notes"),
            ("bad_tauri_ver", dict(tauri_version="0.2.1"), "viewer", None, False, "tauri.conf.json"),
            ("bad_desktop_lock", dict(desktop_lock_version="0.1.0"), "viewer", None, False, "viewer/desktop/Cargo.lock"),
            ("bad_viewer_tag", dict(), "viewer", "viewer-v0.3.0", False, "does not match viewer version"),
            ("missing_viewer_notes", dict(viewer_notes=None), "viewer", "viewer-v0.2.0", True, "Missing or empty release notes"),
        ]
        for label, kwargs, line, tag, req_notes, err_substr in cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory() as tmp:
                root = _make_repo_fixture(Path(tmp), **kwargs)
                with self.assertRaisesRegex(ValueError, err_substr):
                    release.validate(line, tag=tag, require_notes=req_notes, root=root)


class PackagingAndSumsTests(unittest.TestCase):
    def test_windows_zip_and_posix_tar_gz_permissions_and_checksums(self):
        with tempfile.TemporaryDirectory() as tmp:
            tpath = Path(tmp)
            root = _make_repo_fixture(tpath / "repo")
            fake_exe = tpath / "built-laylark"
            fake_exe.write_bytes(b"FAKE-LAYLARK-BINARY-PAYLOAD")

            # 1. Windows .zip
            win_out = tpath / "win_out"
            win_zip = release.package(fake_exe, "x86_64-pc-windows-msvc", win_out, root=root)
            self.assertEqual(win_zip.name, "laylark-x86_64-pc-windows-msvc.zip")
            with zipfile.ZipFile(win_zip) as zf:
                self.assertEqual(
                    sorted(zf.namelist()),
                    ["LICENSE-APACHE", "LICENSE-MIT", "NOTICE.txt", "laylark.exe"],
                )
                self.assertEqual(zf.read("laylark.exe"), b"FAKE-LAYLARK-BINARY-PAYLOAD")
                self.assertIn(b"MIT License", zf.read("LICENSE-MIT"))
                self.assertIn(b"Apache License 2.0", zf.read("LICENSE-APACHE"))
            sums_txt = (win_out / "SHA256SUMS.txt").read_bytes()
            self.assertNotIn(b"\r\n", sums_txt)
            expected_win_hash = hashlib.sha256(win_zip.read_bytes()).hexdigest()
            self.assertEqual(
                sums_txt.decode("utf-8"),
                f"{expected_win_hash}  laylark-x86_64-pc-windows-msvc.zip\n",
            )

            # 2. Linux .tar.gz with executable bit 0o755 on laylark and 0o644 on docs
            lin_out = tpath / "lin_out"
            lin_tgz = release.package(fake_exe, "x86_64-unknown-linux-musl", lin_out, root=root)
            self.assertEqual(lin_tgz.name, "laylark-x86_64-unknown-linux-musl.tar.gz")
            with tarfile.open(lin_tgz, "r:gz") as tf:
                members = {m.name: m for m in tf.getmembers()}
                self.assertEqual(
                    sorted(members),
                    ["LICENSE-APACHE", "LICENSE-MIT", "NOTICE.txt", "laylark"],
                )
                self.assertEqual(members["laylark"].mode & 0o777, 0o755)
                self.assertEqual(members["LICENSE-MIT"].mode & 0o777, 0o644)
                self.assertEqual(members["LICENSE-APACHE"].mode & 0o777, 0o644)
                self.assertEqual(members["NOTICE.txt"].mode & 0o777, 0o644)

            # 3. Deterministic sorted sums() across multiple files
            comb = tpath / "combined"
            comb.mkdir()
            (comb / "z-last.tgz").write_bytes(b"zzz")
            (comb / "a-first.zip").write_bytes(b"aaa")
            sums_file = release.sums(comb)
            lines = sums_file.read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(lines), 2)
            self.assertTrue(lines[0].endswith("  a-first.zip"))
            self.assertTrue(lines[1].endswith("  z-last.tgz"))


class SmokeTests(unittest.TestCase):
    def _write_mock_cli(self, path: Path, *, version_out: str = "laylark 0.2.0 (language 0.2)", bad_png: bool = False) -> Path:
        png_bytes = "b'NOTPNG'" if bad_png else repr(release.PNG_MAGIC + b"mock")
        path.write_text(
            "import pathlib, sys\n"
            "argv = sys.argv[1:]\n"
            f"if argv == ['--version']:\n    print({version_out!r})\n    sys.exit(0)\n"
            "cmd = argv[0]\n"
            "if cmd == 'check':\n    assert pathlib.Path(argv[1]).is_file()\n    sys.exit(0)\n"
            "if cmd == 'build':\n"
            "    out = pathlib.Path(argv[argv.index('--out-dir') + 1])\n"
            "    out.mkdir(parents=True, exist_ok=True)\n"
            "    (out / 'layout.gds').write_bytes(b'GDSII')\n"
            "    (out / 'check-evidence.json').write_text('{}', encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "if cmd == 'assert':\n"
            "    assert pathlib.Path(argv[1]).is_file() and pathlib.Path(argv[2]).is_file()\n"
            "    assert '--check-level' in argv and 'full' in argv\n"
            "    sys.exit(0)\n"
            "if cmd == 'render':\n"
            "    dest = pathlib.Path(argv[argv.index('-o') + 1])\n"
            "    if dest.suffix == '.png':\n"
            f"        dest.write_bytes({png_bytes})\n"
            "    else:\n"
            "        dest.write_text('<svg xmlns=\"http://www.w3.org/2000/svg\"/>', encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "sys.exit(2)\n",
            encoding="utf-8",
            newline="\n",
        )
        return path

    def test_smoke_passes_with_valid_mock_and_fails_on_version_or_png_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            tpath = Path(tmp)
            root = _make_repo_fixture(tpath / "repo")
            good_cli = self._write_mock_cli(tpath / "mock_laylark.py")
            release.smoke(good_cli, "0.2.0", root=root)

            with self.assertRaisesRegex(RuntimeError, "Unexpected --version output"):
                release.smoke(good_cli, "0.2.1", root=root)

            bad_png_cli = self._write_mock_cli(tpath / "bad_png.py", bad_png=True)
            with self.assertRaisesRegex(RuntimeError, "laylark render PNG failed"):
                release.smoke(bad_png_cli, "0.2.0", root=root)

    def test_main_cli_validate_writes_github_output_env(self):
        ver = release.validate("viewer", require_notes=True, root=release.ROOT)
        expected_pre = "true" if "-" in ver.split("+", 1)[0] else "false"
        with tempfile.TemporaryDirectory() as tmp:
            gh_out = Path(tmp) / "gh.out"
            with patch.dict(os.environ, {"GITHUB_OUTPUT": str(gh_out)}):
                rc = release.main(["validate", "viewer", "--tag", f"viewer-v{ver}", "--require-notes"])
            self.assertEqual(rc, 0)
            self.assertIn(f"version={ver}\nprerelease={expected_pre}\n", gh_out.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
