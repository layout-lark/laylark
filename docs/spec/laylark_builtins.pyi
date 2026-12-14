"""Official read-only built-in type declaration stub for Laylark 0.1 (Laylark 0.1 frozen baseline).

NON-RUNTIME / READ-ONLY NOTICE:
- This `.pyi` file is documentation and static-analysis metadata ONLY, intended
  for human/spec lookup, `laylark-lsp` completion/hover/signature help, and
  LLM/agent prompting.
- NO Laylark interpreter reads, parses, executes, or caches this file at runtime.
  It MUST NOT affect the runtime prelude MD5, `@cell` cache keys, GDS output, or
  conformance results, and `.lyk` sources MUST NOT `load` or `use` it.
- The runtime prelude (`docs/spec/appendix-i-prelude.md`) stays minimal (only `BaseTech`) and
  remains the sole executable source for `BaseTech`.
- Ordinary standard packages such as `stdlib/geometry/pkg.lyk` (`geometry@0.1.0`) are loaded via
  `G = use("geometry", version="0.1.0")` under search root `stdlib/`. They are
  NOT predeclared built-ins and are intentionally NOT defined in this stub.

STATUS TAGS (do NOT treat non-normative helpers as language syntax):
- [NORMATIVE 0.1]: Specified in Laylark 0.1 frozen baseline (`docs/spec/`).
- [STUB-ONLY]: Python `.pyi` notation borrowed to express signatures
                       (`@overload`, `...`, `Any`, `TypeVar`, `Self`, `@final`,
                       `_Point`, `_AreaShape`, `_LayerOrList`, `_TechView`, etc.).
                       NOT valid `.lyk` syntax or `TypeExpr` names.

LAYLARK VS PYTHON QUICK DIFFERENCES (for readers & LLMs):
1. File marker: every `.lyk` file begins with `from __future__ import laylark_0_1`
   (legacy `laylark_1_0` fails with `E1-1`). General `import` / `from ... import ...`
   is rejected (`E1-5`); use `load()` within a package and `use()` across packages.
2. Exact numbers only: NO `float` (`E2-8`). Runtime splits `int` (discrete
   integers) and `num` (exact rationals: decimals, exponents, `um`/`nm`/`mm`,
   `DBU`, `GRID`). `int` implicitly promotes one-way to `num`; `num` NEVER
   implicitly converts to `int` (`E2-2`). `bool` is NOT a subclass of `int`.
   Formatters MUST preserve `int`/`num` kinds (NEVER rewrite `1.0` to `1`).
3. Optional runtime type annotations & call-site container propagation:
   NO `import typing`, NO bare `x: T` without `= expr` (`E1-5`; write
   `x: T = ABSTRACT` in `@abstract` classes or give an initial value). Single-value
   positions allow `A | B`; container element slots (`list[T]`, `set[T]`,
   `dict[K, V]`, `tuple[...]`) FORBID `|` unions (`E2-2`) and mutable typed
   containers are invariant. Direct `list`/`dict` literals and comprehensions in
   annotated bindings AND function/method/`@cell` call argument positions propagate
   target element/key-value tags recursively (grouping is transparent); existing
   variables, returned values, and `*args`/`**kwargs` unpacking do NOT auto-tag
   (use explicit `list[T](raw)` / `dict[K, V](raw)`). `set` stays explicit
   `set[T](...)` with NO set literal or set comprehension syntax expansion.
4. Layer constructor, abstract classes & semantic `set_bbox`:
   `layer(L, D)` replaces `gds` (`E3-1`); `ABSTRACT` replaces `REQUIRED` (`E3-1`);
   `@abstract` marks abstract classes; `BaseTech` subclasses may define `@cell`
   methods directly without `tech=`. System layer `BOUNDARY (-1, 0)` and
   `BaseTech.boundary_output` are ABOLISHED (layer `-1` is freed as a special
   non-output layer). Active `@cell` bodies declare semantic bounds via
   `set_bbox(box)` (positive-area `Box`, outward `GRID` rounding, shapes may
   protrude, NOT inherited on `flatten=True`; callable multiple times, last valid
   declaration wins, 2nd+ calls emit `warning:bbox-redefined`). Physical outlines
   (e.g. `prBoundary`) are placed explicitly on ordinary physical layers.
5. No subclassing built-ins & non-callable domain types: `Shape` is the
   sole built-in parent class (`Box`, `Polygon`, `Path`, `Text`, `Region` ONLY;
   `RecordShape` does NOT inherit `Shape`). User `class` MUST NOT inherit any
   built-in type (`E2-2`). PascalCase domain type names (`Layer`, `Box`,
   `Shape`, ...) are non-callable type objects (`E2-2`).
6. Annotations vs `tech()` view gating: writing `t: SomeInterface` checks type
   compatibility ONLY and does NOT narrow permissions on a concrete class object.
   Runtime member isolation (`E18-12`) and signature tail-parameter gating
   (`E3-8`) are enforced by the `tech()` view (and callables extracted from it).
7. Nullable `.bbox()`, `.points` & no host-private fields:
   `Shape.bbox()`, `Path.bbox()` (P3 zero-width / P4 degenerate return `None`;
   P1/P7 raise `E6-2`), `Region.bbox()`, `RecordShape.bbox()`, `Structure.bbox()`,
   and `Placement.bbox()` return `Box | None`. `Path` and `Polygon` expose
   read-only `.points: tuple[tuple[num, num], ...]` WITHOUT changing P3
   zero-width `Path` empty-region / `.bbox() is None` semantics or `pin` rejection.
   Host-private fields (`Path.pts`, `Path.width`, `Polygon.pts`, `Text.pos`,
   `Text.string`, `Structure.name`) are NEVER public language attributes.
8. Distinct geometry acceptance & normative 0.1 assertions:
   `anchor(name, target)` accepts `_Point | Shape`, whereas `pin(..., shape=...)`,
   `device(..., region=...)`, and `assert_keepout(..., region=...)` accept ONLY
   `Box | Polygon | Region`, and `obstruction(layer, shape)` accepts
   `Box | Polygon | Path | Region`. Pure-point `pin` (`shape=None`, `label_pos`
   only) attaches on the closed set of each eligible conductor island WITHOUT
   bridging across islands. All 10 merged/renamed assertions (`assert_connected`,
   `assert_isolated`, `assert_keepout` with `scope="own"`, etc.), `sel` (with
   `sel.own`), and `waiver` are 0.1 normative (NO draft flag; old `assert_short`,
   `assert_open`, `assert_same_net` are removed with no aliases).
9. Standard packages vs built-ins:
   `stdlib/geometry` (`G = use("geometry", version="0.1.0")` under `stdlib/`)
   provides `cut_boxes`, `bbox_of`, `widen`, `legal_pad`, `add`, `put`, `shapes`,
   `moved`, `oriented`, `merged`, `region_of`, `bbox`, `place_rec` as an ordinary
   package (NOT predeclared built-ins); `grid_sites` retains its default semantics.

FOUR-WAY TYPE MAPPING (`TypeExpr` / constructor / `type(x)` / `str`/`repr`):
- `None`        / literal `None`             / `"NoneType"`     / `"None"`
- `bool`        / `bool(x)`                  / `"bool"`         / `"True"`, `"False"`
- `int`         / `int(x[, base])`           / `"int"`          / decimal integer
- `num`         / `num(x)`                   / `"num"`          / shortest decimal or `p/q`
- `str`         / `str(x)`                   / `"string"`       / raw / ASCII-escaped
- `bytes`       / `bytes(x)`                 / `"bytes"`        / UTF-8 / `b"..."`
- `list[T]`     / `list(...)`, `list[T](...)`/ `"list"`         / `"[...]"`
- `tuple[...]`  / `tuple(...)`               / `"tuple"`        / `"(...)"`
- `dict[K, V]`  / `dict(...)`, `dict[K,V]()` / `"dict"`         / `"{...}"`
- `set[T]`      / `set(...)`, `set[T](...)`  / `"set"`          / `"set([...])"`
- `range`       / `range(...)`               / `"range"`        / `"range(...)"`
- `Layer`       / `layer(L, D)`              / `"layer"`        / `"layer(L, D)"`, `".neg"`
- `Shape`       / (abstract; non-callable)   / concrete subtype / concrete subtype
- `Box`         / `box(p0, p1)`              / `"box"`          / `"box((x0, y0), (x1, y1))"`
- `Polygon`     / `polygon(pts)`             / `"polygon"`      / `"polygon([...])"`
- `Path`        / `path(pts, width, ...)`    / `"path"`         / `"path([...], width=...)"`
- `Text`        / `text(pos, string)`        / `"text"`         / `"text((x, y), ...)"`
- `Region`      / `region(...)`              / `"region"`       / `"region([...])"`
- `RecordShape` / `*_rec(...)`               / `"record_shape"` / `"<kind>_rec(...)"`
- `Pin`         / `pin(name, ...)`           / `"pin"`          / `"pin(...)"`
- `Structure`   / `@cell(...)`, `gds_file()` / `"structure"`    / `str`: name; `repr`: `structure(...)`
- `Placement`   / `place(struct, ...)`       / `"placement"`    / `"placement(...)"` / `"aref(...)"`
- `LayerMap`    / `layer_map(d)`             / `"layer_map"`    / `"layer_map({...})"`
- `Connectivity`/ `connectivity(...)`        / `"connectivity"` / `"<connectivity>"`
- `DerivedLayer`/ `derive_layer(...)`, ops   / `"derived_layer"`/ `"<derived_layer>"`
- `ConnectRule` / `connect(via, joins, to, ...)` / `"connect_rule"` / `"<connect_rule>"`
- `NetlistView` / `netlist(name)`            / `"netlist_view"` / `"<netlist_view>"`
- `Selection`   / `sel.*`                    / `"selection"`    / `"<selection>"`
- (namespace)   / predeclared `sel`          / `"selection_namespace"` / `"<sel>"`
- `class C`     / `class` / `tech()`         / `"class"`/`"tech"`/ `"<class C>"` / `"<tech C>"`
"""

from __future__ import annotations

# =============================================================================
# 0. [STUB-ONLY] Typing Imports & Internal Helper Aliases
#    None of these names exist in Laylark `.lyk` source code.
# =============================================================================
from typing import (
    Any,
    Callable,
    Final,
    Generic,
    Iterable,
    Iterator,
    Literal,
    Mapping,
    NoReturn,
    Self,
    Sequence,
    TypeAlias,
    TypeVar,
    final,
    overload,
)

_T = TypeVar("_T")
_U = TypeVar("_U")
_K = TypeVar("_K")
_V = TypeVar("_V")
_C = TypeVar("_C", bound=type[Any])
_F = TypeVar("_F", bound=Callable[..., Any])

# [STUB-ONLY] Numeric acceptance helper:
# In Laylark, `int` implicitly promotes one-way to `num` at every `: num`
# boundary (binding, parameter, return, arithmetic, typed container write).
# Within this `.pyi` file, `int` and `num` are separate `@final` classes (NOT
# subclasses of each other). Parameters documented as `: num` in Laylark accept
# both `int` and `num` via `_NumArg`, while returns preserve the exact runtime
# `int` vs `num` distinction.
_NumArg: TypeAlias = int | num
_Point: TypeAlias = tuple[_NumArg, _NumArg]
# [NORMATIVE 0.1] Continuous geometric coordinates & measurements ALWAYS return
# runtime `num` (even when `q == 1`, including `0`; NEVER downgraded to `int`).
_PointNum: TypeAlias = tuple[num, num]
_Orient: TypeAlias = Literal["R0", "R90", "R180", "R270", "MX", "MXR90", "MY", "MYR90"]
_PinDirection: TypeAlias = Literal["input", "output", "inout", "tristate", "feedthru"]
_PinUse: TypeAlias = Literal["signal", "power", "ground", "clock", "analog"]
_Rounding: TypeAlias = Literal["floor", "ceil", "round"]
_Scope: TypeAlias = Literal["own", "self", "outside", "global"]
_Props: TypeAlias = Sequence[tuple[int, str | bytes]]
_AreaShape: TypeAlias = Box | Polygon | Path | Region
_RegionShape: TypeAlias = Box | Polygon | Region
_Window: TypeAlias = Box | Region
_GeomArg: TypeAlias = Shape | RecordShape
_LayerExpr: TypeAlias = Layer | DerivedLayer
_LayerOrList: TypeAlias = _LayerExpr | Sequence[_LayerExpr]
_TechDecl: TypeAlias = type[BaseTech] | tuple[type[BaseTech], ...]


@final
class _AbstractSentinel:
    """[STUB-ONLY] Sentinel type of the system constant `ABSTRACT`."""


@final
class _Package:
    """[STUB-ONLY] Package namespace returned by `use(...)` (type `"package"`)."""
    def __getattr__(self, name: str) -> Any: ...


@final
class _TechView:
    """[STUB-ONLY] Restricted process view returned by `tech()` (type `"tech"`).

    Enforces declared-interface visibility (`E18-12`) and signature tail-parameter
    gating (`E3-8`) on attributes and extracted callables. Distinct from static
    type annotations `t: SomeInterface`.
    """
    def __getattr__(self, name: str) -> Any: ...


# =============================================================================
# 1. Predeclared Constants & System Constants
# =============================================================================
# Keywords / singleton literals (not re-declared as variables in Python syntax):
#   None: [NORMATIVE 0.1] type(None) == "NoneType", str/repr == "None"
#   True: [NORMATIVE 0.1] bool, type(True) == "bool", str/repr == "True"
#   False : [NORMATIVE 0.1] bool, type(False) == "bool", str/repr == "False"

# Unit constants [NORMATIVE 0.1] (all runtime type `"num"`, in um):
um: Final[num]  # 1 um
nm: Final[num]  # 1/1000 um
mm: Final[num]  # 1000 um

# System constants (`E3-12`: CANNOT be rebound or used as class attribute names):
# Note: `BOUNDARY` (-1, 0) was ABOLISHED (replaced by `set_bbox()`).
ABSTRACT: Final[_AbstractSentinel]
"""[NORMATIVE 0.1] Abstract member placeholder (replaces removed `REQUIRED`).
Allowed ONLY in `@abstract` classes as:
  1. The entire RHS of a class attribute (`x: Layer = ABSTRACT`), or
  2. The sole statement (after an optional docstring) of a non-initializer
     method or in-class `@cell` method.
Unshadowed use elsewhere is `E2-12`; reading an unimplemented member is `E2-12`.
"""

DBU: Final[num]
"""[NORMATIVE 0.1] Database unit of the selected entry in um
(runtime type `"num"`). Reading during module loading raises `E3-11`.
"""

GRID: Final[num]
"""[NORMATIVE 0.1] Manufacturing grid of the selected
entry in um (runtime type `"num"`). Governs `set_bbox()` and implicit bbox outward
rounding (§8.5.1-8.5.2, NOT `DBU`). Reading during module loading raises `E3-11`.
"""


# =============================================================================
# 2. Core Value Types
#    Every core type is `@final`: user `class` MUST NOT subclass built-in types
#    (`E2-2`). `bool` does NOT inherit `int`; `int` and `num` are separate
#    runtime types (one-way `int -> num` promotion is NOT class inheritance).
# =============================================================================
@final
class bool:
    """[NORMATIVE 0.1] Boolean (`type(x) == "bool"`, NOT a subclass of `int`, §2.1.6)."""

    def __new__(cls, x: object = False, /) -> bool: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: bool) -> bool: ...
    def __le__(self, other: bool) -> bool: ...
    def __gt__(self, other: bool) -> bool: ...
    def __ge__(self, other: bool) -> bool: ...
    def __hash__(self) -> int: ...


@final
class int:
    """[NORMATIVE 0.1] Arbitrary-precision discrete integer (`type(1) == "int"`).

    Does NOT inherit `num` and is NOT a superclass of `bool`.
    Implicitly promotes one-way to `num` in mixed arithmetic and at every `: num`
    annotation boundary; `num` NEVER implicitly converts to `int` (`E2-2`).
    """

    @overload
    def __new__(cls, x: int | bool | str, /) -> int:
        """Convert `int`, `bool`, or integer decimal `str` without warning.
        Invalid string (including `"1.0"`) raises `E2-10`.
        """
        ...

    @overload
    def __new__(cls, x: num, /) -> int:
        """[NORMATIVE 0.1] Explicit narrowing from `num`:
        - Integer-valued `num` (denominator == 1, e.g. `int(4.0)`, `int(4 / 2)`):
          returns `int` and emits non-blocking runtime `warning:int-from-num`
          (full dynamic call-subtree sequence replayed ONLY on entry-point `@cell`
          cache hit, preserving global order; distinct `status == "resource_abort"`
          preserved on abort; report bytes reflect this warning even with zero
          warnings; explicit disable sets `enabled = false`, and a missing
          `int_from_num` key in older reports means uncollected/disabled, NEVER
          enabled with zero triggers).
        - Non-integer `num` (e.g. `int(1.5)`): raises `E2-3` immediately with NO warning.
        - Does NOT enforce positivity (`> 0` is a caller/device constraint).
        Prefer validated `n = floor(p); if n != p: fail(...)` over bare `floor(p)`
        when non-integers must be rejected without silent truncation.
        """
        ...

    @overload
    def __new__(cls, x: str, base: int, /) -> int:
        """Parse integer string `x` in `base` (`0` or `2..36`); `x` non-`str` -> `E2-2`."""
        ...

    def __pos__(self) -> int: ...
    def __neg__(self) -> int: ...
    def __invert__(self) -> int: ...
    @overload
    def __add__(self, other: int) -> int: ...
    @overload
    def __add__(self, other: num) -> num: ...
    @overload
    def __sub__(self, other: int) -> int: ...
    @overload
    def __sub__(self, other: num) -> num: ...
    @overload
    def __mul__(self, other: int) -> int: ...
    @overload
    def __mul__(self, other: num) -> num: ...
    @overload
    def __mod__(self, other: int) -> int: ...
    @overload
    def __mod__(self, other: num) -> num: ...
    def __truediv__(self, other: _NumArg) -> num:
        """[NORMATIVE 0.1] Exact division ALWAYS returns `num` (e.g. `4 / 2` is `num`)."""
        ...
    def __floordiv__(self, other: _NumArg) -> int:
        """[NORMATIVE 0.1] Floor division ALWAYS returns `int`."""
        ...
    def __pow__(self, exp: int) -> int | num:
        """[NORMATIVE 0.1] Exponent MUST be `int` (`num` -> `E2-2`).
        Returns `int` for `exp >= 0`, `num` for `exp < 0` (e.g. `2 ** -3 == num(1/8)`).
        """
        ...
    def __and__(self, other: int) -> int: ...
    def __or__(self, other: int) -> int: ...
    def __xor__(self, other: int) -> int: ...
    def __lshift__(self, other: int) -> int: ...
    def __rshift__(self, other: int) -> int: ...
    def __eq__(self, other: object) -> bool:
        """[NORMATIVE 0.1] Mathematical equality across `int` and `num` (`1 == 1.0`)."""
        ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: _NumArg) -> bool: ...
    def __le__(self, other: _NumArg) -> bool: ...
    def __gt__(self, other: _NumArg) -> bool: ...
    def __ge__(self, other: _NumArg) -> bool: ...
    def __bool__(self) -> bool: ...
    def __hash__(self) -> int: ...


@final
class num:
    """[NORMATIVE 0.1] Exact rational number (`type(1.0) == "num"`).

    Produced by decimal/exponent literals (`1.0`, `0.18`, `1e-3`), unit/system
    constants (`um`, `nm`, `mm`, `DBU`, `GRID`), exact division `/`, `num(x)`,
    and gridded rounding. Displays as shortest decimal or `p/q` (`str(num(2)) == "2"`).
    NEVER implicitly converts to `int` (`E2-2`).
    """

    def __new__(cls, x: int | num | str) -> num:
        """[NORMATIVE 0.1] Convert `int`, `num`, or numeric `str`.
        - `bool` raises `E2-2`.
        - `str` accepts optional ASCII whitespace, optional `+`/`-`, decimal
          integer, fixed-point decimal, scientific notation, or exact fraction
          `"p/q"` (`q > 0`); invalid syntax or `q == 0` raises `E2-10`.
        """
        ...

    def __pos__(self) -> num: ...
    def __neg__(self) -> num: ...
    def __add__(self, other: _NumArg) -> num: ...
    def __radd__(self, other: int) -> num: ...
    def __sub__(self, other: _NumArg) -> num: ...
    def __rsub__(self, other: int) -> num: ...
    def __mul__(self, other: _NumArg) -> num: ...
    def __rmul__(self, other: int) -> num: ...
    def __mod__(self, other: _NumArg) -> num: ...
    def __rmod__(self, other: int) -> num: ...
    def __truediv__(self, other: _NumArg) -> num: ...
    def __rtruediv__(self, other: int) -> num: ...
    def __floordiv__(self, other: _NumArg) -> int: ...
    def __rfloordiv__(self, other: int) -> int: ...
    def __pow__(self, exp: int) -> num:
        """Exponent MUST be `int` (`num` -> `E2-2`)."""
        ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: _NumArg) -> bool: ...
    def __le__(self, other: _NumArg) -> bool: ...
    def __gt__(self, other: _NumArg) -> bool: ...
    def __ge__(self, other: _NumArg) -> bool: ...
    def __bool__(self) -> bool: ...
    def __hash__(self) -> int: ...


@final
class _StrElems:
    """[STUB-ONLY] Iterable view of Unicode codepoints returned by `str.elems()`."""
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[str]: ...


@final
class str:
    """[NORMATIVE 0.1] Immutable Unicode string (annotation `str`, `type(x) == "string"`).

    Indexed by Unicode codepoint. Does NOT support direct `for c in s`; use
    `s.elems()`. `str(x)` requires its argument (no 0-arg `str()`).
    """

    def __new__(cls, x: object, /) -> str: ...
    def __len__(self) -> int: ...
    def __getitem__(self, key: int | slice) -> str: ...
    def __contains__(self, sub: str) -> bool: ...
    def __add__(self, other: str) -> str: ...
    def __mul__(self, n: int) -> str: ...
    def __rmul__(self, n: int) -> str: ...
    def __mod__(self, args: Any) -> str: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: str) -> bool: ...
    def __le__(self, other: str) -> bool: ...
    def __gt__(self, other: str) -> bool: ...
    def __ge__(self, other: str) -> bool: ...
    def __bool__(self) -> bool: ...
    def __hash__(self) -> int: ...

    # Starlark string methods ([NORMATIVE 0.1] §1.4.2; list returns are untyped `list` [NORMATIVE 0.1]):
    def capitalize(self) -> str: ...
    def count(self, sub: str, start: int | None = None, end: int | None = None, /) -> int: ...
    def elems(self) -> _StrElems: ...
    def endswith(self, x: str | tuple[str, ...], start: int | None = None, end: int | None = None, /) -> bool: ...
    def find(self, sub: str, start: int | None = None, end: int | None = None, /) -> int: ...
    def format(self, *args: Any, **kwargs: Any) -> str: ...
    def index(self, sub: str, start: int | None = None, end: int | None = None, /) -> int: ...
    def isalnum(self) -> bool: ...
    def isalpha(self) -> bool: ...
    def isdigit(self) -> bool: ...
    def islower(self) -> bool: ...
    def isspace(self) -> bool: ...
    def istitle(self) -> bool: ...
    def isupper(self) -> bool: ...
    def join(self, iterable: Iterable[str], /) -> str: ...
    def lower(self) -> str: ...
    def lstrip(self, chars: str | None = None, /) -> str: ...
    def partition(self, sep: str, /) -> tuple[str, str, str]: ...
    def removeprefix(self, prefix: str, /) -> str: ...
    def removesuffix(self, suffix: str, /) -> str: ...
    def replace(self, old: str, new: str, count: int = -1, /) -> str: ...
    def rfind(self, sub: str, start: int | None = None, end: int | None = None, /) -> int: ...
    def rindex(self, sub: str, start: int | None = None, end: int | None = None, /) -> int: ...
    def rpartition(self, sep: str, /) -> tuple[str, str, str]: ...
    def rsplit(self, sep: str | None = None, maxsplit: int = -1, /) -> list[str]: ...
    def rstrip(self, chars: str | None = None, /) -> str: ...
    def split(self, sep: str | None = None, maxsplit: int = -1, /) -> list[str]: ...
    def splitlines(self, keepends: bool = False, /) -> list[str]: ...
    def startswith(self, x: str | tuple[str, ...], start: int | None = None, end: int | None = None, /) -> bool: ...
    def strip(self, chars: str | None = None, /) -> str: ...
    def title(self) -> str: ...
    def upper(self) -> str: ...


@final
class _BytesElems:
    """[STUB-ONLY] Iterable view of byte values (`0..255`) returned by `bytes.elems()`."""
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[int]: ...


@final
class bytes:
    """[NORMATIVE 0.1] Immutable byte sequence (`type(x) == "bytes"`).
    `bytes(x)` requires its argument (no 0-arg `bytes()`).
    """

    def __new__(cls, x: str | bytes | Iterable[int], /) -> bytes: ...
    def __len__(self) -> int: ...
    def __getitem__(self, key: int | slice) -> int | bytes: ...
    def __contains__(self, sub: int | bytes) -> bool: ...
    def __add__(self, other: bytes) -> bytes: ...
    def __mul__(self, n: int) -> bytes: ...
    def __rmul__(self, n: int) -> bytes: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: bytes) -> bool: ...
    def __le__(self, other: bytes) -> bool: ...
    def __gt__(self, other: bytes) -> bool: ...
    def __ge__(self, other: bytes) -> bool: ...
    def __bool__(self) -> bool: ...
    def __hash__(self) -> int: ...
    def elems(self) -> _BytesElems: ...


@final
class range:
    """[NORMATIVE 0.1] Lazy integer sequence (`type(x) == "range"`).
    All bounds and step MUST be `int` (`num` -> `E2-2`); `step == 0` -> `E2-10`.
    """

    @overload
    def __new__(cls, stop: int, /) -> range: ...
    @overload
    def __new__(cls, start: int, stop: int, step: int = 1, /) -> range: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[int]: ...
    def __getitem__(self, key: int | slice) -> int | range: ...
    def __contains__(self, value: object) -> bool: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...


@final
class list(Generic[_T]):
    """[NORMATIVE 0.1] Mutable list (`type(x) == "list"`).

    Typed lists `list[T]`:
    - Element slot `T` FORBIDS `|` unions (`list[int | str]` -> `E2-2`).
    - Runtime type tag lives on the list object: every mutation (`append`, `insert`,
      `extend`, `+=`, `xs[i] = v`), even via an untyped alias, checks `T` in O(1)
      per element (batch updates validate atomically before writing).
    - Invariant: untyped `list` CANNOT pass to `list[T]`, `list[int]` CANNOT pass
      to `list[num]`, and `list[Box]` CANNOT pass to `list[Shape]` (`E2-2`).
      Convert existing values explicitly via `list[T](raw)` (shallow outer check).
    - Direct `list` literals and list comprehensions in annotated bindings AND
      function/method/`@cell` call argument positions propagate element tags
      recursively (parenthesized grouping is transparent); existing variables,
      returned values, and `*args`/`**kwargs` unpacking do NOT auto-tag.
    - `==` compares elements and ignores container type tags.
    """

    @overload
    def __new__(cls) -> list[Any]: ...
    @overload
    def __new__(cls, x: Iterable[_T], /) -> list[_T]: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[_T]: ...
    def __contains__(self, value: object) -> bool: ...
    @overload
    def __getitem__(self, index: int) -> _T: ...
    @overload
    def __getitem__(self, index: slice) -> list[_T]: ...
    @overload
    def __setitem__(self, index: int, value: _T) -> None: ...
    @overload
    def __setitem__(self, index: slice, value: Iterable[_T]) -> None: ...
    def __add__(self, other: list[_U]) -> list[Any]: ...
    def __iadd__(self, other: Iterable[_T]) -> Self: ...
    def __mul__(self, n: int) -> list[_T]: ...
    def __rmul__(self, n: int) -> list[_T]: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: list[Any]) -> bool: ...
    def __le__(self, other: list[Any]) -> bool: ...
    def __gt__(self, other: list[Any]) -> bool: ...
    def __ge__(self, other: list[Any]) -> bool: ...

    def append(self, x: _T, /) -> None: ...
    def clear(self) -> None: ...
    def extend(self, x: Iterable[_T], /) -> None: ...
    def index(self, x: object, start: int | None = None, end: int | None = None, /) -> int: ...
    def insert(self, i: int, x: _T, /) -> None: ...
    def pop(self, i: int = -1, /) -> _T: ...
    def remove(self, x: object, /) -> None: ...


@final
class tuple(Generic[_T]):
    """[NORMATIVE 0.1] Immutable tuple (`type(x) == "tuple"`).

    Annotation forms: `tuple`, `tuple[()]`, fixed `tuple[T1, T2, ...]`,
    and homogeneous `tuple[T, ...]` (the ONLY legal place for `...` in `.lyk`).
    Element slots FORBID `|` unions (`E2-2`).
    """

    @overload
    def __new__(cls) -> tuple[Any, ...]: ...
    @overload
    def __new__(cls, x: Iterable[_T], /) -> tuple[_T, ...]: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[_T]: ...
    def __contains__(self, value: object) -> bool: ...
    @overload
    def __getitem__(self, index: int) -> _T: ...
    @overload
    def __getitem__(self, index: slice) -> tuple[_T, ...]: ...
    def __add__(self, other: tuple[Any, ...]) -> tuple[Any, ...]: ...
    def __mul__(self, n: int) -> tuple[_T, ...]: ...
    def __rmul__(self, n: int) -> tuple[_T, ...]: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: tuple[Any, ...]) -> bool: ...
    def __le__(self, other: tuple[Any, ...]) -> bool: ...
    def __gt__(self, other: tuple[Any, ...]) -> bool: ...
    def __ge__(self, other: tuple[Any, ...]) -> bool: ...
    def __hash__(self) -> int: ...


@final
class dict(Generic[_K, _V]):
    """[NORMATIVE 0.1] Insertion-ordered mutable dict (`type(x) == "dict"`).

    Typed dicts `dict[K, V]`:
    - Forbid `|` unions in `K` or `V` (`E2-2`) and are invariant; convert existing
      values explicitly via `dict[K, V](raw)`.
    - Direct `dict` literals and dict comprehensions in annotated bindings AND
      function/method/`@cell` call argument positions propagate key/value tags
      recursively; existing variables, returned values, and `*args`/`**kwargs`
      unpacking do NOT auto-tag.
    - Updating an equal key (e.g. `1` then `1.0`) preserves the first-inserted key
      object and its runtime type.
    """

    @overload
    def __new__(cls) -> dict[Any, Any]: ...
    @overload
    def __new__(cls, pairs: Mapping[_K, _V] | Iterable[tuple[_K, _V]], /, **kwargs: _V) -> dict[_K, _V]: ...
    @overload
    def __new__(cls, **kwargs: _V) -> dict[str, _V]: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[_K]: ...
    def __contains__(self, key: object) -> bool: ...
    def __getitem__(self, key: _K) -> _V: ...
    def __setitem__(self, key: _K, value: _V) -> None: ...
    def __or__(self, other: dict[Any, Any]) -> dict[Any, Any]: ...
    def __ior__(self, other: dict[_K, _V]) -> Self: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...

    def clear(self) -> None: ...
    @overload
    def get(self, key: _K, /) -> _V | None: ...
    @overload
    def get(self, key: _K, default: _U, /) -> _V | _U: ...
    def items(self) -> list[tuple[_K, _V]]: ...
    def keys(self) -> list[_K]: ...
    @overload
    def pop(self, key: _K, /) -> _V: ...
    @overload
    def pop(self, key: _K, default: _U, /) -> _V | _U: ...
    def popitem(self) -> tuple[_K, _V]: ...
    @overload
    def setdefault(self, key: _K, /) -> _V | None: ...
    @overload
    def setdefault(self, key: _K, default: _V, /) -> _V: ...
    def update(self, pairs: Mapping[_K, _V] | Iterable[tuple[_K, _V]] = ..., /, **kwargs: _V) -> None: ...
    def values(self) -> list[_V]: ...


@final
class set(Generic[_T]):
    """[NORMATIVE 0.1] Insertion-ordered mutable set (`type(x) == "set"`).

    Typed sets `set[T]` forbid `|` unions in `T` (`E2-2`) and are
    invariant; construct explicitly via `set[T](...)` (NO set literal or set
    comprehension syntax expansion).
    """

    @overload
    def __new__(cls) -> set[Any]: ...
    @overload
    def __new__(cls, x: Iterable[_T], /) -> set[_T]: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[_T]: ...
    def __contains__(self, value: object) -> bool: ...
    def __or__(self, other: set[Any]) -> set[Any]: ...
    def __and__(self, other: set[Any]) -> set[Any]: ...
    def __sub__(self, other: set[Any]) -> set[Any]: ...
    def __xor__(self, other: set[Any]) -> set[Any]: ...
    def __ior__(self, other: Iterable[_T]) -> Self: ...
    def __iand__(self, other: Iterable[Any]) -> Self: ...
    def __isub__(self, other: Iterable[Any]) -> Self: ...
    def __ixor__(self, other: Iterable[_T]) -> Self: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __lt__(self, other: set[Any]) -> bool: ...
    def __le__(self, other: set[Any]) -> bool: ...
    def __gt__(self, other: set[Any]) -> bool: ...
    def __ge__(self, other: set[Any]) -> bool: ...

    def add(self, x: _T, /) -> None: ...
    def clear(self) -> None: ...
    def difference(self, *others: Iterable[Any]) -> set[_T]: ...
    def difference_update(self, *others: Iterable[Any]) -> None: ...
    def discard(self, x: object, /) -> None: ...
    def intersection(self, *others: Iterable[Any]) -> set[_T]: ...
    def intersection_update(self, *others: Iterable[Any]) -> None: ...
    def isdisjoint(self, x: Iterable[Any], /) -> bool: ...
    def issubset(self, x: Iterable[Any], /) -> bool: ...
    def issuperset(self, x: Iterable[Any], /) -> bool: ...
    def pop(self) -> _T: ...
    def remove(self, x: object, /) -> None: ...
    def symmetric_difference(self, x: Iterable[_U], /) -> set[Any]: ...
    def symmetric_difference_update(self, x: Iterable[_T], /) -> None: ...
    def union(self, *others: Iterable[Any]) -> set[Any]: ...
    def update(self, *others: Iterable[_T]) -> None: ...


# =============================================================================
# 3. Domain Types & Built-in Hierarchy
#    ALL PascalCase domain type names (`Layer`, `Shape`, `Box`, ..., `Selection`)
#    are predeclared non-callable type objects (`E2-2`; `type(Box) == "type"`
#    [NORMATIVE 0.1]; `repr(Box) == "<type Box>"`). User `class` MUST NOT subclass
#    any of them (`E2-2`). Values are created ONLY via lowercase constructors.
# =============================================================================
class Shape:
    """[NORMATIVE 0.1] Sealed abstract built-in parent of ONLY `Box`, `Polygon`,
    `Path`, `Text`, and `Region` (EXCLUDES `RecordShape`).

    Non-callable (`Shape(...)` -> `E2-2`), non-subclassable by user `class` (`E2-2`).
    Guarantees ONLY the four shared geometric operations below; area/region
    operations are NOT on `Shape` (because `Text` has no area).
    """

    def moved(self, dx: _NumArg, dy: _NumArg) -> Self:
        """Return a copy translated by `(dx, dy)` preserving the concrete subtype."""
        ...

    def oriented(self, orient: _Orient) -> Self:
        """Return a copy transformed by an orthogonal orientation preserving the concrete subtype."""
        ...

    def to_local(self, x: _NumArg, y: _NumArg, orient: _Orient = "R0") -> Self:
        """Map from parent coordinates into a frame placed at `(x, y, orient)`."""
        ...

    def bbox(self) -> Box | None:
        """Bounding box, or `None` when empty / zero-width (`Path` P3/P4, empty `Region`).
        May raise `E6-2` (`Path` P1/P7) or `E3-11` (`Path` P6 during module loading).
        """
        ...

    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...


@final
class Box(Shape):
    """[NORMATIVE 0.1] Axis-aligned rectangle (`type(x) == "box"`).
    Constructed by `box(p0, p1)`.

    Coordinate/size attributes (`x0`..`center`), `.area()` (including `num(0)` on
    empty regions), and `.min_distance()` / `.min_width()` / `.min_space()`
    (including `num(0)` on touching/intersecting shapes) ALWAYS return runtime
    `num` (never downgraded to `int` even when `q == 1`).
    """

    x0: Final[num]
    y0: Final[num]
    x1: Final[num]
    y1: Final[num]
    lower_left: Final[_PointNum]
    upper_right: Final[_PointNum]
    width: Final[num]
    height: Final[num]
    cx: Final[num]
    cy: Final[num]
    center: Final[_PointNum]

    def bbox(self) -> Box:
        """Always returns `Box` (never `None`, even for zero-area boxes)."""
        ...
    def grow(self, dx: _NumArg, dy: _NumArg | None = None) -> Box:
        """Return grown `Box` (zero-area `Box` raises `E6-8`, §6.4.5)."""
        ...
    def shrink(self, dx: _NumArg, dy: _NumArg | None = None) -> Box:
        """Return shrunk `Box` (zero-area or collapsed `Box` raises `E6-8`)."""
        ...
    def is_empty(self) -> bool: ...
    def area(self) -> num: ...
    def contains_point(self, p: _Point) -> bool: ...
    def contains(self, other: _AreaShape) -> bool: ...
    def intersects(self, other: _AreaShape) -> bool: ...
    def touches(self, other: _AreaShape) -> bool: ...
    def components(self) -> list[Region]: ...
    def contours(self) -> list[tuple[tuple[_PointNum, ...], tuple[tuple[_PointNum, ...], ...]]]: ...
    def edges(self) -> list[tuple[_PointNum, _PointNum]]: ...
    def min_distance(
        self,
        b: _AreaShape,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_width(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_space(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def __or__(self, other: _AreaShape) -> Region: ...
    def __and__(self, other: _AreaShape) -> Region: ...
    def __sub__(self, other: _AreaShape) -> Region: ...


@final
class Polygon(Shape):
    """[NORMATIVE 0.1] Vertex-cycle polygon (`type(x) == "polygon"`).
    Constructed by `polygon(pts)`. Exposes read-only `.points`;
    do NOT access host-private `.pts`.
    """

    points: Final[tuple[_PointNum, ...]]
    """[NORMATIVE 0.1] Read-only vertex sequence as `(num, num)`
    pairs in original construction order (strips at most one closing sentinel at
    construction only; preserves remaining duplicates/collinear vertices/winding;
    rigid transforms map points 1:1 without re-stripping).
    """

    def bbox(self) -> Box:
        """Extreme vertex bounds (always returns `Box`)."""
        ...
    def grow(self, dx: _NumArg, dy: _NumArg | None = None) -> Region: ...
    def shrink(self, dx: _NumArg, dy: _NumArg | None = None) -> Region: ...
    def is_empty(self) -> bool: ...
    def area(self) -> num: ...
    def contains_point(self, p: _Point) -> bool: ...
    def contains(self, other: _AreaShape) -> bool: ...
    def intersects(self, other: _AreaShape) -> bool: ...
    def touches(self, other: _AreaShape) -> bool: ...
    def components(self) -> list[Region]: ...
    def contours(self) -> list[tuple[tuple[_PointNum, ...], tuple[tuple[_PointNum, ...], ...]]]: ...
    def edges(self) -> list[tuple[_PointNum, _PointNum]]: ...
    def min_distance(
        self,
        b: _AreaShape,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_width(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_space(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def __or__(self, other: _AreaShape) -> Region: ...
    def __and__(self, other: _AreaShape) -> Region: ...
    def __sub__(self, other: _AreaShape) -> Region: ...


@final
class Path(Shape):
    """[NORMATIVE 0.1] Centerline path (`type(x) == "path"`).
    Constructed by `path(pts, width, pathtype=0, bgnext=0, endext=0)`.

    IMPORTANT:
    - Exposes read-only `.points` WITHOUT changing P3 zero-width
      empty-region or `.bbox() is None` semantics, and WITHOUT widening `pin()`.
    - Host-private fields (`.pts`, `.width`, `.pathtype`, `.bgnext`, `.endext`)
      are NOT part of the Laylark language API.
    - Not accepted by `pin(..., shape=...)`, `device(..., region=...)`, or
      `assert_keepout(..., region=...)`.
    """

    points: Final[tuple[_PointNum, ...]]
    """[NORMATIVE 0.1] Read-only centerline vertex sequence as
    `(num, num)` pairs in original construction order (preserves adjacent duplicates
    and closing vertex verbatim; rigid transforms map points 1:1).
    """

    def bbox(self) -> Box | None:
        """Return `Box | None`:
        - P3 (zero-width) / P4 (degenerate): returns `None`.
        - P1 (pathtype 1 round-end) / P7 (undefined outline): raises `E6-2`.
        - P6 (irrational diagonal): rounds outward to `GRID` (`E3-11` during load).
        """
        ...
    def grow(self, dx: _NumArg, dy: _NumArg | None = None) -> Region: ...
    def shrink(self, dx: _NumArg, dy: _NumArg | None = None) -> Region: ...
    def is_empty(self) -> bool: ...
    def area(self) -> num: ...
    def contains_point(self, p: _Point) -> bool: ...
    def contains(self, other: _AreaShape) -> bool: ...
    def intersects(self, other: _AreaShape) -> bool: ...
    def touches(self, other: _AreaShape) -> bool: ...
    def components(self) -> list[Region]: ...
    def contours(self) -> list[tuple[tuple[_PointNum, ...], tuple[tuple[_PointNum, ...], ...]]]: ...
    def edges(self) -> list[tuple[_PointNum, _PointNum]]: ...
    def min_distance(
        self,
        b: _AreaShape,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_width(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_space(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def __or__(self, other: _AreaShape) -> Region: ...
    def __and__(self, other: _AreaShape) -> Region: ...
    def __sub__(self, other: _AreaShape) -> Region: ...


@final
class Text(Shape):
    """[NORMATIVE 0.1] Text label (`type(x) == "text"`).
    Constructed by `text(pos, string)`. Exposes NO public data attributes (do NOT
    access host-private `.pos` or `.string`). Has NO area (`grow`, `shrink`,
    region methods, and `|`/`&`/`-` raise `E6-4`; rejected by `pin` & `obstruction`).
    """

    def bbox(self) -> Box:
        """Degenerate zero-area `Box(pos, pos)` at the registration point."""
        ...


@final
class Region(Shape):
    """[NORMATIVE 0.1] Exact rational point-set region (`type(x) == "region"`).
    Constructed by `region(...)` or boolean operations. Truthy iff non-empty.
    Only `Region` exposes `.fill_holes()`.
    """

    def __bool__(self) -> bool: ...
    def bbox(self) -> Box | None:
        """Bounding box, or `None` when the region is empty."""
        ...
    def grow(self, dx: _NumArg, dy: _NumArg | None = None) -> Region: ...
    def shrink(self, dx: _NumArg, dy: _NumArg | None = None) -> Region: ...
    def fill_holes(self) -> Region: ...
    def is_empty(self) -> bool: ...
    def area(self) -> num: ...
    def contains_point(self, p: _Point) -> bool: ...
    def contains(self, other: _AreaShape) -> bool: ...
    def intersects(self, other: _AreaShape) -> bool: ...
    def touches(self, other: _AreaShape) -> bool: ...
    def components(self) -> list[Region]: ...
    def contours(self) -> list[tuple[tuple[_PointNum, ...], tuple[tuple[_PointNum, ...], ...]]]: ...
    def edges(self) -> list[tuple[_PointNum, _PointNum]]: ...
    def min_distance(
        self,
        b: _AreaShape,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_width(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def min_space(
        self,
        *,
        grid: _NumArg | None = None,
        rounding: _Rounding | None = None,
    ) -> num | None: ...
    def __or__(self, other: _AreaShape) -> Region: ...
    def __and__(self, other: _AreaShape) -> Region: ...
    def __sub__(self, other: _AreaShape) -> Region: ...


@final
class RecordShape:
    """[NORMATIVE 0.1] Record-level GDS geometry (`type(x) == "record_shape"`).
    Constructed by `boundary_rec`, `box_rec`, `node_rec`, `path_rec`, `text_rec`.

    DOES NOT INHERIT `Shape`.
    Exposes NO public data attributes and NO region/grow/shrink methods (`E2-11` /
    `E6-4`; pass `boundary_rec`/`path_rec` to `region(...)` first). Rejected by
    `anchor()`, `pin()`, `obstruction()`, `device()`, and `assert_keepout()`.
    """

    def moved(self, dx: _NumArg, dy: _NumArg) -> RecordShape: ...
    def oriented(self, orient: _Orient) -> RecordShape:
        """May raise `E6-6` on `text_rec` if the rotated angle is not REAL8-exact."""
        ...
    def to_local(self, x: _NumArg, y: _NumArg, orient: _Orient = "R0") -> RecordShape: ...
    def bbox(self) -> Box | None:
        """Return `Box | None` (`path_rec` follows `Path.bbox()` nullability and errors)."""
        ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...


@final
class Layer:
    """[NORMATIVE 0.1] Ordinary, negative, or special non-output layer (`type(x) == "layer"`).
    Constructed by `layer(L, D)` (system layer `BOUNDARY (-1, 0)` was abolished;
    layer `-1` is now an ordinary special non-output layer `L < 0`).
    Display: `"layer(L, D)"` or `"layer(L, D).neg"`.
    """

    neg: Final[Layer]
    """Negative layer of an ordinary layer (raises `E7-2` on negative or special `L < 0` layers)."""

    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...
    # Operators with `DerivedLayer` produce `DerivedLayer` via `DerivedLayer.__r*__` (§15.2.1);
    # two bare `Layer` values have no `&`/`|`/`-` operator (use `layer_and`/`layer_or`/`layer_not`).


@final
class LayerMap:
    """[NORMATIVE 0.1] Immutable external-GDS layer map (`type(x) == "layer_map"`).
    Constructed by `layer_map(d)`. Maps `(L, D)` integer pairs to `Layer | None`.
    """

    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[tuple[int, int]]: ...
    def __contains__(self, key: object) -> bool: ...
    def __getitem__(self, key: tuple[int, int]) -> Layer | None: ...
    def __or__(self, other: LayerMap | dict[tuple[int, int], Layer | None]) -> LayerMap: ...
    def __ror__(self, other: dict[tuple[int, int], Layer | None]) -> LayerMap: ...
    def __bool__(self) -> bool: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def keys(self) -> list[tuple[int, int]]: ...
    def values(self) -> list[Layer | None]: ...
    def items(self) -> list[tuple[tuple[int, int], Layer | None]]: ...


@final
class Pin:
    """[NORMATIVE 0.1] Read-only electrical pin (`type(x) == "pin"`, §13.4.1).
    Constructed by `pin(name, ...)`.
    """

    name: Final[str]
    layer: Final[Layer]
    shape: Final[Box | Polygon | Region | None]
    label_pos: Final[_PointNum | None]
    direction: Final[_PinDirection | None]
    use: Final[_PinUse | None]

    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...


@final
class Structure:
    """[NORMATIVE 0.1] Immutable layout structure (`type(x) == "structure"`).
    Produced by `@cell` calls or `gds_file(...)`. Exposes NO `.name` attribute
    (`E2-11`; `str(s)` yields the structure name). Incomparable (`<`/`>` -> `E2-2`).
    """

    pins: Final[dict[str, tuple[Pin, ...]]]
    anchors: Final[dict[str, _PointNum | Shape]]

    def bbox(self) -> Box | None:
        """Rounded structure bbox, or `None` when empty (raises `E8-9` if uncomputable)."""
        ...
    def region(self, layer: Layer, window: _Window | None = None) -> Region:
        """Read back area on `layer` (`DerivedLayer` -> `E15-3`, negative -> `E9-4`)."""
        ...
    def texts(self, layer: Layer, window: _Window | None = None) -> list[tuple[_PointNum, str | bytes]]:
        """Read back text labels on `layer` as `(pos, str_or_raw_bytes)` pairs."""
        ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...


@final
class Placement:
    """[NORMATIVE 0.1] Placement handle of an SREF, whole AREF, or AREF element
    (`type(x) == "placement"`, §8.1.7). Returned by `place(struct, ...)` when
    `flatten=False`. Incomparable (`<`/`>` -> `E2-2`).
    """

    pos: Final[_PointNum]
    x: Final[num]
    y: Final[num]
    pins: Final[dict[str, tuple[Pin, ...]]]
    """Pins transformed to parent coordinates. Raises `E13-5` on a whole AREF handle
    (index `arr[col, row]` first).
    """
    anchors: Final[dict[str, _PointNum | Shape]]
    """Anchors transformed to parent coordinates. Raises `E13-5` on a whole AREF handle."""

    def bbox(self) -> Box | None:
        """Placement bbox in parent coordinates, or `None` when empty (`E8-9` if non-90 deg)."""
        ...
    def region(self, layer: Layer, window: _Window | None = None) -> Region: ...
    def texts(self, layer: Layer, window: _Window | None = None) -> list[tuple[_PointNum, str | bytes]]: ...
    def __getitem__(self, key: tuple[int, int]) -> Placement:
        """Element `arr[col, row]` of a whole AREF handle (`col`, `row` MUST be `int`, `E2-2`)."""
        ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...


@final
class Connectivity:
    """[NORMATIVE 0.1] Immutable connectivity rule table (`type(x) == "connectivity"`, ch. 15).
    Constructed by `connectivity(...)`. No public attributes/methods; unhashable.
    """

    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...


@final
class DerivedLayer:
    """[NORMATIVE 0.1] Checker-side derived-layer
    expression (`type(x) == "derived_layer"`). NOT a geometry value: calling
    geometry methods or `region(dl)` raises `E15-3`.

    Hashability, structural equality & `@cell` boundaries:
    1. Named vs anonymous hashability in general `dict` / `set` (WHY `__hash__`
       is intentionally NOT declared on `class DerivedLayer`):
       - Both named and anonymous derived layers share the single runtime type
         `DerivedLayer`, so marking `DerivedLayer` universally hashable would
         misrepresent anonymous instances.
       - ONLY **named** `DerivedLayer` values returned by `derive_layer(name, expr)`
         (and tuples of hashable elements containing them) are hashable in general
         `dict` / `set` (including `dict[DerivedLayer, Layer]`, `set[DerivedLayer]`,
         and `connectivity(..., stop={D: blocker})`), hashed by `(name, immutable
         expression structure)` with O(1) construction-time structural digest
         caching per DAG node (matching `==`: alias layers compare by `(L, D)`,
         `grow`/`shrink` by reduced rational `(dx, dy)` so `1 == 1.0`; same-name
         different-definition coexist as distinct entries; equal-definition
         duplicates in dict literals raise `E2-10` and updates retain the first
         representative key).
       - **Anonymous** `DerivedLayer` expressions (`layer_and`/`&`, `layer_or`/`|`,
         `layer_not`/`-`, `layer_grow`/`.grow`, `layer_shrink`/`.shrink`,
         `chip_bounds()`), `ConnectRule`, and `Connectivity` remain UNCONDITIONALLY
         UNHASHABLE (`E2-5` at dict/set construction or lookup).
    2. Built-in `hash(x)` function: Starlark §1.4.2 restricts `hash()` strictly to
       `str | bytes` ONLY (`hash(named_dl)` raises `E2-2`).
    3. `@cell` argument prohibition: ALL `DerivedLayer` values (named or anonymous,
       even nested inside `dict`/`set`) remain forbidden as `@cell` arguments
       (`E5-1`, §5.2.2) and NEVER reach `arg_hash()`.
    """

    def grow(self, dx: _NumArg, dy: _NumArg | None = None) -> DerivedLayer: ...
    def shrink(self, dx: _NumArg, dy: _NumArg | None = None) -> DerivedLayer: ...
    def __and__(self, other: _LayerExpr) -> DerivedLayer: ...
    def __rand__(self, other: Layer) -> DerivedLayer: ...
    def __or__(self, other: _LayerExpr) -> DerivedLayer: ...
    def __ror__(self, other: Layer) -> DerivedLayer: ...
    def __sub__(self, other: _LayerExpr) -> DerivedLayer: ...
    def __rsub__(self, other: Layer) -> DerivedLayer: ...
    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...


@final
class ConnectRule:
    """[NORMATIVE 0.1] Immutable via-connection rule
    (`type(x) == "connect_rule"`). Constructed by `connect(via, joins, to, ...)`.
    Forbidden as `@cell` argument (`E5-1`); no public attributes/methods; unhashable.
    """

    def __eq__(self, other: object) -> bool: ...
    def __ne__(self, other: object) -> bool: ...


@final
class NetlistView:
    """[NORMATIVE 0.1] Read-only netlist view (`type(x) == "netlist_view"`, ch. 14).

    Has 5 `.kind` variants; reading an attribute belonging to another variant raises
    `E14-5`. Root (`kind == "netlist"`) and root collections are forbidden as `@cell`
    arguments (`E5-1`); passing subckt/device/iterated views into a `@cell` strips
    their parent-side placement binding handle (§14.2.1).
    """

    kind: Final[Literal["netlist", "subckt", "device", "iterated", "collection"]]

    # kind == "netlist" (root view from `netlist(name)`):
    name: Final[str]
    dialect: Final[str]
    globals: Final[tuple[str, ...]]  # also on kind == "subckt"
    subckts: Final[NetlistView]      # collection of subckt views

    # kind == "subckt":
    subckt: Final[str]
    ports: Final[tuple[str, ...]]
    devices: Final[NetlistView]      # collection of device / iterated views
    instances: Final[NetlistView]    # collection of subckt / iterated views

    # kind == "device":
    device_kind: Final[str]
    model: Final[str]
    port_nets: Final[tuple[str, ...]]
    terminals: Final[dict[str, str] | None]  # frozen dict for 4-terminal MOS, else None

    # kind in ("netlist", "subckt", "device"):
    params: Final[NetlistView]
    """[NORMATIVE 0.1] Collection mapping parameter name (`str`)
    -> exact `num` uniformly across all dialects (NEVER guess `int` vs `num` by
    parameter name like `nf`/`m`, and NEVER downgrade `q == 1` to `int`).

    Passing a netlist parameter (e.g. finger count) into a device's `: int` slot:
    - Do NOT pass bare `floor(dev.params["nf"])` unconditionally (`2.5` would be
      silently truncated to `2`). Validate first:
      `p = dev.params["nf"]; n = floor(p); if n != p or n <= 0: fail(...)`
      (note `n <= 0` positivity is a device constraint, NOT a language rule on `: int`).
    - Alternatively, `int(p)` succeeds ONLY on integer-valued `num` (emitting
      `warning:int-from-num`) and raises `E2-3` on non-integer `num`; positivity
      is still a device constraint, not enforced by `int()`.
    """
    # kind in ("subckt", "device"):
    count: Final[int]

    # kind == "iterated" (array group; supports len(), iter(), [i: int]; NOT `in` -> E2-2):
    # [NORMATIVE 0.1]: `.indices` is ALWAYS `tuple[int, ...]`.
    indices: Final[tuple[int, ...]]

    # kind == "collection" (supports len(), iter(), `k in col`, col[k: str]):
    def get(self, k: str, /) -> Any: ...
    def keys(self) -> list[str]: ...
    def values(self) -> list[Any]: ...
    def items(self) -> list[tuple[str, Any]]: ...

    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[Any]: ...
    def __contains__(self, key: object) -> bool: ...
    def __getitem__(self, key: str | int) -> Any: ...
    def __bool__(self) -> bool: ...


@final
class Selection:
    """[NORMATIVE 0.1] Closed typed selection tree (`type(x) == "selection"`).
    Predeclared in Laylark 0.1 (NO draft gate). Constructed via `sel.*` (A2 read-only
    guard active ONLY while evaluating `assert_*` / `waiver` arguments).
    Forbidden as `@cell` argument (`E5-1`); unhashable; incomparable.
    """

    def __and__(self, other: Selection) -> Selection: ...
    def __or__(self, other: Selection) -> Selection: ...
    def __sub__(self, other: Selection) -> Selection: ...


# =============================================================================
# 4. Top-Level Special Syntax Forms & Decorators ([STUB-ONLY] Reference)
#    These are syntax/loader constructs (NOT ordinary runtime values); shown
#    here so LSPs, documentation tools, and LLMs can inspect their signatures.
# =============================================================================
def abstract(cls: _C, /) -> _C:
    """[NORMATIVE 0.1] Class decorator `@abstract` (bare ONLY; `@abstract()` or
    stacking raises `E1-6`). Marks an abstract class:
    - Allows `ABSTRACT` attributes and non-initializer `ABSTRACT` methods.
    - Cannot be bound to `@entry(tech=...)` (`E18-11`).
    - Does NOT run its own same-name initializer as a concrete receiver.
    """
    ...


@overload
def cell(fn: _F, /) -> _F:
    """[NORMATIVE 0.1] Bare `@cell` (without parentheses): legal ONLY on methods
    inside a `BaseTech` subclass (module top-level bare `@cell` raises `E18-7`
    at syntax check).
    - First parameter MUST be a normal parameter with NO default (`E1-6`;
      conventionally `self`, any valid identifier allowed).
    - Method body forbids `return expr` (`E5-2`); optional return annotation
      must be `Structure` (`E2-2`).
    - Callable at runtime ONLY when `self is bound_impl` (`E18-4`).
    - Every call accepts the reserved keyword `name: str | None = None` and
      returns `Structure`.
    """
    ...


@overload
def cell(
    *,
    name: str | None = None,
    tech: _TechDecl | None = None,
    check_flatten: bool = False,
) -> Callable[[_F], _F]:
    """[NORMATIVE 0.1] Parameterized `@cell(...)`:
    - Decorator binding: positional args, unknown keywords, and duplicate keywords
      (including duplicate `name=`/`tech=`/`check_flatten=`) raise `E3-8` first.
    - Module top-level `@cell`: `tech=` is REQUIRED (`E18-7` at module load).
    - In-class `@cell` (inside a `BaseTech` subclass): `tech=` is FORBIDDEN
      (`E18-7`); `name=` and `check_flatten=` are allowed; first parameter MUST
      be a normal receiver parameter with NO default (`E1-6`).
    - In-class `@cell` in a class not inheriting `BaseTech` raises `E18-7`.
    - `check_flatten`: optional strict `bool` evaluated once at definition time
      (non-`bool` raises `E2-2`). Class override uses the effective executed
      method's value (omitted = `False`); an `@abstract` ancestor's `check_flatten`
      does NOT constrain overrides or `E3-13`. Excluded from `arg_hash()` and
      §11.4 GDS merge external fields (no `E11-1`), included in §11.5.1 annotation
      semantic equivalence (`E11-6` on merged roots) and `check-evidence.json`
      required `generations[].check_flatten`. Charges `0` depth levels on edges
      from expanded parents under bounded `check_level` (`0` / `<k>` / `"auto"`),
      never penetrating an already-unexpanded black-box parent and never placing
      child shapes into parent `sel.own` / `scope="own"`. NOT a call-site keyword.
    - Every call accepts the reserved keyword `name: str | None = None` and
      returns `Structure`.
    """
    ...


def entry(
    *,
    tech: type[BaseTech],
    dbu: _NumArg,
    grid: _NumArg,
    libname: str | bytes | None = None,
    units: tuple[_NumArg, _NumArg] | bytes | None = None,
    gds_header: dict[str, Any] | None = None,
    netlists: dict[str, dict[str, Any]] | None = None,
) -> Callable[[_F], _F]:
    """[NORMATIVE 0.1] Top-level `@entry(...)` decorator
    (bare `@entry` raises `E18-7` at syntax check). `tech` MUST be a concrete
    (non-`@abstract`) subclass of `BaseTech` (`E18-11`).
    """
    ...


def package(
    *,
    name: str,
    version: str,
    exports: Sequence[str] | None = None,
    extends: tuple[str, str] | None = None,
    replaces: Sequence[str] | None = None,
) -> None:
    """[NORMATIVE 0.1] Static top-level package declaration (§4.1.2).
    Must be the first statement after `from __future__ import laylark_0_1`;
    arguments must be passed by keyword (`E4-6`); `replaces=` requires `extends=`.
    """
    ...


def load(path: str, *names: str, **aliases: str) -> None:
    """[NORMATIVE 0.1] Static intra-package module load (§4.3.2)."""
    ...


def use(
    name: str,
    *,
    version: str,
    names: dict[str, str] | None = None,
) -> _Package:
    """[NORMATIVE 0.1] Static cross-package import
    returning a frozen package namespace (`type == "package"`, §4.3.3). Must be the
    entire RHS of a top-level assignment `PKG = use(...)` with `PKG != "use"` (`E4-1`).
    Lexical-block shadowing (§1.2.3/§3.1.8/§4.3.1): binding `use` inside `def`/
    `lambda`/comprehension/`class` shadows it only in that inner block and does NOT
    disable module top-level `PKG = use(...)`; only a module top-level binding turns
    `use` into an ordinary module variable (read-before-assign raises `E3-2`).
    """
    ...


# =============================================================================
# 5. Predeclared Runtime Prelude Reference (`BaseTech`)
#    NORMATIVE RUNTIME SOURCE: `docs/spec/appendix-i-prelude.md` and
#    `BaseTech` in Appendix I. This stub is NEVER executed.
#    Locked 0.1 Prelude Identity (Appendix I §I.4.1):
#    - Header lines: `# Laylark 0.1 predeclared prelude...` + `from __future__ import laylark_0_1`
#    - Exact bytes: 1191 B UTF-8 LF (with single trailing `\n`)
#    - Canonical MD5: `5ed1f90002c14c8cc21ba981302bcc17`
#    - `BaseTech.boundary_output` removed; `E18-9` checks ONLY the four standard
#      members `layer_map`, `connectivity`, `render_pin`, and `tool_config`.
# =============================================================================
@abstract
class BaseTech:
    """[NORMATIVE 0.1]
    Root class of every process interface and process implementation (1191 B,
    MD5 `5ed1f90002c14c8cc21ba981302bcc17`). `boundary_output` was ABOLISHED (use `set_bbox()` for semantic bounds and explicit ordinary
    physical layers for physical outlines).
    """

    dbu: Any = ABSTRACT
    """Process database unit in um (positive `int` or `num`; `ABSTRACT` in `BaseTech`)."""

    grid: Any = ABSTRACT
    """Manufacturing grid in um (positive integer multiple of `dbu`; `ABSTRACT` in `BaseTech`)."""

    layer_map: LayerMap
    """Source GDS layer map (defaults to empty `layer_map({})`)."""

    connectivity: Connectivity | None
    """Connectivity rule table, or `None`."""

    tool_config: dict[str, str] | None
    """Optional mapping `tool_name -> relative_file_in_package` (§18.1.3), or `None`."""

    def BaseTech(self) -> None:
        """Same-name initializer (single normal param with no default `E1-6`; runs
        read-only on every concrete subclass during load finalization, `E3-10` on writes).
        """
        ...

    def render_pin(self, p: Pin) -> None:
        """Standard pin rendering hook called by `place(pin_obj)` (§13.4.3).
        Note: for ordinary non-`@cell` methods, the first parameter acts as the
        implicit receiver slot (syntax phase does NOT check receiver count/defaults;
        load finalization `E3-13` / compatibility check `E18-9` enforce override rules).
        """
        ...


# =============================================================================
# 6. Built-in Functions
# =============================================================================

# --- 6.1 Starlark Core Built-ins ([NORMATIVE 0.1] §1.4.2, Appendix A.2) ------
# Note: type constructors `bool`, `bytes`, `dict`, `int`, `list`, `range`, `set`,
# `str`, `tuple` are declared with their exact `__new__` signatures in Section 2
# (so they are not shadowed here). All Starlark built-in positional params use `/`.

@overload
def abs(x: int, /) -> int: ...
@overload
def abs(x: num, /) -> num: ...
def all(x: Iterable[Any], /) -> bool: ...
def any(x: Iterable[Any], /) -> bool: ...
def enumerate(x: Iterable[_T], start: int = 0, /) -> list[tuple[int, _T]]: ...
def fail(*args: Any) -> NoReturn: ...
def hash(x: str | bytes, /) -> int: ...
def len(x: Any, /) -> int: ...
@overload
def max(x: Iterable[_T], /, *, key: Callable[[_T], Any] | None = None) -> _T: ...
@overload
def max(x: _T, /, *args: _T, key: Callable[[_T], Any] | None = None) -> _T: ...
@overload
def min(x: Iterable[_T], /, *, key: Callable[[_T], Any] | None = None) -> _T: ...
@overload
def min(x: _T, /, *args: _T, key: Callable[[_T], Any] | None = None) -> _T: ...
def print(*args: Any) -> None: ...
def repr(x: object, /) -> str: ...
def reversed(x: Sequence[_T], /) -> list[_T]: ...
def sorted(
    x: Iterable[_T],
    /,
    *,
    key: Callable[[_T], Any] | None = None,
    reverse: bool = False,
) -> list[_T]: ...
def type(x: object, /) -> str:
    """Return runtime type string (`"int"`, `"num"`, `"string"`, `"layer"`, `"box"`,
..., `"type"` for PascalCase built-in type objects; see header table).
    """
    ...
def zip(*args: Iterable[Any]) -> list[tuple[Any, ...]]: ...


# --- 6.2 Exact Number & Naming Built-ins (Appendix A.3) ------------------
# Note: `num(x)` is declared via `class num.__new__` in Section 2.

@overload
def floor(x: _NumArg) -> int:
    """[NORMATIVE 0.1] Without `grid`: returns discrete `int`."""
    ...
@overload
def floor(x: _NumArg, grid: _NumArg) -> num:
    """[NORMATIVE 0.1] With explicit `grid` (even `grid=1`): returns `num` (`grid <= 0` -> `E2-3`)."""
    ...

@overload
def ceil(x: _NumArg) -> int:
    """[NORMATIVE 0.1] Without `grid`: returns discrete `int`."""
    ...
@overload
def ceil(x: _NumArg, grid: _NumArg) -> num:
    """[NORMATIVE 0.1] With explicit `grid` (even `grid=1`): returns `num` (`grid <= 0` -> `E2-3`)."""
    ...

@overload
def round(x: _NumArg) -> int:
    """[NORMATIVE 0.1 — §2.2.8] Without `grid`: halfway toward `+inf`
    (`floor(x + 1/2)`, NOT half-to-even; e.g. `round(1/2) == 1`, `round(-1/2) == 0`,
    `round(-3/2) == -1`), returning discrete `int`.
    """
    ...
@overload
def round(x: _NumArg, grid: _NumArg) -> num:
    """[NORMATIVE 0.1 — §2.2.8] With explicit `grid` (even `grid=1`): halfway toward
    `+inf` (`floor(x / grid + 1/2) * grid`), returning `num` (`grid <= 0` -> `E2-3`).
    """
    ...

@overload
def trunc(x: _NumArg) -> int:
    """[NORMATIVE 0.1 — §2.2.8] Round toward zero without `grid`: returns discrete `int`
    (`floor(x)` for `x >= 0`, `ceil(x)` for `x < 0`; `trunc(-x) == -trunc(x)`).
    Binding errors raise `E3-8`; `bool`/`None`/non-numeric raises `E2-2`.
    Does NOT extend `_Rounding` (`Region` measurement `rounding` stays `"floor" | "ceil" | "round"`).
    """
    ...
@overload
def trunc(x: _NumArg, grid: _NumArg) -> num:
    """[NORMATIVE 0.1 — §2.2.8] Round toward zero to a multiple of `grid`
    (`floor(x, grid)` for `x >= 0`, `ceil(x, grid)` for `x < 0`; `trunc(-x, g) == -trunc(x, g)`).
    With explicit `grid` (positional or `grid=...`, even `grid=1`): returns `num`.
    `bool`/non-numeric raises `E2-2`; `grid <= 0` raises `E2-3`.
    """
    ...

@overload
def sqrt_floor(x: _NumArg) -> int:
    """[NORMATIVE 0.1]
    Without `grid` (1-arg call): returns discrete `int` (`x < 0` -> `E2-3`).
    """
    ...
@overload
def sqrt_floor(x: _NumArg, grid: _NumArg) -> num:
    """[NORMATIVE 0.1] With explicit `grid`
    (2nd positional arg or `grid=...`, even `grid=1`): largest multiple of `grid`
    <= sqrt(x), returning `num` (`x < 0` or `grid <= 0` -> `E2-3`).
    """
    ...

@overload
def sqrt_ceil(x: _NumArg) -> int:
    """[NORMATIVE 0.1]
    Without `grid` (1-arg call): returns discrete `int` (`x < 0` -> `E2-3`).
    """
    ...
@overload
def sqrt_ceil(x: _NumArg, grid: _NumArg) -> num:
    """[NORMATIVE 0.1] With explicit `grid`
    (2nd positional arg or `grid=...`, even `grid=1`): smallest multiple of `grid`
    >= sqrt(x), returning `num` (`x < 0` or `grid <= 0` -> `E2-3`).
    """
    ...

def fixed_num_str(x: _NumArg, digits: int) -> str:
    """[NORMATIVE 0.1 — §2.3.3] Exact ASCII fixed-point decimal string formatting
    (no exponent, no grouping, no locale; positional or keyword `x=`, `digits=`):
    - `x`: `int | num` (`bool` or non-numeric raises `E2-2`).
    - `digits`: strict runtime `int` (`bool` or `num` such as `2.0` raises `E2-2`)
      in fixed closed range `0 <= digits <= 1000` (out of range raises `E2-3`).
    - Halfway toward `+inf`: `m = floor(x * 10**digits + 1/2)`.
      * `m == 0` NEVER carries a leading `"-"` (`fixed_num_str(-0.005, 2) == "0.00"`).
      * `digits == 0` emits integer digits with NO decimal point.
      * `digits > 0` pads fractional digits with trailing zeros to exact length `digits`.
    - Checks string allocation/memory budget before allocating output while allowing
      the exact intermediate `x * 10**digits` to exceed the default 333-bit ordinary
      rational bit limit. Does NOT alter `str`/`repr`/`name_num`/`arg_hash()` or `%f` (`E2-8`).
    - Reference vectors:
      `(2.5, 0) -> "3"`, `(-1.5, 0) -> "-1"`, `(-0.005, 2) -> "0.00"`,
      `(1 / 3, 4) -> "0.3333"`, `(-2 / 3, 4) -> "-0.6667"`, `(12, 3) -> "12.000"`.
    """
    ...

def name_num(x: _NumArg) -> str:
    """[NORMATIVE 0.1] GDS-safe name fragment for an exact number (§11.1.3)."""
    ...

def name_layer(layer: Layer) -> str:
    """[NORMATIVE 0.1] GDS-safe name fragment (`[A-Za-z0-9_]+`) for
    a `Layer`, paired with `name_num(x)` for `@cell(name=...)` templates:
    - Ordinary positive `layer(L, D)` (`0 <= L, D <= 65535`) -> `"L{L}_{D}"`
      (e.g. `"L68_20"`)
    - Ordinary negative `layer(L, d).neg` (full ordinary range `0 <= L, d <= 65535`,
      internal `(L, ~d) = (L, -d - 1)`, NO `+32768` offset) -> `"L{L}_{d}_neg"`
      (e.g. `"L68_20_neg"`, `"L68_65535_neg"`)
    - Special non-output `layer(L, D)` (`L <= -1`, `0 <= D <= 65535`) -> `"Lm{-L}_{D}"`
      (e.g. `"Lm1_0"`, `"Lm2_5"`)
    Accepts positional or keyword `layer=`; binding errors raise `E3-8`, non-`Layer`
    raises `E2-2`. Bare `{layer}` interpolation in `@cell(name=...)` still formats
    via `str(layer)` and raises `E11-3` (no implicit escaping; `E11-2` is mixed-source
    same-name conflict).
    """
    ...

def arg_hash() -> str:
    """[NORMATIVE 0.1] 12-char lowercase hex
    MD5 prefix of `@cell` definition + post-binding arguments. Valid ONLY inside
    default `@cell(name=...)` templates (§11.1.2, else `E11-8`).
    - Parameter order: follows declaration order (`*args` as single tuple slot
      `rest=(...)`, `**kwargs` as single dict slot `extra={...}` preserving call-site
      left-to-right insertion order — NEVER flattened/sorted into top-level kwargs).
    - Value encoding `h(v)` (all 18 legal-call vectors bit-exact,
      including V09 `MIX(1, **{"b": 1.0, "aa": 1})` -> `"30ab04693de7"` [MD5
      `30ab04693de7dd5b1aacfd1935b9b062`]; calling `MIX(1, **{"b": 1.0, "a": 1})`
      duplicate-binds `a` and MUST raise `E3-8` at binding entry, never reaching
      `arg_hash()`):
      * Distinguishes `int` (`1`) vs `num` (`num(1)`) and recursive container type
        tags (`list[T]([...])`, `dict[K, V]({...})`, `set[T]([...])`) after defaults,
        call-site direct-container propagation, and `int -> num` promotion.
      * Preserves language-observable insertion/iteration order AND first-inserted
        representative key/element kind in `dict` and `set` (NEVER sorted by delivery
        JSON UTF-8 order).
      * `Structure` encodes by candidate structure name `structure(<repr(name)>)`
        (matching §11.1.2, no undefined `md5=...`); §5.4.2 cache reuse key
        independently uses full logical generation identity.
    - Error boundary: forbidden `@cell` args (root `netlist_view` `.kind == "netlist"`
      and its `.subckts`/`.params`, functions, bound methods, `package`, `tech`,
      `connectivity`, `derived_layer`, `connect_rule`, `selection`, `sel`, `type`)
      fail at call entry with `E5-1`; only allowed unhashable values (`layer_map`,
      allowed non-root `netlist_view`, `string.elems`, `bytes.elems`, cyclic
      containers) reach `arg_hash()` and raise `E11-9`.
    """
    ...


# --- 6.3 Geometry & Record-Level Constructors (Chapter 6, Appendix A.4) ------
def box(p0: _Point, p1: _Point) -> Box: ...
def polygon(pts: Sequence[_Point]) -> Polygon: ...
def path(
    pts: Sequence[_Point],
    width: _NumArg,
    pathtype: int = 0,
    bgnext: _NumArg = 0,
    endext: _NumArg = 0,
) -> Path: ...
def text(pos: _Point, string: str) -> Text: ...

# Note: Appendix A.1.1 allows keyword args on Laylark built-ins; this stub uses
# positional-only `/` on `region()` overloads for static overload dispatch.
@overload
def region() -> Region:
    """Return the empty `Region`."""
    ...
@overload
def region(x: _AreaShape | RecordShape, /) -> Region:
    """Convert `Box`, `Polygon`, `Path`, `Region`, `boundary_rec`, or `path_rec` to `Region`."""
    ...
@overload
def region(x: Sequence[tuple[Sequence[_Point], Sequence[Sequence[_Point]]]], /) -> Region:
    """Construct a `Region` from `[(outer_ring, [hole_ring, ...]), ...]` components."""
    ...
@overload
def region(x: Layer, /, window: _Window | None = None) -> Region:
    """Read back area on `layer` in the active `@cell` (`DerivedLayer` -> `E15-3`, negative -> `E9-4`)."""
    ...

def boundary_rec(
    pts: Sequence[_Point],
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
) -> RecordShape: ...

def box_rec(
    pts: Sequence[_Point],
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
) -> RecordShape: ...

def node_rec(
    pts: Sequence[_Point],
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
) -> RecordShape: ...

def path_rec(
    pts: Sequence[_Point],
    width: _NumArg | None = None,
    pathtype: int | None = None,
    bgnext: _NumArg | None = None,
    endext: _NumArg | None = None,
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
) -> RecordShape: ...

def text_rec(
    pos: _Point,
    string: str | bytes,
    presentation: int | None = None,
    pathtype: int | None = None,
    width: _NumArg | None = None,
    reflect: bool = False,
    abs_mag: bool = False,
    abs_angle: bool = False,
    mag: _NumArg | None = None,
    angle: _NumArg | None = None,
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
) -> RecordShape: ...

def encloses(a: _AreaShape, b: _AreaShape, d: _NumArg) -> bool:
    """[NORMATIVE 0.1] True iff `a` encloses `b` by at least distance `d >= 0` (§6.6.2)."""
    ...

def grid_sites(
    region: _AreaShape,
    size: _NumArg | tuple[_NumArg, _NumArg],
    pitch: _NumArg | tuple[_NumArg, _NumArg],
    origin: _Point = (0, 0),
) -> list[Box]:
    """[NORMATIVE 0.1 §6.6.3] Return runtime-tagged
    `list[Box]` of grid-aligned sites fitting inside `region` (retains its original
    default `origin=(0, 0)` semantics; centered cut-array utilities live in the
    ordinary package `stdlib/geometry` (`cut_boxes`), NOT in this built-in).
    """
    ...


# --- 6.4 Layers & External GDS (Chapters 7 & 12, Appendix A.5) ------
def layer(L: int, D: int) -> Layer:
    """[NORMATIVE 0.1] Construct a `Layer` (replaces removed `gds`).
    Both `L` and `D` MUST be runtime `int` (`num` raises `E7-1`):
    - Ordinary layer: `0 <= L <= 65535`, `0 <= D <= 65535`
    - Special non-output layer: `L <= -1`, `0 <= D <= 65535` (layer `-1` is
      freed after abolishing `BOUNDARY`).
    """
    ...

def layer_map(d: dict[tuple[int, int], Layer | None]) -> LayerMap:
    """[NORMATIVE 0.1] Construct a `LayerMap` from a `dict` (passing a `LayerMap` raises `E12-5`)."""
    ...

def gds_file(
    path: str,
    *,
    config: str | None = None,
    root: str | None = None,
    rename: dict[str, str] | None = None,
    prefix: str | None = None,
    layers: LayerMap | dict[tuple[int, int], Layer | None] | None = None,
    dbu: _NumArg | None = None,
    md5: str | None = None,
) -> Structure:
    """[NORMATIVE 0.1] Read an external GDS structure (§12.2)."""
    ...


# --- 6.5 Placement & Readback (Chapters 8 & 9, Appendix A.6) -----------------
@overload
def place(
    obj: _GeomArg,
    *,
    layer: Layer,
    x: _NumArg = 0,
    y: _NumArg = 0,
    orient: _Orient = "R0",
    props: _Props | None = None,
    net: str | None = None,
) -> None:
    """Place a `Shape` or `RecordShape` on `layer` inside an active `@cell`."""
    ...

@overload
def place(
    obj: Structure,
    *,
    x: _NumArg = 0,
    y: _NumArg = 0,
    orient: _Orient = "R0",
    cols: int | None = None,
    rows: int | None = None,
    col_step: _Point | None = None,
    row_step: _Point | None = None,
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
    inst: str | NetlistView | None = None,
    netmap: dict[str, str] | None = None,
    devmap: dict[str, str | NetlistView] | None = None,
    flatten: Literal[False] = False,
) -> Placement:
    """Place a `Structure` (SREF or AREF) using orthogonal `orient` inside an active `@cell`.
    [NORMATIVE 0.1] Outer `devmap=` overrides inner `device(..., netlist_dev=...)`.
    """
    ...

@overload
def place(
    obj: Structure,
    *,
    x: _NumArg = 0,
    y: _NumArg = 0,
    reflect: bool = False,
    abs_mag: bool = False,
    abs_angle: bool = False,
    mag: _NumArg = 1,
    angle: _NumArg = 0,
    cols: int | None = None,
    rows: int | None = None,
    col_step: _Point | None = None,
    row_step: _Point | None = None,
    elflags: int | None = None,
    plex: int | None = None,
    props: _Props | None = None,
    inst: str | NetlistView | None = None,
    netmap: dict[str, str] | None = None,
    devmap: dict[str, str | NetlistView] | None = None,
    flatten: Literal[False] = False,
) -> Placement:
    """Place a `Structure` using native GDS pass-through transform fields (mutually exclusive with `orient`, `E8-10`)."""
    ...

@overload
def place(
    obj: Structure,
    *,
    x: _NumArg = 0,
    y: _NumArg = 0,
    orient: _Orient = "R0",
    flatten: Literal[True],
) -> None:
    """Flatten a `Structure` into the active `@cell` (returns `None`; forbids
    AREF/inst/netmap/devmap/props, `E8-10`). Does NOT inherit child `set_bbox(...)`
    declarations into the parent cell.
    """
    ...

@overload
def place(obj: Pin) -> None:
    """Register and render a `Pin` via `tech().render_pin(obj)` inside an active `@cell`."""
    ...

@overload
def place(
    obj: Structure,
    *,
    subckt: str | NetlistView | None = None,
    netmap: dict[str, str] | None = None,
    devmap: dict[str, str | NetlistView] | None = None,
) -> None:
    """Register a top-level output root `Structure` inside an `@entry` body (returns `None`)."""
    ...

def texts(layer: Layer, window: _Window | None = None) -> list[tuple[_PointNum, str | bytes]]:
    """[NORMATIVE 0.1] Read back text labels on `layer` in the active `@cell` (§9.2)."""
    ...


# --- 6.6 Interface, Bounds & Electrical Declarations (Ch. 13, A.7) --
def pin(
    name: str,
    *,
    layer: Layer | None = None,
    shape: _RegionShape | None = None,
    label_pos: _Point | None = None,
    direction: _PinDirection | None = None,
    use: _PinUse | None = None,
    from_pin: Pin | None = None,
) -> Pin:
    """[NORMATIVE 0.1] Construct a read-only `Pin` (§13.4.1).
    IMPORTANT:
    - `shape` accepts ONLY positive-area `Box | Polygon | Region | None`.
      Expanding `anchor(target)` to `Shape` and adding `Path.points`
      do NOT widen `pin(shape=...)` — passing `Path`, `Text`, or `RecordShape`
      raises `E13-2`.
    - Pure-point pin (`shape=None`, `label_pos=(x, y)`): attaches on the closed
      set of every eligible conductor island containing `label_pos` WITHOUT
      creating a bridging edge across islands.
    """
    ...

def device(
    name: str,
    cls: str,
    region: _RegionShape | None = None,
    terminals: dict[str, str] | None = None,
    body: str | None = None,
    params: dict[str, Any] | None = None,
    netlist_dev: str | NetlistView | Sequence[str | NetlistView] | None = None,
) -> None:
    """[NORMATIVE 0.1] Register a logical device annotation
    in an active `@cell` (§13.3.2). `region` accepts ONLY `Box | Polygon | Region | None`
    (`E13-3`). Outer `place(..., devmap=...)` overrides inner `netlist_dev=`.
    """
    ...

def obstruction(layer: Layer, shape: _AreaShape) -> None:
    """[NORMATIVE 0.1] Register a routing/placement obstruction in an active `@cell` (§13.6.1).
    `shape` accepts ONLY non-empty area `Box | Polygon | Path | Region` (NOT `Text` or `RecordShape`, `E13-2`).
    """
    ...

def anchor(name: str, target: _Point | Shape) -> None:
    """[NORMATIVE 0.1] Register a named anchor in an active `@cell` (§13.6.2).
    Accepts a 2-tuple point `(x, y)` (list raises `E2-2`) or ANY `Shape`
    (`Box | Polygon | Path | Text | Region`; empty `Region` or `RecordShape` raises `E13-2`).
    """
    ...

def set_bbox(box: Box) -> None:
    """[NORMATIVE 0.1] Declare the semantic cell bounding box
    inside an active `@cell` (replaces abolished `BOUNDARY` and `BaseTech.boundary_output`).
    - Single normal required param `box` (positional or `box=`; binding error -> `E3-8`).
    - Calling outside an active `@cell` or during default/template/assertion guard -> `E3-6`.
    - Requires a positive-area `Box` (`box.width > 0 and box.height > 0`, else `E13-2`
      with NO warning emitted and active bbox unchanged). Returns `None`; does NOT
      check `E8-1` or emit GDS shapes.
    - Follows §8.5.1 outward rounding to `GRID` (overriding implicit bbox and suppressing
      local `E8-9`). Shapes (e.g. power rails) MAY protrude outside; spatial indexing and
      rendering use actual `content_envelope` separately. NOT inherited on `flatten=True`.
    - Callable multiple times in one `@cell`: the LAST valid declaration wins; from the
      2nd valid call onward each emits non-blocking `warning:bbox-redefined` in chained
      order (`k-1 -> k`) under `eval-report.json` `warnings.bbox_redefined` (default
      `{"enabled": true, "items": []}`, 6 required fields: `loc`, `previous_loc`,
      `gen_id`, `strname`, and locked two-point `[[xmin, ymin], [xmax, ymax]]`
      `previous_bbox` / `new_bbox` in Appendix E.1 exact rational encoding; merged with
      `warning:int-from-num` in one dynamic subtree sequence for `@cell` entry cache replay).
    """
    ...


# --- 6.7 Netlist, Connectivity & Tech (Chapters 14, 15, 18, A.8 - A.10) ------
def netlist(name: str) -> NetlistView:
    """[NORMATIVE 0.1] Open the root `NetlistView` (`kind == "netlist"`) declared by `@entry(netlists=...)`."""
    ...

def connectivity(
    conductors: Sequence[_LayerExpr],
    derive: Sequence[DerivedLayer] | None = None,
    connect: Sequence[ConnectRule] | None = None,
    *,
    stop: dict[_LayerExpr, _LayerOrList] | None = None,
    pin_map: dict[Layer, _LayerOrList] | None = None,
) -> Connectivity:
    """[NORMATIVE 0.1] Build a process connectivity
    rule table (§15.1.1). Invalid `conductors` (including duplicate equivalent
    conductors), `derive`, `stop`, or `pin_map` raises `E15-1`.
    - `stop`: optional ordinary `dict` mapping each declared conductor (`Layer` or
      **named** `DerivedLayer` in `conductors`) to a single blocking layer (ordinary/
      special non-negative `Layer` or named `DerivedLayer` in `derive`) or a NON-EMPTY
      `list` of them (`[]` -> `E15-1`). Clips `C_eff = C \\ union(stop[C])` before
      splitting conductor blocks (e.g. `stop={poly_cond: gate}`).
      Named `DerivedLayer` keys (from `derive_layer`) are
      structurally hashable in ordinary dicts/sets, while anonymous `DerivedLayer`
      expressions fail with `E2-5` at dict construction; non-conductor named keys,
      same-name mismatched definitions, and anonymous values fail with `E15-1` inside
      `connectivity()`. Built-in `hash()` remains `str | bytes` ONLY; `@cell` remains `E5-1`.
    - `pin_map`: optional ordinary `dict` mapping an ordinary/special non-negative
      `Layer` (NOT `DerivedLayer`) to a single declared conductor in `conductors` or
      a NON-EMPTY `list` of them (`[]` -> `E15-1`). Applies to `pin` declarations ONLY
      (takes precedence over default `pos_src` self-mapping without fallback; does NOT
      affect `place(..., layer=L, net=...)`).
    """
    ...

def derive_layer(name: str, expr: _LayerExpr) -> DerivedLayer:
    """[NORMATIVE 0.1] Name a derived-layer expression
    for connectivity rules (§15.2.1). Returned named `DerivedLayer` instances are
    structurally hashable in general `dict`/`set` by `(name, expr_structure)` with
    O(1) DAG digest caching (unlike anonymous `DerivedLayer` expressions which raise
    `E2-5`). Still rejected by built-in `hash()` (`E2-2`) and `@cell` args (`E5-1`).
    """
    ...

def connect(
    via: _LayerExpr,
    joins: _LayerExpr | Sequence[_LayerExpr],
    to: _LayerExpr,
    *,
    stop: _LayerOrList | None = None,
    within: _LayerOrList | None = None,
) -> ConnectRule:
    """[NORMATIVE 0.1] Declare a via connection
    rule (§15.3.3). Invalid `via`/`joins`/`to`/`stop`/`within` (including empty
    list `[]`, negative layer, anonymous `DerivedLayer`, or undeclared named
    `DerivedLayer`) raises `E15-2`.
    - `stop`: optional single layer reference or NON-EMPTY `list` (exclusion mask `S`).
    - `within`: optional single layer reference or NON-EMPTY `list` (inclusion mask `W`).
    - Per-rule clip-then-split: computes `V_e = (V & W) \\ S` FIRST, then splits `V_e`
      into connected islands before linking `joins` and `to` (supports MIM inside
      `capm <-> M4` and outside `M3 <-> M4` without global derived layers).
    """
    ...

def layer_and(a: _LayerExpr, b: _LayerExpr) -> DerivedLayer: ...
def layer_or(a: _LayerExpr, b: _LayerExpr) -> DerivedLayer: ...
def layer_not(a: _LayerExpr, b: _LayerExpr) -> DerivedLayer: ...
def layer_grow(a: _LayerExpr, dx: _NumArg, dy: _NumArg | None = None) -> DerivedLayer: ...
def layer_shrink(a: _LayerExpr, dx: _NumArg, dy: _NumArg | None = None) -> DerivedLayer: ...
def chip_bounds() -> DerivedLayer: ...

def waiver(
    reason: str,
    target: str | None = None,
    cls: str | None = None,
    params: dict[str, Any] | None = None,
    region: _RegionShape | None = None,
    path: Placement | None = None,
    max_hits: int | None = None,
) -> None:
    """[NORMATIVE 0.1] Register
    an assertion waiver in an active `@cell` (§16.6).
    - `target`: local name or §16.2.4 qualified name (in-class `@cell` `<CellName>`
      is `DefClass.Method`). Target disambiguation, `path` scope matching, `unused`,
      and finite quota competition ALWAYS run over the full reachable assertion-
      declaration index across the entire generation DAG / placement tree at every
      `check_level`.
    - `cls`: accepts ONLY the 10 normative assertion classes (`"isolated"`, `"connected"`,
      etc.); passing removed `"short"` / `"open"` / `"same_net"` raises `E16-4`.
    - `params`: for `cls="connected"`, ONLY public whitelist keys `"target"` and
      `"expect"` are accepted (§16.6.1); passing internal key `"net"` raises `E16-4`.
    - `unused` & finite `max_hits` quota competition: target-ambiguous
      invalidation and `max_hits == 0` are deterministically `unused = True`
      (`suppressed_count = 0`); valid non-zero quota waivers have `unused = True`
      iff `suppressed_count == 0` AND no contested hits or skipped/`unchecked`
      matching candidate assertions exist (`P_comp(w) == empty`). Under non-`"full"`
      skips or `unchecked` candidates, `suppressed_count` and `overflow_count` count
      strictly deterministic outcomes only, and instances with quota-contested
      violations enter `"unchecked"` with non-empty `unchecked_scope`.
    - A2: `sel.*` read-only guard is active ONLY during `assert_*` / `waiver` arg eval.
    - A3: `waiver(..., region=...)` matches stable known `G_known` violation contours
      inside `region`; when all known violations are waived while `unchecked_scope`
      is non-empty, the instance's final status is `"unchecked"` (NOT `"waived"`).
    """
    ...

def tech() -> _TechView:
    """[NORMATIVE 0.1] Return the active process view (§18.4.4).
    - Inside an active `@cell(tech=Decl)`: returns a restricted view that enforces
      `E18-12` on undeclared members and `E3-8` on implementation tail parameters
      even when a method/in-class `@cell` is stored in a variable, passed as a
      callback, or invoked via `*args`/`**kwargs`.
    - Inside `@entry` (no active `@cell`): exposes the full bound implementation.
    - During module loading: raises `E3-11`.
    - DISTINCT from type annotations: annotating `t: SomeInterface` checks type
      compatibility only and does NOT wrap a concrete class object into a
      restricted view.
    """
    ...


# --- 6.8 Normative 0.1 Selections & All 10 Assertions (Ch. 16, §16.5-16.6) ---
# All 10 merged/renamed assertions, `Selection`, `sel` (including `sel.own`), and
# `waiver` are NORMATIVE Laylark 0.1 predeclared built-ins (NO `--draft-assertions`
# gate). Checker uses unified `check_level` (`--check-level 0 | <k> | auto | full`,
# default `"auto"`, NO `--full`, `check_mode`, or `all` alias):
# - `"full"` evaluates all reachable assertions (`0` skips);
# - Non-`"full"` levels (`0`, `<k>`, `"auto"`) evaluate ONLY top-level assertions
#   (`pi == ()`), charge `@cell(..., check_flatten=True)` edges at `0` depth cost
#   without penetrating already-unexpanded black-box parents, count all reachable
#   subcell assertions across the full occurrence tree (`AREF` `cols * rows`) in
#   `summary.skipped_subcell_assertions` / `by_statement[].skipped_count`, keep
#   `by_statement[].exec_count` and `summary.unexecuted_statements` invariant across
#   all `check_level` settings, and conservatively report `unchecked` whenever
#   unexpanded child envelopes could merge/alter violation units or waiver quotas.
# - Offline checker validates all finite `content_envelope` bounds bottom-up over
#   the logical generation DAG before running any `check_level` (`invalid_evidence`
#   exit `4`; `interface_summary` is NOT delivered in `0.1`).
@final
class _SelectionNamespace:
    """[STUB-ONLY] Type of predeclared `sel`.
    - Runtime `type(sel) == "selection_namespace"`, `str(sel) == repr(sel) == "<sel>"`.
    - Always truthy (`True`); incomparable and unhashable (`E2-5`); forbidden as `@cell`
      argument at any nesting depth (`E5-1`).
    - Exposes ONLY the 12 members below (8 constructors + 4 transforms); unknown attr
      read raises `E2-11`, attribute write raises `E2-6`. May be shadowed lexically.
    - A2 read-only guard is active ONLY while evaluating `assert_*` / `waiver` args.
    """

    def own(_self, layer: Layer, window: _Window | None = None) -> Selection:
        """[NORMATIVE 0.1 — §16.3.3, §16.5.1] Select shapes placed directly by the active
        `@cell` on `layer` (after local negative clipping; INCLUDES `flatten=True`
        copies; EXCLUDES unflattened child references even when `@cell(..., check_flatten=True)`;
        never contains child blackbox Δ).
        """
        ...
    def self(_self, layer: Layer, window: _Window | None = None) -> Selection: ...
    def final(_self, layer: Layer, window: _Window | None = None) -> Selection: ...
    def region(_self, geom: _RegionShape) -> Selection: ...
    def net(_self, name: str, layer: Layer | None = None, window: _Window | None = None) -> Selection: ...
    def self_devices(
        _self,
        cls: str | None = None,
        body: str | None = None,
        net: str | None = None,
    ) -> Selection: ...
    def self_pins(
        _self,
        name: str | None = None,
        layer: Layer | None = None,
        direction: _PinDirection | None = None,
        use: _PinUse | None = None,
        own_only: bool = False,
    ) -> Selection: ...
    def self_nets(_self, name: str | None = None) -> Selection:
        """[NORMATIVE 0.1] Select nets with area declarations
        (`place(..., net=...)` or area-shape `pin`) in the current subtree ONLY;
        EXCLUDES pure-point `label_pos` pins (§16.3.3).
        """
        ...
    def devices_in(
        _self,
        geom_sel: Selection,
        mode: Literal["intersects", "inside"] = "intersects",
    ) -> Selection: ...
    def pins_in(
        _self,
        geom_sel: Selection,
        mode: Literal["intersects", "inside"] = "intersects",
    ) -> Selection: ...
    def region_of(_self, obj_sel: Selection, layer: Layer | None = None) -> Selection:
        """[NORMATIVE 0.1] Extract geometry from
        an object selection; when `obj_sel` is `net`-subclass, propagates full `L_conn`
        connectivity dependencies (same as `sel.net`). Pure-point pins contribute empty region.
        """
        ...
    def fill_holes(_self, geom_sel: Selection) -> Selection: ...


sel: Final[_SelectionNamespace]
"""[NORMATIVE 0.1] Predeclared closed typed selection namespace (`type(sel) == "selection_namespace"`, `str(sel) == "<sel>"`)."""

def assert_keepout(
    layer: Layer,
    region: _RegionShape,
    scope: _Scope,
    *,
    name: str | None = None,
) -> None:
    """[NORMATIVE 0.1] Keepout assertion (§16.1).
    `region` accepts ONLY `Box | Polygon | Region` (`E16-2`).
    `scope` accepts `"own"` | `"self"` | `"outside"` | `"global"` (else `E16-2`).
    """
    ...

@overload
def assert_width(
    target: Selection,
    d: _NumArg,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...
@overload
def assert_width(
    layer: Layer,
    d: _NumArg,
    window: _RegionShape | None = None,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...

@overload
def assert_space(
    target: Selection,
    d: _NumArg,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...
@overload
def assert_space(
    target_a: Selection,
    target_b: Selection,
    d: _NumArg,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...
@overload
def assert_space(
    layer: Layer,
    d: _NumArg,
    window: _RegionShape | None = None,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...

def assert_enclosure(
    outer: Layer | Selection,
    inner: Layer | Selection,
    d: _NumArg,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...

def assert_symmetric(
    target: Layer | Selection,
    axis: tuple[Literal["x", "y"], _NumArg],
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...

def assert_inside_ring(
    devices: Selection,
    ring: Layer | Selection,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...

def assert_isolated(
    nets: str | Sequence[str] | Selection | None = None,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None:
    """[NORMATIVE 0.1] Electrical isolation assertion
    (`cls="isolated"`, replaces removed `assert_short`; NO alias).
    - `nets`: `None` (default: ALL effective electrical nets in current subtree,
      INCLUDING pure-point `label_pos` pin attachments — wider than `sel.self_nets()`),
      `str`, `list[str]`, or `net`-subclass `Selection` (explicit `nets=sel.self_nets()`
      restricts to area-declared nets only).
    - `selected_exact` & `expect`: count distinct stable electrical connected components
      (`K_opt == K_known`) touched by selected target nets (when `N_sel` and all
      selected declarations/pins have definite attachment; interior child overlap
      contained inside an unstopped confirmed block preserves `K_opt == K_known`).
      Possible optimistic attachment of an UNSELECTED foreign net affects isolation
      risk (`unchecked_scope`) ONLY and keeps `selected_exact` exact (so mismatched
      `expect` still adds a confirmed `expect` violation alongside `unchecked_scope`).
      Uncertain selected-net attachment, actual optimistic block expansion/merge
      (`K_opt != K_known`), or unexpanded non-`"full"` `content_envelope` unable to
      prove `K_opt == K_known` yields `selected_exact = "unknown"` with NO `expect`
      violation. `A3` traces remote unknown edges in `K_opt \\ K_known` regardless of
      `expect`; guards violation unit stability under bounded `check_level`.
    """
    ...

@overload
def assert_connected(
    target: str,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None:
    """[NORMATIVE 0.1] Net-name form (`cls="connected"`,
    replaces removed `assert_open`). `target` is a non-empty local net name `str`
    (invalid type -> `E16-2` at eval). Pure-point `label_pos` pins participate in
    electrical attachment; `selected_exact` and `expect` count electrical connected
    components attached to that effective net.
    """
    ...
@overload
def assert_connected(
    target: Selection,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None:
    """[NORMATIVE 0.1] Pin-selection form (`cls="connected"`,
    replaces removed `assert_same_net`). `target` MUST be a `pin`-subclass `Selection`
    (else `E16-2` at eval):
    - Confirmed mixed effective nets (`|N_must| >= 2`, checked FIRST on `S_must`
      across the full pin/netmap declaration hierarchy — including `AREF` per-element
      bindings and truncated subtrees — at ALL `check_level` settings `0`/`<k>`/`"auto"`/`"full"`,
      identical in source & offline evidence modes):
      checker reports §3.6.3 context-4 basic error `E16-2` at the `assert_connected`
      call site with top + placement path and sorted conflicting net names, writes
      stderr & exits with code `1` (never `0`/`2`/`4`); all already-produced valid
      eval artifacts (GDS, evidence, structure manifest) and `eval-report.json`
      (`status: "ok", completed: true, diagnostics: []`) are preserved intact. In
      `check-report.json`, ONLY the aborted top `tops[i]` has `completed: false`,
      `diagnostics: [{"code": "E16-2", ...}]`, `summary.abort_location = loc`,
      `expected_instances`, `completed_instances = 0`,
      `unvisited_instances = expected_instances`, required 4-key
      `summary.state_counts = {"satisfied": 0, "violation": 0, "unchecked": 0, "waived": 0}`
      (strictly counting completed final-state instances without fabricating states),
      real `skipped_subcell_assertions` and `unexecuted_statements`, `covered_classes: []`,
      and `covered_named_assertions: []`. Other healthy tops `tops[j]` in multi-root
      checks finish with `completed: true` and keep their real `instances[]`,
      `by_statement[]`, `waivers[]`, and non-zero `summary.state_counts`; document-level
      `completed = all(t["completed"] for t in tops)` is `false`.
      Distinction from other incomplete modes: when mid-traversal `resource_abort` or
      offline `invalid_evidence` halts before instance enumeration completes, §17.3.1
      requires `expected_instances` and `unvisited_instances` to be `"unknown"` (NOT `0`),
      while `state_counts` still keeps all 4 keys recording actual completed instances.
    - Uncertain mixed nets (`|N_must| <= 1` and `|N_may| >= 2` due to blackbox Δ):
      NO `E16-2`, check completes normally (`completed: true`, exit `0`), instance
      state `"unchecked"`.
    - Same effective net (`|N_may| <= 1`): `selected_exact` and `expect` count
      selected pin access-point instances `len(S)`; when `|S_must| < |S_may|`, outputs
      `selected_exact = "unknown"` and `selected_interval = [|S_must|, |S_may|]`; when
      `S` is exact (`S_must == S_may`) but pin attachment or block `K_opt != K_known`
      is uncertain, enters `"unchecked"` preserving `selected_exact = len(S)` without
      adding an `expect` violation.
    """
    ...

@overload
def assert_param_match(
    param_name: str,
    actual: Any,
    expected: Any,
    *,
    name: str | None = None,
    expect: int | None = None,
) -> None: ...
@overload
def assert_param_match(
    device_name: str,
    param_name: str | None = None,
    *,
    target_netlist_dev: str | NetlistView | None = None,
    name: str | None = None,
    expect: int | None = None,
) -> None:
    """[NORMATIVE 0.1] Device parameter check; full binding
    precedence: nearest outer `place(..., devmap=...)` > top-level netlist binding /
    own `netlist_dev=` > leaf `device(..., inst=...)`.
    """
    ...

def assert_count(
    selection: Selection,
    expect: int,
    *,
    name: str | None = None,
) -> None: ...


# =============================================================================
# 7. Removed Names, Ordinary Standard Packages & Verification Baseline
#    (Comments Only — ZERO Definitions)
# =============================================================================
# Removed Starlark built-ins (`E2-8` when referenced unshadowed):
#   - `float`: use exact decimal literals (`0.18`), `num(x)`, or exact `/`
#   - `dir`: list names explicitly or use `dict.keys()`
#   - `getattr` : use static attribute access or `dict.get(k, default)`
#   - `hasattr` : use `k in d` on dicts or documented attributes
# Removed Laylark names (`E3-1` when referenced unshadowed; NO aliases):
#   - `gds`: renamed to `layer(L, D)`
#   - `REQUIRED`: renamed to `ABSTRACT`
#   - `BOUNDARY`: abolished; use `set_bbox(box)`
#                         for semantic bounds and explicit physical layers for
#                         outlines (`BaseTech.boundary_output` removed; layer `-1` freed)
#   - `assert_short`: renamed to `assert_isolated` (`waiver(cls="short")` -> `E16-4`)
#   - `assert_open`: merged into `assert_connected` (`waiver(cls="open")` -> `E16-4`)
#   - `assert_same_net` : merged into `assert_connected` (`waiver(cls="same_net")` -> `E16-4`)
# Ordinary Standard Packages (NOT predeclared built-ins; NEVER define here):
#   - `stdlib/geometry/pkg.lyk` (`geometry@0.1.0`, search root `stdlib/`):
#     Import via `G = use("geometry", version="0.1.0")`.
#     Exports: `cut_boxes`, `bbox_of`, `widen`, `legal_pad`, `add`, `put`,
#     `shapes`, `moved`, `oriented`, `merged`, `region_of`, `bbox`, `place_rec`
#     (each layer list is an independent copy; ONLY `place_rec` places geometry).
#     `grid_sites(region, size, pitch, origin=(0, 0))` retains its §6.6.3 semantics.
# Verification Baseline (Laylark 0.1 frozen baseline):
#   - Spec 0.1 frozen baseline: Chapters 0-21 + Appendices A-I + `laylark_builtins.pyi`
#     synchronized to Laylark `0.1`:
#     * File marker: `from __future__ import laylark_0_1` (`laylark_1_0` -> `E1-1`);
#     * `prelude.lyk`: 1191 B UTF-8 LF, MD5 `5ed1f90002c14c8cc21ba981302bcc17`
#     * Delivery schemas: `schema_version == "0.1"`, `lang_version == "0.1"`,
#       `interface_summary` stopped, required boolean `generations[].check_flatten`;
#     * New built-ins & decorator option: `trunc(x, grid=1)`, `fixed_num_str(x, digits)`
#       (6 locked vectors), `@cell(..., check_flatten=False)` (duplicate kwargs `E3-8`);
#     * Unified checker levels: `--check-level 0 | <k> | auto | full` (Option B `auto`
#       policy/threshold/expansion summary disclosure) + bottom-up DAG
#       `content_envelope` validation (`invalid_evidence` exit `4`), full-tree
#       reachable assertion-declaration index (`DefClass.Method`), unified
#       `unused` & finite-quota competition, and depth-truncation stability
#       and cross-level `E16-2` mixed-net guarantee;
#     * All 18/18 legal H2 `arg_hash()` MD5 vectors preserved bit-exact (including V09
#       `MIX(1, **{"b": 1.0, "aa": 1})` -> `30ab04693de7` [MD5
#       `30ab04693de7dd5b1aacfd1935b9b062`] and `MIX(1, **{"b": 1.0, "a": 1})` -> `E3-8`).
