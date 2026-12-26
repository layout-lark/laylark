# Appendix G SPICE/CDL Netlist Dialect Reading Rules (Normative)

This appendix is normative and specifies how netlist adapters for the dialect names `"spice"` and `"cdl"` read netlists: supported lexical constructs, statements, and reading rules. The clauses specify observable reading outcomes (for example, whether a parameter on a continuation line takes effect, or under which dialect the next line is read upon returning from an included file) rather than parsing steps; parsing methods are left to the implementation. Laylark-side query interfaces, on-demand parameter evaluation, exact arithmetic evaluation, unit conversion, dialect declaration, and entry netlist declaration are specified in [Chapter 14](14-netlist.md); this appendix states only dialect-specific rules without repeating the rules of Chapter 14.

All error conditions required by this appendix are adapter diagnostics (G.11): their identifiers, concrete error codes, and meanings are implementation-defined ([Chapter 20](20-errors.md), 20.2.1, item 4); when triggered during the evaluation and generation phases, they must halt evaluation without outputting GDS, whereas when a deferred adapter diagnostic determinable only upon reading a value (G.11.1, items 7 and 8) is triggered lazily during the assertion checking phase by `assert_param_match`, the original adapter diagnostic identifier and the already generated valid GDS must be preserved per Chapter 14 (14.3.5, 14.4.1) and G.11.1, aborting only the affected check top. Conditions for which Chapter 14 specifies a language error code (path and configuration `E14-1`, member access `E14-5`, value evaluation failure `E14-6`, undeclared dialect divergence `E14-7`) must report that language error code even when occurring while reading this dialect (Chapter 14, 14.3.5).

## G.1 Scope and Dialect Names

G.1.1 **Dialect names**: `"spice"` denotes the SPICE dialect specified in this appendix; `"cdl"` denotes the CDL dialect, which follows the rules of `"spice"` together with the clauses explicitly marked "`"cdl"` only" in this appendix (`*.` meta-directives, `/` delimiters, `$` parameter prefixes, the `par` multiplier key, and name case sensitivity). How an entry declares a dialect and how netlists are read when the declaration is omitted are specified in Chapter 14 (14.1.4).

G.1.2 **`"spice"` specifies only variant-consistent constructs**: `"spice"` specifies constructs across which common SPICE variants (such as HSPICE-, ngspice-, and Xyce-style simulators) read identical results. For constructs where variants yield divergent results (see G.5.3 for parameter scoping and shadowing precedence), the `"spice"` adapter must report an error rather than choosing one variant; when reading according to a specific variant is required, an implementation-defined dialect name must be used (Chapter 14, 14.1.4). `"spice"` is not a default dialect when dialect declaration is omitted.

G.1.3 **Structural subset and skipped statements**: The adapter reads only structural statements that determine circuit hierarchy, connectivity, and device geometric parameters (G.4.1). The following simulation analysis, measurement, control, and output statements are non-structural content and are skipped by the adapter without interrupting reading: `.tran`, `.ac`, `.dc`, `.op`, `.noise`, `.tf`, `.pz`, `.meas`, `.measure`, `.save`, `.probe`, `.print`, `.plot`, `.ic`, `.nodeset`, `.temp`, `.alter`, `.control` ... `.endc` blocks, and `.end`. `.model` registers only the model name and type (G.7.2) without evaluating the model body; `.option` reads only `scale` (G.7.4) and skips all other options.

## G.2 Lexical Structure

G.2.1 **Encoding and lines**: Physical lines are decoded and numbered per Chapter 14 (14.3.2). Line numbers in diagnostics are physical line numbers; a logical statement spanning continuation lines reports the line number of its first physical line.

G.2.2 **Case sensitivity**:
- **`"spice"`**: Case-insensitive. Subcircuit names, instance names, device names, parameter names, model names, net names, section names, and keywords are uniformly folded to lowercase; these names in views (collection keys, `.ports`, `.port_nets`, `.globals`, `.model`, `.subckt`) all appear in their lowercase-folded form. When Laylark source queries by name, the lookup key is folded in the same manner before lookup, so `sub.devices["M1"]` and `sub.devices["m1"]` retrieve the same device (Chapter 14, 14.2.2).
- **`"cdl"` only**: Keywords (`.SUBCKT`, `.ENDS`, `.PARAM`, `.GLOBAL`, `.INCLUDE`, `.LIB`, etc.), numeric scale factors, and parameter names are case-insensitive, with parameter names folded to lowercase; subcircuit names, instance names, device names, model names, net names, and section names are case-sensitive, preserve their original spelling, and match exactly when queried by name; if the master name on an `X` line matches no definition exactly, yet matches a subcircuit or model definition when case is ignored, the adapter must report an error (G.11) rather than reading it as a black box. Parameters on the same instance line differing only in case (such as `w=1u W=2u`) are duplicate same-name parameters and are handled per G.5.2, item 3.

G.2.3 **Title line**: If the first line of the top-level main netlist file does not begin with `.` or `*` and is not a valid device line or statement, it is treated as a title line per SPICE convention and ignored. Included files and `"cdl"` files have no title line.

G.2.4 **Comments**:
- A physical line beginning with `*` after stripping leading whitespace is a full-line comment; in `"cdl"` only, meta-directives beginning with `*.` (G.4.1, item 5) are not comments.
- On other physical lines, `;` outside quotes (`'...'`, `"..."`) and braces (`{...}`) through the end of the physical line is a comment; `$` preceded by whitespace through the end of the physical line is also a comment, except in `"cdl"` only where `$` forms a parameter prefix (such as `$W=`, `$L=`, `$SUB=`, G.4.2).
- Comments are stripped per physical line prior to continuation-line joining (G.2.5). Consequently, parameters on continuation lines following a commented line take effect as usual: `.param x=1 ; note` followed by `+ y=2` on the next line defines both parameters `x` and `y`. `;` and `$` inside quotes are ordinary characters.

G.2.5 **Continuation lines**: A physical line beginning with `+` after stripping leading whitespace is a continuation line; after removing `+`, it is appended to the end of the preceding logical statement separated by a single space. Blank lines and full-line comments between continuation lines are skipped; a `+` line containing only whitespace is valid. If the first non-blank, non-comment physical line in a file is a continuation line, an error must be reported (G.11).

G.2.6 **Dialect switching**: A `simulator lang=spectre` line causes the current file to be read according to [Appendix H](appendix-h-spectre.md) starting from the next physical line until a `simulator lang=spice` line or end of file; `simulator lang=spice` causes subsequent lines to be read as `"spice"` (including inside a `"cdl"` file). Switching applies solely to the containing file: upon returning from an included file, the caller file restores the dialect active prior to the inclusion (Appendix H, H.2.5).

G.2.7 **Tokenization**: Statements are split on whitespace outside parentheses, braces, and quotes. Parameters are written as `key=value`, with optional whitespace on either side of `=`; an unquoted value may contain whitespace, and outside parentheses, braces, and quotes, the next parameter begins after whitespace where an identifier, optional whitespace, and `=` immediately follow. For example, `M1 d g s b nch l = 2u w = 3u` reads two parameters `l=2u` and `w=3u`, and `r = a + b l=1u` reads `r` with value `a + b` together with `l=1u`.

## G.3 Numbers and Suffixes

G.3.1 **Literals**: Numeric literals are interpreted directly from their decimal source text as exact rational numbers without floating-point intermediate conversion (Chapter 14, 14.4.2). The grammar is `[+-]? (DIGITS ('.' DIGITS?)? | '.' DIGITS) ([eE] [+-]? DIGITS)? SCALE? SUFFIX?`. The exponent is applied prior to the scale factor; for example, `2.5e-3k == (25/10000) * 1000 == 5/2`; digits must follow `e` or `E`, so `1e` must report an error (G.11).

G.3.2 **Scale factors**: Scale factors are case-insensitive and recognized by longest match:

| Scale Factor | Exact Value |
| --- | --- |
| `t` | $10^{12}$ |
| `g` | $10^9$ |
| `meg` | $10^6$ |
| `k` | $10^3$ |
| `mil` | $254 / 10^7$ (i.e. $25.4 \times 10^{-6}$) |
| `m` | $1 / 10^3$ ($10^6$ after `*.MEGA` in `"cdl"` only, G.3.4) |
| `u` | $1 / 10^6$ |
| `n` | $1 / 10^9$ |
| `p` | $1 / 10^{12}$ |
| `f` | $1 / 10^{15}$ |
| `a` | $1 / 10^{18}$ |

G.3.3 **Unit suffixes**: Remaining letters immediately following the digits (and optional scale factor) are treated as unit annotations per SPICE convention and do not change the numeric value; for example, `1kohm == 1000`, `1pF == 1/10^12`, and `10v == 10`. Because scale factors are recognized first by longest match, both `1F` and `1f` evaluate to $1/10^{15}$, both `1M` and `1mohm` evaluate to $1/10^3$, whereas `1meg` evaluates to $10^6$; `1mega` is read as scale factor `meg` plus suffix `a`, evaluating to $10^6$. Laylark defines no separate unit allowlist for netlist numbers in this dialect.

G.3.4 **`*.MEGA` (`"cdl"` only)**: On physical lines following `*.MEGA` within the same file, the scale factor `m` (regardless of case) denotes $10^6$. This directive applies solely to the containing file: an included file does not inherit the caller's `*.MEGA`, and upon returning from an included file the caller restores its own state. For example, if an included file writes `*.MEGA` followed by `.PARAM inside=1M` and the caller writes `.PARAM outside=1M` after the inclusion, `inside` is $10^6$ while `outside` is $1/10^3$.

G.3.5 **Examples**: `1M == 1m == 1/1000`, `1MeG == 1000000`, `1mil == 254/10000000`, `2.5e-3k == 5/2`, `1pF == 1/10^12`, `1kOhm == 1000`, `1F == 1/10^15`; in `"cdl"` only after `*.MEGA`, `1M == 1000000`; `1e` reports an error.

## G.4 Statements

G.4.1 **Supported structural statements**: Parameter syntax follows G.2.7 (whitespace is permitted around `=`, such as `w = 2u`).
1. **Subcircuit definition**: `.subckt <name> <port1> ... [/] [k1=v1 ...]` through `.ends [<name>]`. Ports are ordered as written, with bus ports expanded per G.9.1; `k=v` entries in the header are formal parameters with default values; Only `"cdl"` permits `/` to separate the port list from the parameter list. Local `.param` statements may appear inside a subcircuit body. If the name supplied on `.ends` differs from the currently open subcircuit, or if any subcircuit remains unclosed at end of file, an error must be reported.
2. **Parameters**: `.param k1=v1 k2=v2 ...`, permitted at top level or inside a subcircuit body; values may be wrapped in single quotes, double quotes, or braces as expressions (G.5.4).
3. **Global nets**: `.global n1 n2 ...`; `"cdl"` only additionally supports `*.GLOBAL n1 n2 ...` (G.10).
4. **Includes and model libraries**: `.include "<path>"` (single-quoted, double-quoted, or whitespace-free bare path); `.lib "<path>" <section>`; library file sections `.lib <section>` ... `.endl [<section>]` (G.6).
5. **Scale and CDL meta-directives**: `.option scale=<value>` (G.7.4); `"cdl"` only: `*.SCALE METER`, `*.SCALE MICRON` (G.7.4), `*.MEGA` (G.3.4), `*.BUSDELIMITER <open><close>` (G.9.1), and `*.PININFO <port>:<dir> ...` (records port direction only, without altering port order or entering any view).
6. **Model declaration**: `.model <name> <type> ...`, registering only the model name and type (G.7.2).
7. **Device lines and instance lines**: Native device lines are specified in G.7.1, and `X` lines in G.4.2.

G.4.2 **`X` lines**: `X<name> <node1> ... <nodek> [/] <master> [k=v ...]`. Only `"cdl"` permits `/` to separate the node list from the master name, and strips the leading `$` from parameter prefixes `$W=`, `$L=`, and `$SUB=` so they are read as `w`, `l`, and `sub`. The master name is classified per Chapter 14 (14.3.3): if a visible subcircuit definition exists (which may appear textually after the instance), it is a subcircuit instance whose ports bind per G.9.3; if a visible `.model` declaration exists, it is a leaf device whose kind follows G.7.2; if neither exists, it is a black-box leaf device, without reporting an error merely because its model file was not expanded (common in open-source PDKs that wrap MOS transistors, resistors, and capacitors as `XM*`, `XR*`, and `XC*` calls).

G.4.3 **Device lines and instance lines outside subcircuits**: Device lines and `X` lines written outside all subcircuit definitions do not enter any view (in 0.2, views can only be retrieved via `nl.subckts[...]`, Chapter 14, 14.2.2). The adapter validates their statement syntax without checking port widths or master names.

G.4.4 **Rejected statements**: The following constructs must report an error (G.11), because skipping them could alter circuit structure or parameter values: dot statements listed in neither G.1.3 nor G.4.1 (such as `.if` and `.func`); device lines inside a subcircuit body whose leading letter is not `M`, `R`, `C`, `D`, `Q`, `L`, or `X` (such as independent sources `V`, `I` and controlled sources). Independent source lines (leading letter `V` or `I`) outside subcircuits are simulation stimuli and are skipped; lines outside subcircuits beginning with any other letter that belong to neither G.4.1 nor G.2.6 must report an error.

G.4.5 **Structural constraints**: Within the same logical netlist (excluding unselected sections, G.6), duplicate subcircuit definitions with the same name are prohibited; within the same subcircuit body, duplicate device or instance names are prohibited, and expanded array element names as well as array base names must not collide with any other device or instance name (G.9.2; Chapter 14, 14.2.2). Violations must report an error (G.11).

## G.5 Parameter Scope, Precedence, and Evaluation

G.5.1 **Parameter sources**: Top-level `.param`; formal parameter defaults in a subcircuit header; local `.param` inside a subcircuit body; and `k=expr` on instance lines (`X` lines and device lines). Which keys appear in a view's `.params` is specified in Chapter 14 (14.2.1).

G.5.2 **Variant-consistent rules**:
1. `k=expr` on an instance line is evaluated in the caller's scope (formal and local parameters of the subcircuit containing the instance line, together with top-level parameters), and overrides same-name formal defaults and local parameters in the called subcircuit.
2. All remaining formal defaults and local parameters of the called subcircuit are evaluated in the called subcircuit's own scope (that subcircuit's formal and local parameters together with top-level parameters), without reading the caller's local parameters; a local `.param` overrides a header formal default of the same name.
3. When a parameter is redeclared at top level with the same name, the later declaration wins; when duplicate same-name parameters appear on the same instance line or in the same `.param` statement (including names colliding after `"cdl"` case folding, such as `w=1u W=2u`), the later assignment wins. Parameters written on an instance line that are undeclared by the called subcircuit are retained as parameters of that instance and appear in its `.params`.
4. A parameter may reference another parameter written after it (such as `.subckt unit d g s b wide='2*w' w=1u`), so lexical order among distinct parameters does not affect the result; cyclic dependencies report `E14-6` when read (Chapter 14, 14.4.1).
5. A name absent from both the current subcircuit scope and the top-level scope is an undefined name and reports `E14-6` when read; if the caller defines that name, the diagnostic must note that `"spice"` does not search caller scopes (G.5.3).

G.5.3 **Errors on variant divergence**: Common SPICE variants may evaluate to different values in the following situations; the `"spice"` and `"cdl"` adapters must report an error (G.11) whenever such a value is read or depended upon, rather than picking one variant:
1. A name's binding in the current subcircuit originates from a formal parameter default or a local `.param` (not explicitly passed on the instance line), while a higher level along the instance path — a formal or local parameter of any caller subcircuit, or a top-level parameter — also defines a parameter of the same name. Some variants give precedence to the local binding, whereas others (such as HSPICE-style reading with hierarchical parameter options) give precedence to the higher-level parameter.
2. The situation in G.5.2, item 5: some variants (such as HSPICE-style simulators) search caller scopes for names undefined in the current subcircuit, whereas others (such as Xyce-style simulators) do not. `"spice"` does not search caller scopes and reports `E14-6` as an undefined name.
When reading according to a specific variant is required, an implementation-defined dialect name must be used (Chapter 14, 14.1.4).

G.5.4 **Expressions**: A parameter value may be a literal, a name, or an expression; expressions may be wrapped in single quotes `'...'`, braces `{...}`, or double quotes `"..."`, and expressions without whitespace may also be written unquoted (expressions containing whitespace are tokenized per G.2.7). Arithmetic is performed over exact rational numbers (Chapter 14, 14.4.2); in conditions, non-zero is truthy and `0` is falsy. Operators ordered from highest to lowest precedence are:

| Precedence | Operators | Associativity | Semantics |
| --- | --- | --- | --- |
| 1 (highest) | `(expr)`, `f(...)` | — | Grouping and function calls |
| 2 | `**`, `^` | Right | Exact integer exponentiation; higher precedence than unary minus, so `-2^2 == -4`, `(-2)^2 == 4`, and `2^3^2 == 512`; `0^0 == 1`; raising `0` to a negative integer power reports `E14-6`; a non-integer exponent requires a positive base, takes the mathematical value $x^y$ subject to the exactness rules of G.5.5, and reports `E14-6` if the base is non-positive |
| 3 | Unary `+`, `-`, `!` | Right | Unary plus, unary minus, and logical NOT (`!0 == 1`, non-zero yields `0`) |
| 4 | `*`, `/` | Left | Exact multiplication and true division (division by zero reports `E14-6`) |
| 5 | `+`, `-` | Left | Exact addition and subtraction |
| 6 | `<`, `<=`, `>`, `>=` | Left | Relational comparisons, yielding `1` if true and `0` if false |
| 7 | `==`, `!=` | Left | Equality comparisons, yielding `1` if true and `0` if false |
| 8 | `&&` | Left | Short-circuit logical AND: yields `0` when the left operand is `0` without evaluating the right operand or reading its dependencies (`0 && (1/0)` yields `0`) |
| 9 | `\|\|` | Left | Short-circuit logical OR: yields `1` when the left operand is non-zero without evaluating the right operand (`1 \|\| (1/0)` yields `1`) |
| 10 (lowest) | `cond ? a : b` | Right | Evaluates only the selected branch; division by zero, cycles, or statistical functions in the unselected branch do not report an error (`1 ? 2 : 1/0` yields `2`) |

G.5.5 **Built-in functions**: Function names are case-insensitive.
- `abs(x)`, `min(a, b, ...)`, `max(a, b, ...)`, `int(x)` (truncation toward zero), `floor(x)`, `ceil(x)`, `sgn(x)` (returning `-1`, `0`, or `1`): always return an exact rational number.
- `sqrt(x)`, `pwr(x, y)` and `pow(x, y)` ($x^y$, domain restricted per the next bullet), `exp(x)`, `ln(x)` and `log(x)` (natural logarithm), `log10(x)`, `sin(x)`, `cos(x)`, `tan(x)`, `atan(x)`: have a well-defined mathematical value; when the mathematical result is rational, the exact value is returned (such as `sqrt(9/4) == 3/2`, `pwr(4, 1/2) == 2`, `exp(0) == 1`), and otherwise Chapter 14 (14.4.2) applies (conservative mode reports `E14-6`, while lenient mode may round per configuration); arguments outside the mathematical domain (such as square root of a negative number) report `E14-6`.
- `pow` and `pwr` are restricted to their variant-consistent domains (G.1.2): some common variants truncate the fractional part of `y` in `pow` while others compute real exponentiation, so `pow(x, y)` reports `E14-6` when `y` is not an integer; variants differ on the sign convention of `pwr` for negative bases, so `pwr(x, y)` reports `E14-6` when `x < 0`.
- Statistical functions `agauss`, `gauss`, `aunif`, `unif`: have no deterministic value and are handled per Chapter 14 (14.4.3).
- Any other function (including simulator-proprietary functions): reports `E14-6` when read, without affecting reading of other parameters when unread.

## G.6 Model Libraries and Section Selection

G.6.1 **Plain include**: `.include "<path>"` accepts only files containing no named sections, expanding the entire file in place in sequence. If the target file contains any named section (`.lib <section>` ... `.endl`), an error must be reported even if statements also exist outside sections.

G.6.2 **Explicit section selection**: `.lib "<path>" <section>` must specify a section name; omitting the section name reports an error. Only statements inside the `.lib <section>` ... `.endl [<section>]` block of the target file are expanded; neither other sections nor statements outside sections in the same file are expanded, parameters and subcircuits inside them are invisible, and same-name subcircuits inside unselected sections do not participate in duplicate-name checks (G.4.5). Inside a section, further files or sections may be included via `.include` or `.lib`. Case sensitivity of section names follows G.2.2.

G.6.3 **Section selection errors**: An error must be reported (G.11) if the selected section does not exist in the target file, if the same library file defines duplicate sections with the same name, if a `.lib` block is unclosed or the section name on `.endl` mismatches the open block, or if an inclusion cycle is formed over `(canonical_path, section_or_none)`. Missing included files, path escapes, or duplicate hits across multiple search roots fall under the path rules of Chapter 14 (14.6.1) and report `E14-1`.

G.6.4 **Entry `section` key**: When the main netlist file contains named sections, the entry netlist configuration must select one section via `"section"` (Chapter 14, 14.6.1), with the same effect as G.6.2; omitting `"section"` reports an error. Supplying `"section"` when the main netlist file contains no named sections also reports an error.

G.6.5 **Example**: Suppose `mixed.lib` contains `.param base=1` outside sections together with a named section `.lib TT` / `.param corner=2` / `.endl TT`. Writing `.include "mixed.lib"` in the main file reports an error; writing `.lib "mixed.lib" TT` expands only `corner=2`, so `nl.params["corner"]` is `2` and `nl.params.get("base")` is `None`; writing `.lib "mixed.lib"` or `.lib "mixed.lib" SS` (absent section) reports an error.

## G.7 Device Kinds, Terminal Roles, and Known Geometric Parameters

G.7.1 **Native device lines**: Identified by their leading letter, with nodes ordered in the positional sequence below (the order of `.port_nets`):

| Line Format | `.device_kind` | Description |
| --- | --- | --- |
| `M<name> <d> <g> <s> <b> <model> [k=v ...]` | `"mos"` | Four-terminal MOS transistor |
| `R<name> <n1> <n2> [<n3>] <value-or-model> [k=v ...]` | `"res"` | Two- or three-terminal resistor; when the third or fourth positional token parses as a number or expression without a separate model name, it is read as parameter `r` |
| `C<name> <n1> <n2> [<n3>] <value-or-model> [k=v ...]` | `"cap"` | Two- or three-terminal capacitor; a positional value is read as parameter `c` |
| `D<name> <anode> <cathode> <model> [k=v ...]` | `"diode"` | Diode |
| `Q<name> <c> <b> <e> [<s>] <model> [k=v ...]` | `"bjt"` | Three- or four-terminal bipolar junction transistor |
| `L<name> <n1> <n2> <value-or-model> [k=v ...]` | `"ind"` | Inductor; a positional value is read as parameter `l` |

`.model` takes the model name on the line, or `None` when no model name is present. Positional values on capacitors and inductors bind to parameter names `c` and `l` respectively.

G.7.2 **Instances classified by model declaration**: When the master name on an `X` line is a visible `.model` name (while `X` lines in common SPICE variants reference only subcircuits, this rule is retained for CDL and PDK conventions), that instance is a leaf device whose kind is determined by the model type (case-insensitively): `nmos`, `pmos`, and types beginning with `bsim` map to `"mos"`; `r` and `res` map to `"res"`; `c` and `cap` map to `"cap"`; `d` and `diode` map to `"diode"`; `npn` and `pnp` map to `"bjt"`; `l` and `ind` map to `"ind"`; all other types map to `"other"`. The adapter never infers device kind from parameter names (such as presence of `w`) or port count. An `X` instance having neither a subcircuit definition nor a `.model` declaration is a black box (Chapter 14, 14.3.3).

G.7.3 **Terminal roles**: When a `"mos"` leaf device has exactly four nodes, `.terminals` is `{"d": ..., "g": ..., "s": ..., "b": ...}` corresponding to the positions in G.7.1; in all other cases (other device kinds, MOS devices without four nodes, or black boxes), `.terminals` is `None` and connections are read positionally via `.port_nets`.

G.7.4 **Effective scale**: Known geometric parameters (G.7.5) of native devices and model-classified leaf devices are written in meters and square meters per SPICE convention. `.option scale=<S>` multiplies the written values of those parameters by $S$ to obtain meters (and multiplies areas by $S^2$ to obtain square meters); in `"cdl"` only, `*.SCALE MICRON` is equivalent to $S = 1/10^6$ and `*.SCALE METER` is equivalent to $S = 1$; when undeclared, $S = 1$. The scale factor applies solely to known geometric parameters, never to `nf`, multiplier keys, or other parameters, and never to parameters of subcircuit instances or black-box instances. Specifying two different scale values within the same logical netlist must report an error.

G.7.5 **Known geometric parameters and unit conversion**: When exposing the parameters below to Laylark per Chapter 14 (14.5.1), the adapter converts them once, converting lengths to μm (multiplying by $S \cdot 10^6$) and areas to μm² (multiplying by $S^2 \cdot 10^{12}$):

| `.device_kind` | Length | Area |
| --- | --- | --- |
| `"mos"` | `w`, `l`, `ps`, `pd` | `as`, `ad` |
| `"res"` | `w`, `l` | — |
| `"cap"` | `w`, `l` | — |
| `"diode"`, `"bjt"`, `"ind"`, `"other"` | — | — |

Parameters outside this table (including `nf`, multiplier keys, and the unitless `area` factor of diodes and bipolar transistors) retain their evaluated numeric values. All numeric parameters exposed to Laylark through `.params` uniformly have runtime type `"num"` (exact rational, without guessing discrete vs. continuous from parameter names and without implicitly demoting values with denominator 1 to `int`; by virtue of cross-type mathematical equality `1 == 1.0` in [Chapter 2](02-values.md), 2.5.3, comparisons such as `params["w"] == 2` and `params["nf"] == 2` below still hold directly), whereas the discrete parallel multiplicity `.count` has type `"int"` and array indices `.indices` have type `tuple[int, ...]` (Chapter 14, 14.2.2–14.2.3). Example: `M0 d g s b nch w=2u l=0.5u as=1p` exposes `w` as `2`, `l` as `1/2`, and `as` as `1`; under `.option scale=1u` or `"cdl"` `*.SCALE MICRON`, `M0 d g s b nch w=2 l=0.5` likewise exposes `2` and `1/2`.

## G.8 Multiplier Keys and `.count`

G.8.1 **Multiplier keys**: The multiplier keys for `"spice"` are `m`, `mult`, and `multi`; `"cdl"` additionally includes `par`. Multiplier keys written on an instance line appear under their original names in `.params` as ordinary parameters holding their own evaluated source values (Chapter 14, 14.2.3).

G.8.2 **`.count`**: The `.count` of a subcircuit instance or leaf device is the product of the factors across all multiplier keys. For a given key, its factor is the value written on the instance line, or if absent on the instance line while the called subcircuit declares a parameter of the same name, the value of that subcircuit parameter (G.8.3); when no multiplier factor is present at all, `.count` takes the dialect default `1`, and `"m"` does not appear in `.params`. Every multiplier factor must be a positive integer; if reading `.count` encounters a factor that is not a positive integer, an error must be reported (G.11), whereas if a factor's value cannot be determined (for example, referencing an undefined name), `E14-6` is reported. Example: in `X1 a b unit m=2 mult=3`, `params["m"] == 2`, `params["mult"] == 3`, and `count == 6`; in `M1 d g s b nch w=1u`, `count == 1` and `"m" not in params`.

G.8.3 **Subcircuit-declared multiplier parameters**: When a subcircuit declares a parameter named after a multiplier key in its header or local `.param` (such as `.subckt unit d g s b m=2`), that parameter is evaluated as an ordinary parameter (taking the value passed on the instance line, or its default otherwise, G.5.2), its value contributes as that key's factor in `.count`, and it simultaneously appears as an ordinary parameter in `.params`.

G.8.4 **Independence from `nf`**: `nf` is an ordinary parameter and neither affects nor is affected by multiplier keys; the adapter never multiplies or divides `w` by `nf` or `.count` (Chapter 14, 14.5.1).

## G.9 Buses and Arrays

G.9.1 **Bus notation**: `net<a:b>` and `net<a:b:step>` expand from `a` to `b` into scalar nets `net<a>`, `net<a+step>`, ... (ascending when `a <= b`, descending when `a > b`), where `a` and `b` are non-negative integers and `step` is a positive integer (default `1`); `"cdl"` only may switch to another paired delimiter via `*.BUSDELIMITER` (such as `net[a:b]`), defaulting to `<>`. Commas may concatenate multiple scalar nets or buses into a single argument token, such as `in<0:1>,clk` expanding to `("in<0>", "in<1>", "clk")`. Invalid bounds or step values must report an error.

G.9.2 **Arrayed instances**: An instance name may carry a range suffix `<a:b>` or `<a:b:step>` (such as `Xbuf<3:0>` or `M<1:0>`), expanding in the order of G.9.1 into the index sequence $[i_0, i_1, \dots, i_{N-1}]$ with element names `<base><i_k>`. An array declaration occupies a single key (the base name) in its enclosing collection, whose value is an `IteratedInstanceView` (Chapter 14, 14.2.2, 14.2.3).

G.9.3 **Port binding**: An instance (scalar or arrayed) binds ports through the steps below, producing per-element bindings that determine both port connections of subcircuit instances and `.port_nets` of leaf devices:
1. **Expand formal ports**: Expand the $K$ port items in the called subcircuit header in order; a scalar port has width $m_c = 1$, a bus port such as `d<1:0>` has width $m_c = 2$, and the total formal width is $M = \sum_c m_c$.
2. **Expand actual arguments**: Expand each whitespace-delimited argument in the node section of the instance line (scalar, bus, or comma concatenation) into a scalar net sequence $A_j$ of width $w_j$.
3. **Scalar instance** ($N = 1$): Flatten all actual argument sequences in order into a single sequence of length $\sum_j w_j$; this total length must equal $M$, binding positionally to the $M$ scalar formal ports.
4. **Arrayed instance** ($N \ge 1$): The number of actual arguments must equal the number of formal port items $K$. For column $c$: if $w_c = m_c$, those $m_c$ nets are broadcast to all $N$ elements (shared); if $w_c = N \cdot m_c$, the sequence is sliced in declaration order so that element $k$ ($0 \le k < N$, ordered by $i_0, i_1, \dots$) receives $A_c[k \cdot m_c : (k+1) \cdot m_c]$; any other width reports an error without cyclic wrap-around. Each element is then bound one-to-one against the $M$ scalar ports and shares the parameters on the instance line.
5. **Leaf-device array** (no subcircuit definition): Every column is treated as $m_c = 1$, requiring $w_c \in \{1, N\}$.
Violating any width requirement above must report an error (G.11).

G.9.4 **Examples**: Suppose `.subckt buf in out vdd vss` ($K = M = 4$).
- `Xbuf<3:0> in<3:0> out<3:0> vdd vss buf`: `Xbuf<3>` connects to `(in<3>, out<3>, vdd, vss)`, ..., and `Xbuf<0>` connects to `(in<0>, out<0>, vdd, vss)`; it is not rejected prior to distribution on account of $4+4+1+1 \ne 4$.
- `Xbuf<0:6:2> in<0:6:2> out<0:3> vdd vss buf` (indices `0, 2, 4, 6`): the element with index `2` (the $k = 1$ element) connects to `(in<2>, out<1>, vdd, vss)`.
- Suppose `.subckt mux d<1:0> sel out` ($M = 4$): `X1 a,b s y mux` is valid, binding `d<1>=a`, `d<0>=b`, `sel=s`, and `out=y`.
- `Xbuf<3:0> in<1:0> out<3:0> vdd vss buf`: column 0 has width $2 \notin \{1, 4\}$, reporting an error.

## G.10 Global Nets

G.10.1 **Declaration**: `.global n1 n2 ...`, plus `*.GLOBAL n1 n2 ...` in `"cdl"` only. Node `0` is ground and is always a global net. Global nets connect by name across hierarchy levels without passing through ports and are listed in `.globals` on views (Chapter 14, 14.2.4).

G.10.2 **Name collision between port and global net**: When a subcircuit port has the same name as a global net, it is treated as a port inside that subcircuit and connects to the net supplied at that port position on the instance line rather than to the global net; the adapter should emit a non-blocking diagnostic hint without halting evaluation.

## G.11 Mandatory Error Conditions

G.11.1 **Adapter diagnostics**: All error conditions listed below required by this appendix are adapter diagnostics whose identifiers and error codes are implementation-defined (Chapter 20, 20.2.1, item 4; Chapter 14, 14.3.5). When triggered during the evaluation and generation phases, an implementation must reject the input, halt evaluation, and produce no GDS output, reporting the netlist file and physical line number together with the instance path and parameter name when applicable. Conditions determinable when reading begins (lexical, statement, include, and structural errors) disqualify the file from being read under this dialect (Chapter 14, 14.1.4); conditions determinable only when reading a specific value (items 7 and 8) report an error when that value is read or depended upon (if items 7 or 8 are unread during evaluation/generation and triggered for the first time during assertion checking — including offline checking — by `assert_param_match`, then per Chapter 14, 14.3.5, 14.4.1 and [Chapter 17](17-reports.md), 17.3.1, item 3, the original adapter diagnostic identifier and already generated valid GDS must be preserved, aborting only the affected check top with process exit code `1`).
1. **Lexical**: Invalid UTF-8 (Chapter 14, 14.3.2); first non-blank, non-comment physical line of a file is a continuation line (G.2.5); missing digits in exponent (such as `1e`, G.3.1); unclosed quote or brace.
2. **Statements**: Unclosed `.subckt` or mismatched `.ends` name; malformed structural statement; rejected statement (G.4.4); `"cdl"` only: master name on an `X` line matches a definition only when case is ignored (G.2.2).
3. **Includes and section selection**: `.include` targeting a file with named sections; `.lib` omitting section name; selected section absent; duplicate section definition of the same name in the same library file; unclosed `.lib` block or mismatched `.endl` section name; inclusion cycle; entry `section` key inconsistent with main netlist file (G.6).
4. **Duplicate names**: Duplicate subcircuit definitions with the same name in the same logical netlist; duplicate device or instance names in the same subcircuit body, including collisions after array expansion or with an array base name (G.4.5).
5. **Bus and port widths**: Invalid endpoints or step in bus or array range; total actual argument width unequal to total formal port width on a scalar instance; actual argument count unequal to formal port item count or disallowed column width on an arrayed instance (G.9).
6. **Scale**: Two distinct scale values specified within the same logical netlist (G.7.4).
7. **Multiplicity**: A multiplier factor is not a positive integer when `.count` is read (G.8.2).
8. **Variant divergence**: Reading or depending on a value falling under G.5.3, item 1.

G.11.2 **Conditions reporting language error codes**: Missing main or included netlist file, path escape, ambiguous multi-root hits, or main-file MD5 mismatch against `"md5"` in netlist configuration reports `E14-1`; accessing a non-existent view member reports `E14-5`; indeterminate read values (undefined name, dependency cycle, division by zero, value not exactly representable in conservative mode, statistical parameter, unknown function, indeterminate multiplier factor, etc.) report `E14-6` (Chapter 14, 14.7.2).

## G.12 Examples

G.12.1 **Unit conversion**: Self-written netlist `units_demo.spi`, read under `"spice"`:

```spice
* units_demo.spi (self-written example)
.subckt si d g s b
M0 d g s b nmos_mock w=2u l=0.5u nf=2 m=4 as=1p
.ends si
.subckt boxed d g s b
XM0 d g s b um_mock w=2 l=0.5 nf=2
.ends boxed
.subckt wrap d g s b w=2u l=0.5u
XM0 d g s b um_mock w='w*1e6' l='l*1e6'
.ends wrap
.subckt top a b c e
X1 a b c e wrap w=4u
.ends top
```

- `nl.subckts["si"].devices["M0"]`: `params["w"] == 2`, `params["l"] == 1/2`, `params["as"] == 1` (μm²), `params["nf"] == 2`, `params["m"] == 4`, `count == 4`.
- `nl.subckts["boxed"].devices["XM0"]` is a black box: `device_kind == "other"`, `model == "um_mock"`, `port_nets == ("d", "g", "s", "b")`, `terminals is None`, `params["w"] == 2` preserves its raw value, and `count == 1`.
- `nl.subckts["wrap"].devices["XM0"].params["w"] == 2`: `w*1e6` inside the wrapper evaluates to `2` under source semantics, and the black-box parameter retains that value.
- `x1 = nl.subckts["top"].instances["X1"]`: `x1.params["w"] == 4/1000000` (subcircuit instance parameters retain source units, Chapter 14, 14.5.2), whereas `x1.devices["XM0"].params["w"] == 4`.

G.12.2 **Comments and continuation lines**:

```spice
.param a=1 ; comment ends at end of physical line
+ b=2
```

Comments are stripped per physical line before continuation lines are joined, yielding `nl.params["a"] == 1` and `nl.params["b"] == 2`. If the first non-comment line of a file is `+ b=2`, an error is reported.

G.12.3 **Scoping and variant divergence**:

```spice
.param trim=1u
.subckt mirror in out src bulk
.param trim=3u
XREF in in src bulk unit w=trim
.ends mirror
.subckt unit d g s b wide='2*w' w=1u l=1u
M0 d g s b nmos_mock w=w l=l
.ends unit
```

When reading `nl.subckts["mirror"].instances["XREF"].params["w"]`, `w=trim` is evaluated in `mirror`, where `trim` is defined both by a local `.param` in `mirror` and at top level; this falls under G.5.3, item 1, so `"spice"` reports an error. After renaming the top-level parameter to `trim_top`: `params["w"] == 3/1000000`, `params["wide"] == 6/1000000`, and `devices["M0"].params["w"] == 3`. If the instance line is changed to `w=gone`, reading `w` reports `E14-6` without falling back to the default `1u`.
