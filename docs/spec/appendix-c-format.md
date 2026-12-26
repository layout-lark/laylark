# Appendix C Formatting (C.1 Normative, Remainder Informative)

This appendix specifies the normative requirements that any Laylark source file (`.lyk`) formatter must satisfy (Section C.1, normative) and describes a recommended formatting style (Sections C.2–C.5, informative). Formatting is required only to preserve program meaning and to be idempotent byte-for-byte when the same formatter re-formats its own output under the same configuration; quote style, line width, and numeric literal typography are left to the tool or project. Different formatters—or the same formatter under different configurations—may produce different surface layouts. Rules that belong to the language itself, such as source encoding, are specified in Chapter 1 rather than as formatting rules.

## C.1 Requirements on Formatters (Normative)

C.1.1 **Syntactic validity, semantic preservation, and same-configuration idempotence**: Given any syntactically valid `.lyk` source file, a formatter must produce syntactically valid `.lyk` source code satisfying the following three requirements (item 1 clarifies which quantities naturally recompute upon formatting; items 2 and 3 state the formatter's normative obligations):

1. **Boundary for raw byte digests and source locations (no over-claiming)**: Formatting alters raw file bytes (for example, normalizing `x=1` to `x = 1` changes the source MD5 digest recorded in Chapter 17, 17.2.1), and inserting or removing blank lines or line breaks shifts `(line, col)` source coordinates of statements and expressions (thereby updating source-located assertion instance identities in Chapter 16, 16.1.3 and Chapter 17, 17.3.2–17.3.3, diagnostic locations, and derived check-evidence digests in Chapter 17, 17.5.1). All raw source digests, source locations, and derived evidence digests recompute against the formatted file;
2. **Semantic equivalence guarantee**: After updating input digests to the formatted source files and aligning location-carrying fields via the statement-level source location mapping before vs. after formatting (old `(file, line, col)` $\mapsto$ new `(file, line, col)`), evaluating and checking before vs. after formatting on any conforming interpreter and checker must yield identical language semantics: identical GDS geometric and record equivalence results, identical structure names, identical error success/failure outcomes and error codes, and—after source-location alignment—identical assertion check results (identical instance statuses, selection counts, violation geometries, and waiver hits; if an implementation provides informative port checks, port check outcomes are likewise unchanged);
3. **Same-tool, same-configuration idempotence**: Re-formatting a formatter's output a second time with the same formatter and the same configuration must produce output identical byte-for-byte to the first pass. This specification does not require identical output across different formatters or different configurations.

Example:
- **Rewriting numeric literals across the `int` / `num` runtime boundary is strictly forbidden**: Integer literals (such as `1`, `0x10`) have runtime type `int`, whereas literals containing a decimal point or scientific-notation exponent (such as `1.0`, `1.`, `1e0`) have runtime type `num`. A formatter **must never** rewrite `1.0` (or `1.`, `1e0`) to `1`, and **must never** rewrite `1` to `1.0`—doing so changes `type(x)`, triggers or masks `E2-2` type mismatches on `: int`, indexing, or `range`, alters `@cell` cache identities, and changes structure names produced by `arg_hash()` (which distinguishes `1` from `num(1)` under its tagged value encoding)! Only spelling normalizations that stay strictly within the same runtime numeric category while preserving the exact mathematical value (for example, `1.` to `1.0` or `1.20` to `1.2` within `num`; `0x1F` to `0x1f` within `int`) preserve program meaning;
- The trailing comma of a 1-tuple `(w,)` must be preserved: removing the comma turns `(w,)` into parenthesized `(w)`, changing the expression value from a 1-tuple to `w` itself and altering program meaning.

C.1.2 **Rewrites that alter program meaning (normative prohibition boundary)**: Note: This clause enumerates direct consequences of C.1.1 item 2 in Laylark. Statement ordering, container element ordering, and the `int`/`num` runtime numeric category all carry observable semantics in Laylark—including module-top-level ordinary variable rebinding order (Chapter 3, 3.1.7), dictionary key and set element insertion order together with the runtime type of the first representative key (Chapter 2, 2.4.4–2.4.5), sequential active-cell readback (Chapter 9), off-grid error reporting order (Chapter 8), assertion statement execution sequence numbers (Chapter 16, 16.1.3), `arg_hash()` encoding (Chapter 11, 11.1.2), and `print(...)` diagnostic log ordering (Chapter 2, 2.7.1). A formatter **must not** perform any of the following meaning-altering rewrites:

1. **Reordering statements**—including module-top-level `load(...)` statements, top-level assignments, `place(...)` calls, electrical and bounding-box declarations, assertion and waiver statements, and statements inside functions or `@cell` bodies;
2. **Reordering dictionary literal keys or the input element sequence of set constructors `set(...)` / `set[T](...)`** (neither Laylark nor upstream Starlark has `{a, b}` set literals; 2.4.5);
3. **Changing the runtime numeric category of a numeric literal (`int` $\leftrightarrow$ `num`)**—adding or removing a decimal point or exponent so as to convert between integer literals and rational `num` literals is strictly forbidden (for example, `1.0` $\to$ `1`, `1.` $\to$ `1`, `1e3` $\to$ `1000`, and `1` $\to$ `1.0` are all forbidden);
4. **Altering expression structure, container construction forms, exact string/byte contents, or exact numeric values** (such as folding `1 / 3` into an approximate decimal, rewriting typed container constructors or direct literals into semantically distinct forms, altering internal whitespace or length inside string literals, changing evaluation order of calls with side effects or errors, or dropping the comma of a 1-tuple).

Rewriting literal spelling strictly within the same runtime numeric category without changing its exact value (such as `1.20` to `1.2` or `1.` to `1.0` within `num`, or `0x1F` to `0x1f` within `int`), or adjusting whitespace, blank lines, and line breaks outside literal tokens, does not alter program meaning.

## C.2 Encoding, Line Endings, Indentation, and Whitespace (Informative)

This section and Sections C.3–C.5 describe an informative recommended style and do not form part of Laylark 0.2 conformance; quote conventions, line width, and numeric literal typography are chosen by the tool or project. Recommendations below use "should" or "recommended"; statements noting that an edit "alters program meaning" restate direct consequences of C.1.1.

C.2.1 **File encoding, line endings, and trailing whitespace outside literals**: Source file encoding is a language rule specified in Chapter 1, 1.1.1 (valid UTF-8; `\n`, `\r\n`, and `\r` accepted as line breaks; invalid UTF-8 raises `E1-2`), which a formatter cannot alter. Recommended style: UTF-8 without BOM, uniform **LF (`\n`)** line endings, exactly one trailing `\n` at the end of every non-empty file, and no trailing spaces or tabs at the end of code or comment lines **outside string, byte-string, and f-string literal tokens**. Any trailing spaces or internal blank lines inside multiline triple-quoted string or byte-string literals are part of the literal's value; deleting or modifying them changes the literal value and `len(s)`, violating C.1.1.

C.2.2 **Indentation and inline whitespace** (recommended style):

- Use **4 ASCII spaces** per indentation level, never tabs (`\t`);
- Surround binary operators (`+`, `-`, `*`, `/`, `//`, `%`, `**`, `&`, `|`, `^`, `<<`, `>>`, comparison operators, `=`, and augmented assignment operators) with 1 space on each side; leave no space between unary operators (`-x`, `+x`, `~x`) and their operand;
- Leave no spaces around `=` in keyword arguments or parameter default values (e.g., `place(r, layer=M1, x=0, y=0)`, `def f(w=1):`);
- Leave no space before `,` or `:` (in dictionary key-value pairs) and 1 space after (leave no spaces around slice colons such as `xs[1:3]`); leave no spaces immediately inside `( ... )`, `[ ... ]`, or `{ ... }`.

## C.3 Blank Lines and Multiline Wrapping (Informative)

C.3.1 **Top-level blank-line separation and blank-line collapsing outside literals** (recommended style): Place the file marker `from __future__ import laylark_0_2` on the first line after leading comments and any optional module docstring (its placement before all other statements is a language rule; Chapter 1, 1.1.2); separate the top-level `load(...)` block from subsequent top-level code by **2 blank lines**; separate each module-top-level `def`, `@cell`, or `@entry` definition (including its decorator) from preceding and following top-level statements by **2 blank lines**; inside functions and `@cell` bodies, avoid 2 or more consecutive blank lines **outside string, byte-string, and f-string literal tokens** (consecutive blank lines inside multiline triple-quoted literals are literal content whose collapsing would alter program meaning; C.1.1). Adjusting blank-line counts outside literal tokens preserves statement order (C.1.2), with resulting line-number shifts aligned via source mapping under C.1.1.

C.3.2 **Line wrapping and trailing commas** (recommended style): Target line width is chosen by the tool or project—for example, a soft limit of **100 columns** (wrapping inside brackets one argument or element per line with 4-space hanging indentation when exceeded). Trailing comma placement must obey the upstream Starlark grammar (0.3.1, `c0af0ea`):

- **Constructs permitting a trailing comma across multiple lines**: function parameter lists (`DefStmt`, including `*args`/`**kwargs`), call argument lists (`CallSuffix`, including `*args`/`**kwargs`), parenthesized tuples (`(a, b,)`), list literals (`[...]`), and dictionary literals (`{...}`); retaining a trailing comma after the final item when wrapped across multiple lines and omitting redundant trailing commas on single-line constructs is recommended. The comma in a 1-tuple `(x,)` is mandatory tuple syntax and must be preserved in all layouts (C.1.1 example);
- **Constructs where appending a trailing comma is invalid syntax** (violating C.1.1 syntactic validity):
  1. **Unparenthesized multiline tuples** (such as `return 1, \` followed by `2` on the next line): never append a bare trailing comma directly; either leave it without a trailing comma or parenthesize as `return (\n    1,\n    2,\n)` first;
  2. **Comprehensions** (`[x for x in xs]`, `{k: v for ...}`) and **`lambda` parameter lists**: the grammar does not permit trailing commas.

## C.4 Numeric Literal Typography (Informative)

C.4.1 **Recommended spelling of numeric literals**: Numeric literal typography is chosen by the tool or project, subject to the strict rule that **no rewrite may alter either the exact rational value or the runtime numeric category (`int` vs. `num`)** (C.1.1; C.1.2 item 3). One recommended convention:

- **`num` literals (must retain a decimal point or exponent marker to remain `num`)**: write a leading integer digit before decimal points (e.g., `.5` as `0.5`), pad a trailing bare decimal point with one zero (e.g., `1.` **must** become `1.0` and **must never** drop the decimal point to become the `int` literal `1`), strip redundant trailing fractional zeros beyond the first decimal place (e.g., `1.20` as `1.2`, `1.00` as `1.0`), and write scientific-notation exponent markers in lowercase `e` (e.g., `1E-3` as `1e-3`);
- **`int` literals (must never gain `.0` or `e` and become `num`)**: keep decimal integer literals without decimal points or exponents (e.g., `1` stays `1`, never `1.0`); write hexadecimal and octal prefixes in lowercase (`0x`, `0o`); `0b` binary prefixes and digit-separator underscores are invalid lexical forms (Chapter 1, 1.2.2) and must never be introduced;
- Keep exact rational expressions (such as `1 / 3` or `5 * nm`) in their original expression form without constant-folding or decimal approximation.

## C.5 Strings, Byte Strings, and Comments (Informative)

C.5.1 **Quote delimiters, prefixes, and lexical hazard protection**: Quote style is chosen by the tool or project. One recommended style and its safety precondition:

- **Preferred delimiters and safety precondition**: prefer double quotes `"` for ordinary strings and basic f-strings (e.g., `"M1"`, `f"nmos_w{w}"`), switching to single quotes `'` when the body contains `"` and no `'`; prefer `"""` for multiline triple-quoted strings. Regardless of style, **change quote delimiters only when doing so preserves the exact string/byte value and escape sequences without adding or removing backslashes and without violating Chapter 1, 1.2.4 restrictions on matching quotes and backslashes inside f-string `{...}` replacement fields**; otherwise retain the original delimiters and spelling verbatim. Counterexamples where changing delimiters would break validity or alter values (violating C.1.1): the valid raw triple-single-quoted string `r'''a"""b'''` contains `"""` in its body, so switching to `r"""..."""` would terminate prematurely and raw strings cannot be repaired by inserting backslash escapes—`r'''a"""b'''` must remain untouched; similarly, switching `f'v={d["k"]}'` to outer double quotes would create a same-quote collision under 1.2.4 and must remain single-quoted;
- **Prefix spelling**: prefer lowercase single-character or canonical two-character prefix order: `r"..."`, `b"..."`, `rb"..."` (normalizing `br` to `rb`), and `f"..."`, normalizing only the prefix letters while leaving all escape sequences, raw byte contents, and internal whitespace untouched.

C.5.2 **Comment preservation**: Comments do not affect program meaning and are not constrained by C.1; formatters should preserve all comments and their relative attachment to surrounding statements, keeping 1 space after `#` on non-empty comments and 2 spaces before inline trailing comments.

Example: A `.lyk` file formatted according to the recommended style above (using synthetic layer numbers and dimensions; the relative order of `place(...)` and `region(...)` is preserved, and internal trailing spaces, blank lines, and delimiters inside the raw triple-single-quoted string are retained verbatim):

```python
from __future__ import laylark_0_2

M1: Layer = layer(20, 0)
PITCH = 1.0  # synthetic track pitch in um
RAW_NOTE = r'''contains """ and trailing space  

and blank line'''


@cell(name="strip_n{n}", tech=BaseTech)
def STRIP(n: int, width: num = 0.4) -> Structure:
    for i in range(n):
        x0 = i * PITCH
        place(
            box((x0, 0), (x0 + width, 2.0)),
            layer=M1,
            net=f"sig_{i}",
        )
    # Sequential readback occurs after placement; reordering statements would alter readback
    used = region(M1)
    assert_keepout(M1, box((0, 3), (n * PITCH, 4)), scope="outside", name="m1_top_clear")
    if used.area() == 0:
        fail("empty strip")
```
