"""Stage the production Wasm workbench under an arbitrary HTTP subpath."""
import os
from pathlib import Path
import re
import shutil


class WasmError(ValueError):
    """The supplied module cannot be distributed as a site asset."""


def read_public_wasm(path, repo):
    """Validate the exact bytes to be staged, including Rust panic locations."""
    data = path.read_bytes()
    if not data.startswith(b"\0asm\x01\0\0\0"):
        raise WasmError("invalid Wasm module, set --wasm or LAYLARK_WASM")

    # Keep binary data intact. A lossy text decode can hide embedded paths.
    normalized = data.replace(b"\\", b"/").lower()
    roots = [repo, Path.home()]
    for name in ("HOME", "USERPROFILE", "CARGO_HOME", "CARGO_TARGET_DIR"):
        if os.environ.get(name):
            root = Path(os.environ[name]).expanduser()
            # Preserve rooted POSIX prefixes when inspecting cross-built inputs on Windows.
            roots.append(root if root.root else root.absolute())
    prefixes = {root.as_posix().rstrip("/").encode("utf-8").lower() + b"/"
                for root in roots if root != root.parent}
    # Ignore URL schemes such as https:// in embedded JSON schemas and RFC 6901 schema
    # pointers (/single_cell[/tech]/root) pooled adjacent to slash-prefixed strings in
    # Wasm .rodata, while keeping fail-closed rejection of real /root/... host paths.
    leak_re = (
        rb"[a-z]:/(?!/)|/(?:users|home|repositories|[a-z0-9_-]*worktree|\.cargo)/"
        rb"|(?<!/single_cell)(?<!/single_cell/tech)/root/"
    )
    if re.search(leak_re, normalized) or any(prefix in normalized for prefix in prefixes):
        raise WasmError("Wasm contains a host path. Rebuild with --remap-path-prefix "
                        "as documented in site/README.md")
    return data


def stage_viewer(repo, out, wasm):
    module = read_public_wasm(wasm, repo)
    ui = repo / "viewer/ui"
    assets = out / "assets"
    (out / "cases").mkdir(parents=True)
    assets.mkdir()
    (assets / "laylark_wasm.wasm").write_bytes(module)
    for package in ("runtime", "viewer"):
        dest = out / "packages" / package
        dest.mkdir(parents=True)
        for path in (repo / "packages" / package).glob("*.js"):
            shutil.copyfile(path, dest / path.name)

    def adapt(path, dest, *replacements):
        text = path.read_text(encoding="utf-8")
        for old, new in replacements:
            if text.count(old) != 1:
                raise ValueError(f"{path}: expected one {old!r}")
            text = text.replace(old, new)
        dest.write_text(text, encoding="utf-8", newline="\n")

    csp = ("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; "
           "style-src 'self' 'unsafe-inline'; connect-src 'self' https:; "
           "worker-src 'self'; img-src 'self' data: blob:; object-src 'none'; base-uri 'none'")
    adapt(ui / "index.html", out / "index.html",
          ("<head>", f'<head>\n<meta http-equiv="Content-Security-Policy" content="{csp}">'),
          ('href="/assets/', 'href="./assets/'), ('src="/assets/', 'src="./assets/'),
          ('id="level" value="auto"', 'id="level" value="full"'))
    for name in ("boot.js", "startup.js", "explorer.js", "syntax.js", "assertions.js", "workbench.css"):
        shutil.copyfile(ui / name, assets / name)
    for name in ("render", "styles"):
        source = ui / name
        (assets / name).mkdir()
        for path in source.iterdir():
            if path.suffix in (".js", ".json"):
                # viewer/styles exposes the UI modules via re-exports.
                public = repo / "viewer/styles" / path.name
                if name == "styles" and path.suffix == ".json" and public.is_file():
                    path = public
                shutil.copyfile(path, assets / name / path.name)
    shells = assets / "shells"
    shells.mkdir()
    for name in ("serve.js", "session.js", "embed.js", "wasm.js", "envelope.js"):
        shutil.copyfile(ui / "shells" / name, shells / name)
    adapt(ui / "shells/runtime-worker.js", shells / "runtime-worker.js",
          ("createWorkerRuntime(await r.arrayBuffer())",
           "createWorkerRuntime(await r.arrayBuffer(), {limit: 512 * 1024 * 1024})"),
          ("'/packages/runtime/", "'../../packages/runtime/"),
          ("'/assets/laylark_wasm.wasm'", "new URL('../laylark_wasm.wasm', import.meta.url)"))

    # Keep the embed API unchanged. A gallery URL selects a local palette and,
    # when opened outside the iframe, also supplies the initial workspace.
    adapt(ui / "workbench.js", assets / "workbench.js",
          ("if (channel) {\n      channel.listen", """const id=params.get('case');
    let example;
    if (id && /^[a-z0-9-]+$/.test(id)) {
      const response=await fetch(new URL('../cases/'+id+'.json',import.meta.url));
      if (!response.ok) throw Error('Unknown example');
      example=await response.json();
      styles=[{level:'pdk',name:id,doc:example.style}];
    }
    if (channel) {
      channel.listen"""),
          ("    await bootInitialWeb();",
           "    if (example) { try { await open(example.files); } finally { await revealStartup(); } } else await bootInitialWeb();"))
