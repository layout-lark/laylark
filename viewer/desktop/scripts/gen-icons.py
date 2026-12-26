#!/usr/bin/env python3
"""Generate Laylark Viewer desktop icons reproducibly from the brand 1024px PNG."""

from __future__ import annotations

import io
import struct
from pathlib import Path
from PIL import Image

DESKTOP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = DESKTOP_DIR.parent.parent
SOURCE = REPO_ROOT / "brand" / "exports" / "laylark-logo-transparent-1024.png"
ICONS_DIR = DESKTOP_DIR / "icons"


def resize_rgba(img: Image.Image, size: int) -> Image.Image:
    return img.resize((size, size), Image.Resampling.LANCZOS)


def png_bytes(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def write_icns(img: Image.Image, out_path: Path) -> None:
    # Modern macOS ICNS container using PNG-encoded icon types.
    chunks: list[tuple[bytes, int]] = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
    ]
    body = bytearray()
    cache: dict[int, bytes] = {}
    for code, size in chunks:
        data = cache.get(size)
        if data is None:
            data = png_bytes(resize_rgba(img, size))
            cache[size] = data
        body.extend(code)
        body.extend(struct.pack(">I", 8 + len(data)))
        body.extend(data)
    header = b"icns" + struct.pack(">I", 8 + len(body))
    out_path.write_bytes(header + body)


def main() -> None:
    if not SOURCE.is_file():
        raise SystemExit(f"Missing brand icon source: {SOURCE}")
    ICONS_DIR.mkdir(parents=True, exist_ok=True)
    base = Image.open(SOURCE).convert("RGBA")
    if base.size != (1024, 1024):
        base = resize_rgba(base, 1024)

    for name, size in [
        ("32x32.png", 32),
        ("128x128.png", 128),
        ("128x128@2x.png", 256),
    ]:
        (ICONS_DIR / name).write_bytes(png_bytes(resize_rgba(base, size)))

    ico_sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    base.save(ICONS_DIR / "icon.ico", format="ICO", sizes=ico_sizes)
    write_icns(base, ICONS_DIR / "icon.icns")
    print(f"Generated icons in {ICONS_DIR}")


if __name__ == "__main__":
    main()
