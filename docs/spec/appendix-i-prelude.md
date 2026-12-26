# Appendix I Predeclared Prelude (Normative)

This appendix is normative. It gives the exact source text of the Laylark 0.2 predeclared prelude and specifies its loading semantics, members, digest identifier, and version evolution rules. In Laylark 0.2, the prelude defines solely the abstract root process class `BaseTech`. How process interfaces and process implementations inherit and use `BaseTech` is specified in Chapter 18, and `@abstract` and `ABSTRACT` are specified in Chapter 3, 3.7.6; the companion read-only declaration stub [`docs/spec/laylark_builtins.pyi`](laylark_builtins.pyi) for all remaining built-in types and functions in the predeclared block is provided by the toolchain for reference, IDE completion, and agent prompting, and is never loaded by the runtime interpreter (Chapter 2, 2.7.2).

## I.1 Role and Loading

I.1.1 **The prelude is Laylark source text**: The prelude is a module written in Laylark whose verbatim source text is given in I.2. It exports solely one public name, `BaseTech`, into the predeclared block (Chapter 3, 3.1.1); names beginning with `_` are private and not exported. `ABSTRACT` is a native system placeholder constant of the language and is not defined by the prelude (Chapter 3, 3.1.9 and 3.7.6).

I.1.2 **Loaded automatically without import**: Every evaluation loads the prelude unconditionally before loading any user module. The prelude belongs to the language itself rather than to any mount root (Chapter 4, 4.1.1): user code neither can nor needs to import it via `load`, and it never appears in the mount root table `roots` or the loaded source list `sources[]`. Like other non-system predeclared names, `BaseTech` may be read directly in every module and may be shadowed by a same-named module-top-level binding (Chapter 3, 3.1.8); shadowing affects only what the identifier resolves to inside that module, whereas determining whether a class "inherits `BaseTech`" always tests against the true `BaseTech` class defined by the prelude (Chapter 18, 18.1.2). Shadowing obeys the static name resolution rules of Chapter 3, Section 3.1: if a module contains any top-level binding to `BaseTech`, every occurrence of `BaseTech` across that entire module refers to that module global. For example, in `class BaseTech(BaseTech): ...`, evaluating the base-class expression reads the not-yet-assigned module global and raises `E3-2`.

I.1.3 **Provided verbatim by every interpreter**: Every conforming interpreter must provide the source text in I.2 byte-for-byte without alteration and execute it under ordinary Laylark module semantics: once top-level execution finishes, its bindings are frozen, and `BaseTech` participates in class load finalization (Chapter 3, 3.7.5). An implementation may precompile or cache the prelude internally, provided all observable behavior is identical to executing the I.2 source text. An implementation must not selectively hardcode only a subset of it, nor add, remove, or alter its members.

I.1.4 **`BaseTech` is an abstract class**: `BaseTech` is explicitly decorated with `@abstract` and declares `dbu` and `grid` as `ABSTRACT`. Under Chapter 3, 3.7.6 it is an abstract class; consequently, it is not initialized on its own as a receiver class during class load finalization, and it must not be bound as `tech=` on an entry (Chapter 18, 18.4.2, raising `E18-11`). Every process interface class and process implementation class must inherit `BaseTech` (Chapter 18, 18.1.2). Module-top-level cells that require no process-specific data declare `@cell(tech=BaseTech)`, which is compatible with every concrete process implementation.

## I.2 `BaseTech` Source Text

The following source text is UTF-8 encoded with LF (`\n`) line endings, terminated by a single trailing LF and containing no other whitespace variations. The digest identifier in I.4.1 is computed over these exact bytes.

```python
# Laylark 0.2 predeclared prelude. Every interpreter provides this text verbatim.
from __future__ import laylark_0_2

_EMPTY_LAYER_MAP = layer_map({})

@abstract
class BaseTech:
    """Root class of every process interface and process implementation."""

    dbu = ABSTRACT                   # process database unit in um
    grid = ABSTRACT                  # manufacturing grid in um
    layer_map = _EMPTY_LAYER_MAP     # source GDS layer map
    connectivity = None              # connectivity rule table, or None
    tool_config = None               # tool name -> file in the package, or None

    def BaseTech(self):
        if type(self.dbu) not in ("int", "num") or self.dbu <= 0:
            fail("dbu must be a positive number")
        if type(self.grid) not in ("int", "num") or self.grid <= 0:
            fail("grid must be a positive number")
        if floor(self.grid / self.dbu) != self.grid / self.dbu:
            fail("grid must be a positive integer multiple of dbu")

    def render_pin(self, p):
        if p.shape is not None:
            place(p.shape, layer=p.layer)
        if p.label_pos is not None:
            place(text(p.label_pos, p.name), layer=p.layer)
```

## I.3 Member Reference

In the table below, members other than `dbu` and `grid` are standard members read by the language under reserved names from the bound process implementation (Chapter 18, 18.1.3). On the bound implementation, those members (including defaults inherited from `BaseTech`) must satisfy the contracts in Chapter 18, 18.1.3, or compatibility checking raises `E18-9` (Chapter 18, 18.4.3, item 3). Each concrete implementation supplies `dbu` and `grid`; the language runtime itself does not read them, and their validity is enforced by the `BaseTech` initializer method (see below).

| Member | Value in `BaseTech` | Meaning |
| --- | --- | --- |
| `dbu` | `ABSTRACT` | Process database unit, a positive number (`int` or `num`) in μm. Design code reads it via `tech().dbu`; the active output `DBU` of a run is declared by `dbu=` on `@entry`, typically written `dbu=Sky130.dbu` (Chapter 3, 3.1.9; Chapter 5, 5.6.2) |
| `grid` | `ABSTRACT` | Manufacturing grid, a positive number (`int` or `num`) in μm that is a positive integer multiple of `dbu`. Design code reads it via `tech().grid`; the `GRID` used for off-grid checking is declared by `grid=` on `@entry` (Chapter 3, 3.1.9; Chapter 18, 18.1.3) |
| `layer_map` | Empty `layer_map` | Source GDS layer map supplied by the process implementation (Chapter 12, 12.4) |
| `connectivity` | `None` | Connectivity rule table; when `None`, checks that depend on the connectivity graph follow Chapter 15, 15.1.1 |
| `tool_config` | `None` | Dictionary mapping tool names to relative file paths within the defining class's mount root, or `None`: points external tools to tool configuration files (such as layout viewer display styles) inside that mount root (the comment in the I.2 source text is preserved verbatim). The language neither reads these files nor prescribes their format; during compatibility checking it verifies only the value shape on the bound implementation, containment within the mount root of the class that wrote the assignment, and regular-file existence (Chapter 18, 18.1.3 and 18.4.3). `BaseTech(self)` does not check `tool_config` |
| Initializer `BaseTech(self)` | Validates `dbu` and `grid` | Executed during class load finalization on every concrete class inheriting `BaseTech` (Chapter 3, 3.7.5): if `dbu` or `grid` is not a positive exact rational number, or `grid / dbu` is not an integer, `fail(...)` raises `E2-9`. When a project defines multiple entries for different processes, loaded concrete implementation classes not bound by the selected entry are checked as well |
| `render_pin(self, p)` | Default rendering (see below) | Rendering method invoked when `place(p)` places a `Pin` object with `render_pin=True` (Chapter 13, 13.4.2; Chapter 18, 18.1.7). Any override must accept `self` followed either by exactly one required ordinary parameter, or by zero required parameters while still accepting one positional argument (an optional ordinary parameter or `*args`), with no required keyword-only parameters; otherwise `E18-9` is raised (Chapter 18, 18.1.7) |

**Default rendering of `render_pin`**: When `render_pin=True`, every placed pin is rendered by the bound implementation's `render_pin` method; if the implementation does not override it, `BaseTech.render_pin` executes: if `p.shape` is not `None`, it places `p.shape` onto `p.layer`; if `p.label_pos` is not `None`, it places an ordinary `text(p.label_pos, p.name)` label onto `p.layer`. Because a pin's `layer` is always an ordinary layer (Chapter 13, 13.4.1), the default rendering can always be emitted. These placements are ordinary placements of the active cell, subject to normal grid checking and same-layer negative clipping (Chapter 8).

## I.4 Digest Identifier, Caching, and Version Evolution

I.4.1 **Digest identifier**: The identifier of the predeclared prelude is the MD5 digest of the exact UTF-8 LF source bytes in I.2, formatted as 32 lowercase hexadecimal digits. For Laylark 0.2, the prelude digest is **`7095291bba5ab78d7a3f0021c7bbeb1b`** (updating the header comment and file marker on the first two lines to `Laylark 0.2` and `from __future__ import laylark_0_2`, while keeping `_EMPTY_LAYER_MAP` and all remaining `BaseTech` bytes verbatim, totaling **1191 bytes** in UTF-8 LF including the trailing newline; the frozen Laylark 0.1 baseline digest was `5ed1f90002c14c8cc21ba981302bcc17`, preceded by earlier draft digests `38619a76d188ad015f378dad4b8362dc`, `72803249e1eecf35877ae741850ae7fa`, `398c08dd0227aa8e9b3777577aa87dca`, `366cca3353cdd4609e4c7ced9eb43e8e`, and `654ce445ced26d2c39b30ffd20603cda`). The evaluation report records the prelude digest used for the run (Chapter 17). Any implementation whose prelude yields a different digest fails to conform to this appendix.

I.4.2 **Caching**: The content of the predeclared prelude is an implicit input to every `@cell`, and any `@cell` reuse cache key must cover it (Chapter 5, 5.4.2). The hash algorithm used internally for cache keys is not prescribed by this specification.

I.4.3 **Version evolution**: The prelude is versioned and released together with the language specification. Because Laylark 0.2 is incompatible with 0.1 and forbids cross-version mixed loading (Chapter 1, Section 1.5), every Laylark 0.2 evaluation unconditionally loads the 0.2 prelude given in I.2 before any user module. Future compatible revisions may only add concrete members with defaults to `BaseTech`: newly added attributes must not be `ABSTRACT`, and newly added methods must provide concrete bodies, while existing members and their defaults remain unchanged so that interfaces and implementations written against earlier compatible versions remain complete.

I.4.4 **Related errors**: This appendix introduces no new error codes. Referencing a class that does not inherit `BaseTech` in `tech=` raises `E18-7`; a concrete class not marked `@abstract` that leaves any `ABSTRACT` member unimplemented raises `E2-12` during class load finalization (Chapter 3, 3.7.5); binding an `@abstract` class as `tech=` on an entry raises `E18-11`; a standard member value violating its contract raises `E18-9` (Chapter 18); and reading an attribute or method whose resolved value is `ABSTRACT` raises `E2-12` (Chapter 3, 3.7.6).
