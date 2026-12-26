# Chapter 1 File Marker, Lexical Structure, and Syntax

This chapter specifies the file extension and encoding of Laylark source files, the mandatory file marker, lexical elements (including exact decimal and exponent literals and basic f-strings), syntactic differences relative to the Starlark specification (Chapter 0, 0.3.1), out-of-bounds constructs rejected during parsing together with replacement hints, and language version uniqueness and compatibility boundaries. Formatter requirements and recommended coding style are given in Appendix C (C.1 normative, remainder informative) and are not specified in this chapter.

## 1.1 Source Files and File Marker

1.1.1 **Source file extension and encoding**: The standard file extension for Laylark source files is `.lyk` (`.py` must not be used, so that files are not accidentally executed directly as ordinary Python). Source files must use valid UTF-8 encoding, and line endings support `\n`, `\r\n`, and `\r` (normalization rules normatively reference the Starlark specification, Chapter 0, 0.3.1); any file containing invalid UTF-8 byte sequences raises a basic error (`E1-2`) during lexical analysis.

1.1.2 **Mandatory file marker**: In every `.lyk` source file, after optional blank lines, comments (`#`), and at most one optional module docstring (a single plain `string` literal expression statement, without f-strings, `bytes` literals, concatenation, or enclosing parentheses), **the first statement must** be the file marker statement, whose exact grammar is:

```ebnf
FileMarker     = 'from' '__future__' 'import' VersionFeature NEWLINE
VersionFeature = 'laylark_' DecNoLeadZero '_' DecNoLeadZero
DecNoLeadZero  = '0' | [1-9] [0-9]*
```

For Laylark 0.2, this statement is written `from __future__ import laylark_0_2` (corresponding to the language version 2-tuple `(0, 2)`; Laylark 0.2 is incompatible with 0.1, and a conforming 0.2 interpreter **accepts only** `laylark_0_2`, reporting `E1-1` for `laylark_0_1`, `laylark_1_0`, or any other version marker as an unsupported version; see Section 1.5). The file marker must not carry an `as` alias, parentheses, or comma-separated multiple names. Omitting this marker, placing it after any other statement, or declaring a language version not supported by the current interpreter must raise a basic error (`E1-1`) before evaluation begins. Any `from` statement appearing anywhere else in the file (including a second occurrence of `from __future__ import ...`) is a static syntax error (`E1-5`).

Note: `from __future__ import laylark_0_2` is itself valid Python syntax, allowing general-purpose editors and parsers to work directly; CPython rejects unknown future features at compile time, while upstream Starlark does not recognize `from` statements, preventing `.lyk` files at the tooling layer from being mistakenly executed by Python or upstream Starlark. Laylark 0.2 has completely removed 0.1's top-level `package(...)` declaration and `use(...)` import syntax, managing module dependencies instead via unified closed `load(...)` statements and external mount root assembly tables (Chapter 4).

Example: Valid opening of a module or design file (extension `.lyk`):

```python
"""Analog building blocks module."""
from __future__ import laylark_0_2

load("@pdk/tech.lyk", "StdCmos")
load("./nmos.lyk", _NMOS="NMOS")
NMOS = _NMOS
```

## 1.2 Lexical Elements and Exact Numeric Literals

1.2.1 **Inherited base lexical structure**: Comments, indentation (`INDENT`/`DEDENT`), line continuations, identifiers, string literals (single-, double-, and triple-quoted, plus `r` raw strings), byte string literals (`b`, `rb`/`br`; Chapter 2, 2.1.2), and general delimiters in Laylark normatively reference the Starlark specification (Chapter 0, 0.3.1). Invalid escape sequences in string literals, or `\u`/`\U` escapes encoding surrogate code points (`U+D800`–`U+DFFF`) or code points greater than `U+10FFFF`, are lexical-phase basic errors (`E1-2`; Chapter 2, 2.3.1). `\u`/`\U` escapes in byte string literals follow Starlark and denote the UTF-8 encoded bytes of that code point; for example, `b"\u00e9"` equals `b"\xc3\xa9"`.

1.2.2 **Exact numeric literals**: Laylark has no IEEE-754 floating-point literals; all numeric literals are interpreted directly according to their lexical form as discrete exact integers (`int`) or continuous exact rationals (`num`) (Chapter 2, 2.2.1, 2.2.4):

- **Integer literals (runtime type `int`)**: Following the Starlark specification (0.3.1), decimal (`0` or `[1-9][0-9]*`, where non-zero decimal literals must not have leading zeros), hexadecimal (`0x`/`0X`), and octal (`0o`/`0O`) literals are supported, without underscore digit separators; **binary literals `0b`/`0B` are not provided**, so an integer literal prefixed with `0b`/`0B` in source code raises a lexical error (`E1-2`), and the diagnostic must suggest using `int("...", 2)` or `int("0b...", 0)` instead; a numeric literal immediately followed by letters (such as `6burgle`) is likewise an invalid numeric literal and raises `E1-2`;
- **Decimal and exponent literals (runtime type `num`)**: These retain the lexical spelling of Starlark floating-point literals, but **must preserve the raw decimal text** during lexical analysis and directly construct an exact `num` rational $d \times 10^k$ in base 10 (even when the reduced denominator is 1, such as `1.0` or `2.5e6`, the runtime type remains `num` rather than `int`), and must not pass through host binary floating-point numbers (IEEE-754):

```ebnf
DecimalLit = DecDigits '.' [DecDigits] [Exponent]
           | '.' DecDigits [Exponent]
           | DecDigits Exponent
DecDigits  = [0-9]+
Exponent   = ('e' | 'E') ['+' | '-'] DecDigits
```

A conforming implementation must satisfy the following minimum consistency identities combining exact numeric values, exponents, unary negation, and rounding:

| Expression | Required exact result |
| --- | --- |
| `0.1 == 1 / 10` | `True` |
| `0.1 != 0.10000000000000001` | `True` |
| `0.1 * 10 == 1` | `True` |
| `1e-3 == 1 / 1000` | `True` |
| `2.5e6 == 2500000` | `True` |
| `-2 ** 2 == -4` | `True` |
| `(-2) ** 2 == 4` | `True` |
| `2 ** -3 == 1 / 8` | `True` |
| `2 ** 3 ** 2 == 512` | `True` |
| `floor(-1.5) == -2` | `True` |
| `ceil(-1.5) == -1` | `True` |
| `(-3) // 2 == -2` and `(-3) % 2 == 1` | `True` |
| `floor(-1e-1) == -1` | `True` |

1.2.3 **Keywords and reserved tokens**:

- **Active keywords**: `and`, `break`, `class` (used only for module top-level class definitions in 1.3.6), `continue`, `def`, `elif`, `else`, `for`, `from` (used only for the file marker in 1.1.2), `if`, `import` (used only for the file marker in 1.1.2), `in`, `is` (used only for null checks in 1.3.3), `lambda`, `load`, `not`, `or`, `pass`, `return`, `while`;
- **Reserved rejected keywords** (must not be used as identifiers; when used as statements, they raise `E1-5` with a replacement hint per 1.4.1, and when used as identifiers, they raise `E1-3`): `as`, `assert`, `async`, `await`, `del`, `except`, `finally`, `global`, `nonlocal`, `raise`, `try`, `with`, `yield`;
- **Context-sensitive names**: `cell`, `entry`, and `abstract` are not lexical keywords (preserving compatibility with Python syntax, e.g., allowing them as keyword parameter names, attribute names, or ordinary variable names) and have special syntactic roles only in module top-level function decorators (1.3.1) and in class definitions and in-class `@cell` method decorators (1.3.6) (`package` and `use` from 0.1 have been completely removed in 0.2, no longer carry any special syntactic role, and are treated as ordinary identifiers);
- **Operators and delimiters**: Extending the operator and delimiter tables of the Starlark specification (0.3.1), Laylark adds `**` and `**=` (1.3.4), the decorator prefix `@` (1.3.1, 1.3.6; binary matrix multiplication `@` and `@=` raise `E1-5` per 1.4.1), the return-type arrow `->`, and the ellipsis `...` used solely in variadic homogeneous tuple type annotations `tuple[T, ...]` (1.3.7).

1.2.4 **Basic f-string lexical structure and syntax**: Laylark supports basic f-string literals prefixed with `f` or `F` combined with single, double, or triple quotes (`f"..."`, `f'...'`, `f"""..."""`, `f'''...'''`). In literal text, `{{` and `}}` escape to single literal characters `{` and `}`, respectively; single braces `{ Expr }` enclose a non-empty Laylark expression, evaluated from left to right in source order, converted to a string according to the `str()` rules of Chapter 2 (2.3.2–2.3.4), and concatenated. In 0.2, basic f-strings do not support format specifiers (`{expr:spec}`), conversion flags (`{expr!r}`/`{expr!s}`), debugging equals (`{expr=}`), raw prefixes (`rf`/`fr`), backslashes directly inside braces, reusing the same quote delimiter as the outer f-string inside braces, or nested f-strings; any of these constructs, unmatched `{`/`}`, or empty `{}` raises basic error `E1-2`; expressions inside replacement fields are checked under general grammar rules, and errors in the expression itself raise `E1-3` or `E1-5` according to the violated rule (for example, writing a set literal inside a replacement field raises `E1-3`).

## 1.3 Syntactic Differences from Starlark

This section lists all syntactic extensions and modifications in Laylark relative to the Starlark specification (0.3.1) (all unmodified grammar productions normatively reference the Starlark specification; the complete list of differences is summarized in Chapter 21).

1.3.1 **Module top-level decorators `@cell` and `@entry`**: Laylark permits attaching a `@cell` or `@entry` decorator before a `def` definition statement at module top level (`@abstract` on class definitions and `@cell` method decorators inside classes inheriting `BaseTech` are specified in 1.3.6):

```ebnf
DecoratedDef = '@' ('cell' | 'entry') ['(' [Arguments] ')'] NEWLINE DefStmt
```

Module top-level `@cell` and `@entry` definitions must appear directly at module top level (they must not appear inside functions, `@cell`, `@entry`, `if`, `for`, or `while`; `@entry` must also not appear inside a `class` body); a single `def` may carry at most one decorator, must not stack multiple decorators, and must not use any function decorator name other than `@cell` or `@entry` (violating any of these rules raises `E1-4`; invalid decorators on classes and class methods raise `E1-6` per 1.3.6). Both `@cell` and `@entry` at module top level must specify the `tech=` keyword argument declaring the required process classes or the bound process implementation (Chapter 5, 5.2.6, 5.6.2; Chapter 18, 18.4); omitting it raises `E18-7`.

1.3.2 **Module top-level control flow and reassignment**: Unlike the Starlark specification (0.3.1), Laylark permits writing `if`, `for`, and `while` statements (arbitrarily nested) directly at module top level, and permits reassignment and augmented assignment to top-level ordinary variables during the module loading phase (Chapter 3, 3.1.7, 3.2.2–3.2.3). However, the sole import statement `load(...)` must still appear directly in the module top-level statement sequence and must not be placed inside `if`, `for`, `while`, function bodies, or class bodies (Chapter 4, Section 4.3).

1.3.3 **Restricted null checks `x is None` and `x is not None`**: Whereas Starlark forbids `is`, Laylark opens in the comparison expression grammar **only the two non-chained null-check forms whose right-hand side is the bare literal identifier `None`** (at the same precedence level as the other comparison operators in the operator precedence table of Starlark specification `c0af0ea`, Chapter 0, 0.3.1; `HigherExpr` below denotes the expression precedence level immediately above comparisons in Starlark `c0af0ea`, namely bitwise OR `|` and all higher unary/binary operations up to `PrimaryExpr`):

```ebnf
NullCheck  = HigherExpr 'is' ['not'] 'None'
```

Any `is` or `is not` construct that does not match these two forms—including `None is x`, `None is not x`, `a is b`, `x is (None)`, and chained comparisons combined with other comparisons (such as `a == b is None` or `x is None is None`)—even inside a branch that is never executed, **must raise a static syntax error (`E1-3`) during parsing**. The right-hand `None` is a syntactic literal directly testing for the `None` singleton without variable scope lookup (even if a lexical block shadows the predeclared name `None`, `x is None` still tests whether `x` is the true `None` singleton, consistent with Chapter 2, 2.5.2).

1.3.4 **Integer-exponent exponentiation `**` and `**=`**: Laylark incorporates the exponentiation operators `**` and `**=` into the expression and augmented assignment grammar of Starlark specification `c0af0ea` (binding tighter than multiplication/division and tighter than unary `+`, `-`, `~` on the left, **right-associative**, and permitting unary operators on the right operand, consistent with Python; `PrimaryExpr` below references Starlark `c0af0ea`):

```ebnf
Factor     = ('+' | '-' | '~') Factor | Power
Power      = PrimaryExpr ['**' Factor]
AugAssign  = '+=' | '-=' | '*=' | '/=' | '//=' | '%=' | '**='
           | '&=' | '|=' | '^=' | '<<=' | '>>='
```

Exact semantics and the integer-exponent restriction are specified in Chapter 2, 2.2.5 and Chapter 3, 3.2.6.

1.3.5 **Dot access and f-strings**: Member dot access `PrimaryExpr '.' IDENT` (following the `DotSuffix` grammar of Starlark specification `c0af0ea`) is used for built-in type methods, attributes and methods of domain values (geometry values, structures, placement handles, netlist views, process views), and class attributes and methods (1.3.6; Chapter 2, 2.4.3—dictionaries do not support dot access and must use `d["k"]`). Basic f-strings are specified in 1.2.4.

1.3.6 **Module top-level class definitions `class`, `@abstract`, and in-class `@cell` methods**: Starlark has no `class` construct. Laylark permits defining classes at module top level with the `class` statement (optionally preceded by the parameterless `@abstract` decorator to mark an abstract class), shared by ordinary modules and process modules alike (process interfaces and process implementations are classes; Chapter 18); inside the body of a class inheriting `BaseTech`, methods may also carry `@cell` or `@cell(name="...", check_flatten=...)` to define in-class `@cell` methods. Value semantics and evaluation rules for classes are specified in Chapter 3, Section 3.7:

```ebnf
ClassDef   = ['@' 'abstract' NEWLINE] 'class' IDENT ['(' [Bases] ')'] ':' ClassSuite
Bases      = Test (',' Test)* [',']
ClassSuite = NEWLINE INDENT ClassStmt+ DEDENT
ClassStmt  = DocString NEWLINE                                     # allowed only as the first statement of the class body
           | IDENT [':' TypeExpr] '=' Test NEWLINE                 # class attribute; inside @abstract classes Test may be ABSTRACT (3.7.6)
           | ['@' 'cell' ['(' [Arguments] ')'] NEWLINE] DefStmt    # method or in-class @cell method
           | 'pass' NEWLINE
```

A `class` statement must appear directly at module top level (it must not appear inside a function, `@cell`, `@entry`, `if`, `for`, `while`, or another class body), and a class body may contain only the statements listed above; a class may carry at most one unparenthesized `@abstract` decorator (`@abstract(...)` with parentheses, stacked decorators, or any other class decorator name raises `E1-6`); a class method may carry at most one `@cell` or `@cell(...)` decorator (carrying `@entry`, `@abstract`, or any other method decorator, or stacking decorators, raises `E1-6`). Syntactic parameter constraints depend on the kind of definition as follows (preserving compatibility with existing rules):

1. **Same-name initializer method (`def Cls(self):`, where the method name equals the enclosing class name)**: must not carry `@cell`, and its parameter list must **contain exactly one ordinary parameter without a default value** (conventionally written `self`, though the literal spelling is unrestricted syntactically; zero parameters, more than one parameter, a default value, or `*args`/`**kwargs`/keyword-only parameters all raise `E1-6` during parsing; Chapter 3, 3.7.5);
2. **In-class `@cell` method (a class method carrying `@cell` or `@cell(...)`)**: must not be a same-name initializer method, and **the first parameter in its parameter list must be an ordinary parameter without a default value**, serving as the implicit receiver slot (conventionally named `self`, though the literal spelling `"self"` is not required syntactically; however, like every `@cell`, it must not declare a parameter named `name`, which statically raises `E5-3`; zero ordinary parameters, a default value on the first parameter, or having only `*args`/`**kwargs`/keyword-only parameters without an ordinary first parameter all raise `E1-6` during parsing); parameters after the first parameter are user parameters supplied by the caller;
3. **Ordinary class method (an undecorated non-initializer `def`)**: retains general function parameter syntax without parse-time restrictions on parameter count, first parameter spelling, or default values (for example, `def f(*args):` is syntactically valid; calling a zero-parameter `def f():` through a class so that an implicit receiver is passed raises argument binding error `E3-8` per Chapter 3, 3.4.3, and overriding an ancestor method checks signature compatibility `E3-13` at Step 3 of 3.7.5).

**Phase boundary for omitting `tech=` on top-level vs. in-class `@cell`**: Writing a bare unparenthesized `@cell` or `@entry` at module top level raises **`E18-7`** during syntax validation; parenthesized `@cell(...)` / `@entry(...)` at module top level first validates argument shape when executing the decorator during module loading (positional arguments, unknown keywords, or duplicate keywords raise `E3-8` on `@cell` and `E5-4` on `@entry`), then checks missing or invalid `tech=` (**`E18-7`**) and boolean type of `check_flatten=` (**`E2-2`**) (Chapter 5, 5.2.6, 5.6.2). **Only an in-class `@cell` method inside a class body may be written as bare unparenthesized `@cell` or omit `tech=` as `@cell(name="...", check_flatten=...)`**; positional arguments, keywords other than `name`/`tech`/`check_flatten`, or duplicate keywords in an in-class `@cell(...)` raise `E3-8` during class body execution, explicitly passing `tech=` or defining `@cell` in a class that does not inherit `BaseTech` raises **`E18-7`** during class body execution, and a non-boolean `check_flatten` raises **`E2-2`**.

Violating any of the above class placement or class body syntax rules raises `E1-6`; however, a bare type annotation `x: T` without `= Test` inside a class body raises `E1-5` per 1.3.7, and `load(...)` inside a class body raises import placement error `E4-1` (Chapter 4, 4.3.1).

1.3.7 **Optional dynamic runtime type annotation syntax**: Laylark supports writing optional type annotations on variable assignments (top-level and local), class body attribute assignments, and parameters and return values of `def` definitions (ordinary functions, module top-level `@cell`, class methods, and in-class `@cell` methods; excluding `lambda`), remaining dynamically typed when omitted (runtime checking semantics are specified in Chapter 2, 2.1, 2.4.6 and Chapter 3, 3.1.10, 3.2.5, 3.4.3):

```ebnf
AnnAssign  = IDENT ':' TypeExpr '=' Test NEWLINE
DefStmt    = 'def' IDENT '(' [TypedParams] ')' ['->' TypeExpr] ':' Suite
TypedParam = IDENT [':' TypeExpr] ['=' Test]
           | '*' [IDENT [':' TypeExpr]]
           | '**' IDENT [':' TypeExpr]
TypeExpr   = TypeTerm ('|' TypeTerm)*
TypeTerm   = IDENT '[' TypeSub ']' | TypeAtom
TypeAtom   = 'None' | IDENT ('.' IDENT)*
TypeSub    = '(' ')'                             # only for empty tuple tuple[()]
           | TypeTerm ',' '...'                  # only for homogeneous variadic tuple tuple[T, ...]
           | TypeTerm (',' TypeTerm)* [',']
```

During parsing, the following four constraints are enforced, and any violation raises **`E1-5`** as an out-of-bounds Python syntactic construct with a specific replacement hint (1.4.1):

1. **Type annotation without assignment is forbidden**: Whether at module top level, in a function/cell local block, or inside a `class` body, writing bare `IDENT ':' TypeExpr NEWLINE` (missing `'=' Test`) always raises **`E1-5`**, and the diagnostic must suggest rewriting as `x: T = ABSTRACT` (for an abstract class attribute) or assigning a concrete initial value (such as `x: T | None = None`), eliminating ambiguity between uninitialized variables and abstract attributes;
2. **Type annotations are restricted to single-identifier bindings**: Attaching a type annotation to a subscript, attribute, or unpacking target (such as `a[0]: int = 1`, `C.x: int = 1`, or `(a, b): tuple = t`) always raises **`E1-5`**;
3. **Ellipsis `...` is restricted to `tuple[T, ...]`**: Writing `...` anywhere other than the second subscript slot of `tuple[T, ...]` (including the common Python empty function body `def f(): ...`) always raises **`E1-5`**, suggesting `ABSTRACT` for abstract method bodies (on an `@abstract` class) or `pass` for empty concrete function bodies;
4. **Type subscripts are restricted to bare identifier bases**: Laylark 0.2 provides neither user-defined generic classes nor qualified generic spellings such as `typing.List[...]`; parameterized subscripted types allow only a bare identifier base `IDENT '[' TypeSub ']'` (verified at evaluation time to be one of the four built-in container types of Chapter 2, 2.4.6); attaching a type subscript to a dotted path, `None`, or any non-bare-identifier base (such as `Mod.T[int]` or `Known.T[int]`) directly raises **`E1-5`** during parsing (even inside an unexecuted branch, prior to the static root-name resolution of Chapter 3, 3.1.10).

## 1.4 Out-of-Bounds Constructs and Replacement Hints

1.4.1 **Parse-time rejection and replacement hints**: File marker verification (1.1.2, `E1-1`) takes precedence over out-of-bounds classification on the first statement (if the first non-docstring statement in a file is written directly as `import ...` or a non-`__future__` `from ...`, missing file marker `E1-1` is reported first and may be accompanied by an import replacement hint). Once the file marker check passes, any syntactic construct that exists in Python but is disallowed in Laylark must be rejected immediately by the interpreter during parsing (`E1-5`), must not be deferred until runtime, and must carry a diagnostic message providing a concrete alternative. The out-of-bounds constructs and their mandatory hint directions are specified item by item below:

| Out-of-bounds construct | Mandatory replacement hint direction in diagnostic |
| --- | --- |
| `import ...` or `from ... import ...` other than the 1.1.2 file marker | Explain that built-in language vocabulary (geometry, rounding, unit constants, etc.) requires no import; use `load("./rel.lyk", ...)` for other `.lyk` files in the same mount root and `load("@slot/rel.lyk", ...)` across mount roots |
| `try` / `except` / `finally` / `raise` | Explain that Laylark has no exception-catching mechanism; use conditional branches `if` for precondition checks and `fail(...)` for explicit failure |
| `with` | Explain that Laylark is capability-closed with no I/O or context managers; use ordinary statements or helper functions |
| `global` / `nonlocal` | Explain that functions cannot rebind global or enclosing variables; return a new value or mutate an unfrozen outer mutable container in place |
| `yield` / `yield from` | Explain that generator syntax is not supported; construct and return a `list` |
| `async` / `await` | Explain that evaluation is strictly synchronous and deterministic; use ordinary `def` and `@cell` |
| `del` or list slice assignment `a[i:j] = ...` | Explain that mutable containers should use `.pop()`/`.remove()`/`.clear()`; placed GDS shapes cannot be deleted—adjust upstream statements or use a negative layer `.neg` |
| `assert` keyword statement | Explain that layout checks should call Laylark assertion functions (Chapter 16), and immediate abort should call `fail(...)` |
| `match` / `case`, walrus operator `:=`, binary `@` / `@=` | Suggest rewriting with `if`/`elif`/`else` or standalone assignment statements |
| Bare type annotation `x: T` (without `= Expr`), non-single-identifier type annotation (such as `a[0]: T = 1`, `C.x: T = 1`) | Explain that Laylark forbids annotating a type without assignment; write `x: T = ABSTRACT` for abstract class attributes, assign a concrete initial value (such as `x: T \| None = None`) for ordinary variables or optional attributes, and annotate only single-identifier variable/attribute bindings (1.3.7) |
| Ellipsis `...` outside `tuple[T, ...]` (such as `def f(): ...`) | Suggest writing `ABSTRACT` for abstract method bodies (with `@abstract` on the enclosing class) and `pass` for empty concrete bodies (1.3.7) |

1.4.2 **Static name resolution and shadowing integration for removed built-in names**: Four removed Starlark built-in names (`float`, `dir`, `getattr`, `hasattr`; Chapter 2, 2.7.3; `print` is retained as a standard built-in function writing only to the diagnostic log) are registered in the predeclared block as **removed built-in sentinel entries**, integrating with static name resolution (Chapter 3, 3.1.4) and shadowing rules (3.1.8) in the following unique order:

1. **User bindings of the same name take precedence (normal shadowing permitted)**: If source code explicitly binds one of these names in a local block, enclosing function/comprehension block, or module top-level block (such as `def dir(): ...` or local `float = 1`), static resolution binds to that user definition per 3.1.4/3.1.8 and evaluates normally without triggering `E2-8`;
2. **Unshadowed static reference or call (including unexecuted branches and type annotation positions)**: If any lexical position (including root-name positions in type annotations; Chapter 3, 3.1.10) references or calls any of the four names above without a binding in any visible enclosing user block, static resolution hits the removed built-in sentinel in the predeclared block at that occurrence and **must raise basic error `E2-8` on that name before evaluation begins** (rather than treating the name itself as undefined and reporting `E3-1`), and the diagnostic must suggest an alternative (such as using exact rationals, explicit dictionary keys, or `fail(...)`). **Source-order priority boundary**: This rule that "`E2-8` supersedes `E3-1`" **applies only to classifying that single name occurrence itself** and never elevates a later-appearing removed built-in name globally ahead of an earlier static name error in the source file (after the module-wide 3.1.9 `E3-12` pre-scan and 3.1.7 `E3-3`, static name checks judge names one by one in source appearance order: for example, `def f(x=float, y: Missing = 1): pass` reports `E2-8` on `float` first, whereas the reversed `def f(x=Missing, y: float = 1): pass` reports `E3-1` on `Missing` first).

1.4.3 **Constructs absent from the upstream grammar that raise syntax errors**: The following constructs are neither part of the Starlark `c0af0ea` grammar (Chapter 0, 0.3.1) nor in the 1.4.1 replacement-hint table, and raise `E1-3` during parsing:

- String prefixes not specified by Starlark, such as `u"..."`;
- Chained comparisons, such as `a < b < c` or `a == b != c` (comparison operators are non-associative; chained `is` constructs likewise raise `E1-3`, see 1.3.3);
- Duplicate parameter names within the parameter list of the same `def` or `lambda`, such as `def f(x, x):`.

**Grammar intersection**: Laylark's grammar takes the intersection of the upstream `c0af0ea` grammar and the Python grammar so that `.lyk` files can be parsed by Python tooling. Constructs permitted upstream but disallowed in Python raise `E1-3` during parsing—for example, an unparenthesized `lambda` in a comprehension condition `[x for x in y if lambda: None]` (Chapter 21, 21.2, item 12), and placing a bare symbol item `"SYM"` after an aliased item `alias="SYM"` in a `load(...)` statement (matching Python's call-argument rule that positional items must precede keyword items; Chapter 4, 4.3.1).

## 1.5 Language Version and Compatibility Boundaries

1.5.1 **0.2 is incompatible with 0.1; 0.2 implementations accept only 0.2**: Laylark 0.2 introduces breaking changes to the module system and external assembly model and **is not backward-compatible with Laylark 0.1**. A conforming Laylark 0.2 implementation accepts only `.lyk` source files whose file marker (1.1.2) is `from __future__ import laylark_0_2`, and **does not mix files marked `laylark_0_1` or any other version within the same evaluation**.

1.5.2 **Version rejection and report recording**: Whenever any loaded `.lyk` file (including the entry file and any module loaded across mount roots via `load(...)` or `load_overrides`) declares a language version marker other than `laylark_0_2` (including `laylark_0_1`, `laylark_1_0`, or any other version), a Laylark 0.2 interpreter **must** immediately raise basic error **`E1-1`** during the module loading phase and must never silently downgrade or parse under older version semantics. Both the set of language versions supported by the interpreter (fixed to `["0.2"]` for a Laylark 0.2 implementation) and the language version of each file actually loaded during the evaluation must still be recorded in the evaluation report per Chapter 0, 0.2.2 and Chapter 17, 17.2.2; the effective language version of a module is included in the `@cell` reuse cache key (Chapter 5, 5.4.2).

1.5.3 **Single-version value space**: In Laylark 0.2, all modules successfully loaded in a single evaluation declare `laylark_0_2`, undergo lexical analysis, parsing, and evaluation uniformly under Laylark 0.2 rules, and share a single core and domain value space (there is no cross-minor-version mixed loading between 0.1 and 0.2 or opaque pass-through of older-version values; type checking and `@cell` forbidden-argument checks execute uniformly per Chapter 2, 2.1.7 and Chapter 5, 5.2.2).

## 1.6 Basic Errors in This Chapter

This chapter specifies the following basic errors (uniformly numbered in Chapter 20):

- **E1-1 (Missing, invalid, or unsupported language version in file marker)**: A `.lyk` file lacks the mandatory first statement `from __future__ import laylark_<major>_<minor>` (`from __future__ import laylark_0_2` in Laylark 0.2), has an invalid marker position or format, or declares a language version not supported by the current interpreter (including `laylark_0_1` and `laylark_1_0`) (1.1.2, 1.5.2).
- **E1-2 (Lexical error)**: A source file contains invalid UTF-8 bytes, invalid indentation, invalid numeric literals (including `0b`/`0B` binary prefixes and digits immediately followed by letters such as `6burgle`), invalid string or byte string escapes (including out-of-range or surrogate Unicode code points), or lexical/format violations in basic f-strings themselves (including unsupported features, unmatched braces, and empty `{}`; errors in the expression inside a replacement field raise `E1-3` or `E1-5` under general rules) (1.1.1, 1.2.1, 1.2.2, 1.2.4).
- **E1-3 (Syntax error)**: A syntactic violation of the Laylark grammar, including using reserved keywords as identifiers, any `is`/`is not` construct not matching `x is None` or `x is not None` (such as `a is b`), and the constructs listed in 1.4.3—unspecified string prefixes such as `u"..."`, chained comparisons, duplicate parameter names, and constructs permitted by the upstream grammar but disallowed by Python's grammar (1.2.3, 1.3.3, 1.4.3).
- **E1-4 (Invalid top-level function decorator)**: Using `@cell`/`@entry` on a function outside module top level (except `@cell` on methods of a class inheriting `BaseTech`, 1.3.6), stacking multiple decorators on a top-level `def`, or using a decorator name other than `@cell`/`@entry` (1.3.1; the 0.1 package-declaration placement branch was retired with the removal of `package(...)`).
- **E1-5 (Out-of-bounds Python syntactic construct)**: Detecting during parsing an out-of-bounds construct such as `import`, `from` other than the file marker, `try`/`except`/`finally`/`raise`, `with`, `global`, `nonlocal`, `yield`, `async`/`await`, `del`, slice assignment, `assert` statements, `match`/`case`, `:=`, binary `@`/`@=`, bare type annotations `x: T` without assignment, type annotations on non-single-identifier targets, or ellipsis `...` outside `tuple[T, ...]` (such as `def f(): ...`); the diagnostic must provide a replacement suggestion (1.1.2, 1.3.7, 1.4.1).
- **E1-6 (Invalid class definition placement, class decorator, or class body statement)**: A `class` statement is not at module top level (appearing inside a function, `@cell`, `@entry`, control-flow block, or another class body), a class carries a decorator other than `@abstract`, parenthesized `@abstract(...)`, or stacked class decorators, a class method carries a decorator other than `@cell` or stacked decorators, an in-class `@cell` method lacks a first ordinary receiver parameter without a default value, a class body contains statements outside those listed in 1.3.6, or a same-name initializer method carries `@cell` or does not have a parameter list consisting of exactly one ordinary parameter without a default value (1.3.6; Chapter 3, 3.7.5).
