# Appendix H Spectre Netlist Dialect Reading Rules (Normative)

This appendix is normative and specifies how the netlist adapter for the dialect name `"spectre"` reads netlists: supported lexical constructs, statements, and reading rules. As in [Appendix G](appendix-g-spice-cdl.md), the clauses specify observable reading outcomes rather than parsing steps; Laylark-side query interfaces, on-demand parameter evaluation, exact arithmetic evaluation, unit conversion, dialect declaration, and entry netlist declaration are specified in [Chapter 14](14-netlist.md). All error conditions required by this appendix are adapter diagnostics (H.11) whose identifiers and error codes are implementation-defined ([Chapter 20](20-errors.md), 20.2.1, item 4); when triggered during the evaluation and generation phases they must halt evaluation without outputting GDS, whereas when triggered lazily during the assertion checking phase by `assert_param_match` they preserve the original adapter diagnostic identifier and already generated valid GDS per Chapter 14 (14.3.5, 14.4.1) and H.11.1, aborting only the affected check top; conditions for which Chapter 14 specifies a language error code report that language error code as usual (Chapter 14, 14.3.5).

## H.1 Scope and Dialect Name

H.1.1 **Dialect name**: `"spectre"` denotes the Spectre dialect specified in this appendix. How an entry declares a dialect and how netlists are read when the declaration is omitted are specified in Chapter 14 (14.1.4). Portions of a file switched to SPICE syntax via `simulator lang=spice` are read according to `"spice"` in Appendix G (H.2.5).

H.1.2 **Structural subset and skipped statements**: The adapter reads only structural statements that determine circuit hierarchy, connectivity, and device geometric parameters (H.4.1). The following statements are non-structural content and are skipped by the adapter without interrupting reading: `simulatorOptions` and other option statements, analysis statements (`tran`, `ac`, `dc`, `noise`, `sp`, and other Spectre analysis types), `save`, `saveOptions`, `ahdl_include`, and `montecarlo` and `statistics` blocks. `model` statements register only the model name and type (H.7.1) without evaluating the model body.

## H.2 Lexical Structure

H.2.1 **Encoding and lines**: Physical lines are decoded and numbered per Chapter 14 (14.3.2); a logical statement spanning continuation lines reports the line number of its first physical line.

H.2.2 **Case sensitivity**: Everything is case-sensitive, including keywords, subcircuit names, instance names, device names, parameter names, model names, net names, section names, function names, and numeric scale factors (`M` is $10^6$, whereas `m` is $10^{-3}$). Names in views preserve their original spelling, and name queries from Laylark source match exactly.

H.2.3 **Comments**: `//` outside quotes through the end of the physical line is a comment; a physical line beginning with `*` after stripping leading whitespace is also a full-line comment (for compatibility with common PDKs mixing `*` comments). Comments are stripped per physical line prior to continuation-line joining.

H.2.4 **Continuation lines**: When a physical line ends with a backslash `\` after stripping comments and trailing whitespace, `\` is removed and the next non-comment physical line continues the current logical statement; a physical line beginning with `+` also continues the preceding logical statement (compatibility syntax). A dangling `\` at end of file must report an error (H.11). Observable outcome:

```spectre
parameters diagnostic=1M \ // next line belongs to the same statement
           cap_tag=1pF
```

After comment stripping, the first line ends with `\`, so `cap_tag` and `diagnostic` belong to the same `parameters` statement and both are defined.

H.2.5 **`simulator lang` switching**: A `simulator lang=spice` line causes the current file to be read according to `"spice"` in Appendix G starting from the next physical line (comments, continuation lines, case sensitivity, numbers, and statements), whereas `simulator lang=spectre` causes subsequent lines to be read according to this appendix. Upon encountering a language outside the structural subset (such as `simulator lang=veriloga`, `verilog`, or `ams`), all subsequent lines are skipped until the next `simulator lang=spectre` or `simulator lang=spice`. Switching applies solely to the containing file: an included file begins reading in the language active at the statement that included it, and upon returning to the caller file, the caller restores the language active prior to inclusion. For example, if a Spectre file includes `legacy.spi` whose first line writes `simulator lang=spice`, upon return the caller resumes Spectre reading, so a subsequent `1M` evaluates to $10^6$.

H.2.6 **Tokenization**: Node lists may be enclosed in parentheses or separated by whitespace. Parameters are written as `key=value`, with optional whitespace on either side of `=`; an unquoted value may be an arithmetic expression containing whitespace, and outside parentheses, braces, and quotes, the next parameter begins after whitespace where an identifier, optional whitespace, and `=` immediately follow. For example, `l = l * 1.0e6 w = w * 1.0e6 m = num_rows * num_cols` reads three parameters `l`, `w`, and `m`.

## H.3 Numbers and Suffixes

H.3.1 **Literals**: Grammar and exponent rules follow Appendix G, G.3.1 (exact rational numbers, exponent applied before scale factor, `1e` reports an error), with case-sensitive scale factors:

| Scale Factor | Exact Value |
| --- | --- |
| `T` | $10^{12}$ |
| `G` | $10^9$ |
| `M` | $10^6$ |
| `K`, `k` | $10^3$ |
| `%`, `c` | $1 / 100$ |
| `m` | $1 / 10^3$ |
| `u` | $1 / 10^6$ |
| `n` | $1 / 10^9$ |
| `p` | $1 / 10^{12}$ |
| `f` | $1 / 10^{15}$ |
| `a` | $1 / 10^{18}$ |

H.3.2 **Unit suffixes**: Immediately following the scale factor (or following the digits when no scale factor is present), one unit name from `F`, `H`, `V`, `A`, `s`, `m`, `Ohm`, `Hz` (case-sensitive) may appear without changing the numeric value; any other suffix must report an error. Consequently, uppercase `1F` is `1` (unit farad), whereas lowercase `1f` is $1/10^{15}$; `1um` is scale factor `u` plus unit `m`, evaluating to $1/10^6$.

H.3.3 **Examples**: `1M == 1000000`, `1m == 1/1000`, `1F == 1`, `1f == 1/10^15`, `1pF == 1/10^12`, `1kOhm == 1000`; `1meg` (scale factor `m` followed by non-unit `eg`), `1kPa`, `2q`, and `1e` all report an error.

## H.4 Statements

H.4.1 **Supported structural statements**:
1. **Subcircuit definition**: `subckt <name> [(]<port1> <port2> ...[)]` through `ends [<name>]`, as well as `inline subckt <name> [(]<port1> ...[)]` through `ends [<name>]`; the port list may be enclosed in parentheses or separated by whitespace, ordered as written, with bus ports expanded per H.9. Both forms produce identical views. If the name supplied on `ends` differs from the currently open subcircuit, or if any subcircuit remains unclosed at end of file, an error must be reported.
2. **Parameters**: `parameters <item1> <item2> ...`, permitted at top level or inside a subcircuit body; each item is either `k=expr` with a default value or a required formal parameter name `k` without a default value (such as `parameters l w nf` or `parameters m`).
3. **Global nets**: `global n1 n2 ...` (H.10).
4. **Model declaration**: `model <name> <type> ...`, registering only the model name and type (H.7.1).
5. **Includes and model libraries**: `include "<path>"`; `include "<path>" section=<section>`; library file sections `section <section>` ... `endsection [<section>]` (H.6). An outer `library <name>` ... `endlibrary [<name>]` wrapper in a library file is treated as a transparent wrapper and does not alter how sections inside it are read.
6. **Instance line**: `<inst_name> [(]<node1> ... <nodek>[)] <master> [k1=expr1 k2=expr2 ...]`. The master name is classified per Chapter 14 (14.3.3): if a visible subcircuit definition exists (which may appear textually after the instance), it is a subcircuit instance whose ports bind per H.9; if a visible `model` declaration exists, it is a leaf device (H.7.1); if neither exists (including built-in primitives such as `resistor`, `capacitor`, and `vsource`), it is a black-box leaf device.

H.4.2 **Instance lines outside subcircuits**: Instance lines written outside all subcircuit definitions do not enter any view (Chapter 14, 14.2.2); the adapter validates their statement syntax without checking port widths or master names.

H.4.3 **Rejected statements**: Keyword statements listed in neither H.1.2 nor H.4.1 (such as conditional statements, `paramset`, and function definitions) must report an error (H.11), because skipping them could alter circuit structure or parameter values.

H.4.4 **Structural constraints**: Within the same logical netlist (excluding unselected sections, H.6), duplicate subcircuit definitions with the same name are prohibited; within the same subcircuit body, duplicate device or instance names are prohibited, and expanded array element names as well as array base names must not collide with any other instance name. Violations must report an error (H.11).

## H.5 Parameter Scope, Precedence, and Evaluation

H.5.1 **Scoping and shadowing precedence**:
1. `k=expr` on an instance line is evaluated in the caller's scope (parameters of the subcircuit containing the instance line together with top-level `parameters`), and overrides the default value of any same-name parameter in the called subcircuit.
2. Default values of all remaining parameters in the called subcircuit are evaluated in the called subcircuit's own scope (parameters of that subcircuit together with top-level parameters), without reading the caller's local parameters.
3. Redeclaring a parameter of the same name in the same scope or repeating a parameter of the same name on the same instance line gives precedence to the later assignment; parameters written on an instance line that are undeclared by the called subcircuit are retained as parameters of that instance and appear in its `.params`.
4. Parameters may reference parameters written after them, so lexical order among distinct parameters does not affect the result; cyclic dependencies report `E14-6` when read.
5. A name absent from both the current subcircuit scope and the top-level scope reports `E14-6` when read.
6. When a required formal parameter (a `parameters` item without a default value) is not passed on an instance line, reading it or any value depending on it reports `E14-6` attributed to that instance; required formal parameters on the subcircuit definition view `nl.subckts["S"]` likewise have no value (Chapter 14, 14.2.2).

H.5.2 **Expressions**: Operators, precedence, short-circuiting, and conditional rules follow Appendix G, G.5.4; expressions may be written unquoted, and expressions containing whitespace are tokenized per H.2.6.

H.5.3 **Built-in functions**: Function names are case-sensitive and written in lowercase. The supported functions are `abs`, `min`, `max`, `int`, `floor`, `ceil`, `sgn`; `sqrt`, `pow`, `exp`, `log` (natural logarithm), `log10`, `sin`, `cos`, `tan`, `atan`; and statistical functions `agauss`, `gauss`, `aunif`, `unif`. The semantics, exactness, and error conditions of each function match the identically named function in Appendix G, G.5.5; any other function reports `E14-6` when read.

## H.6 Model Libraries and Section Selection

H.6.1 **Plain include**: `include "<path>"` (without `section=`) accepts only files containing no named sections, expanding the entire file in place in sequence. If the target file contains any `section <section>` ... `endsection` block, an error must be reported even if statements also exist outside sections.

H.6.2 **Explicit section selection**: `include "<path>" section=<section>` expands only statements inside the `section <section>` ... `endsection [<section>]` block of the target file; neither other sections nor statements outside sections in the same file are expanded, parameters and subcircuits inside them are invisible, and same-name subcircuits inside unselected sections do not participate in duplicate-name checks (H.4.4). When the main netlist file itself is a library file, the entry netlist configuration selects a section via `"section"` (Chapter 14, 14.6.1), following the same rules as Appendix G, G.6.4.

H.6.3 **Section selection errors**: An error must be reported (H.11) if the selected section does not exist, if the same library file defines duplicate sections with the same name, if a `section` block is unclosed or the section name on `endsection` mismatches, or if an inclusion cycle is formed over `(canonical_path, section_or_none)`. Missing included files, path escapes, or duplicate hits across multiple search roots report `E14-1` (Chapter 14, 14.6.1). Relative paths resolve first relative to the directory containing the including file: if `a.scs` includes `sub/b.scs` and `sub/b.scs` writes `include "c.scs"`, `sub/c.scs` is checked first.

H.6.4 **Example**: A plain file `common.scs` containing only `parameters W0=2u` is valid under `include "common.scs"`. Suppose library file `corners.scs` contains `parameters outside=7u` outside sections, `section TT` (defining `subckt cap_unit` and `parameters unit_width=2u`), and `section FF` (defining a same-name `subckt cap_unit` with `unit_width=3u`): `include "corners.scs" section=TT` expands only `TT`, reports no duplicate-subcircuit error for `FF`, and leaves `nl.params.get("outside")` as `None`; `include "corners.scs"`, `include "corners.scs" section=SS`, two `section TT` blocks in the same library, and an inclusion cycle `a.scs -> b.scs -> a.scs` all report an error.

## H.7 Device Kinds, Terminal Roles, and Known Geometric Parameters

H.7.1 **Classification by model declaration**: When an instance's master name is a visible `model` name, that instance is a leaf device whose kind is determined by the model type (Spectre master primitive name) on the `model` statement, matched with exact case per this appendix: types beginning with `bsim`, `psp`, or `hisim`, together with `mos1`, `mos2`, `mos3`, and `ekv`, map to `"mos"`; `resistor` maps to `"res"`; `capacitor` maps to `"cap"`; `inductor` maps to `"ind"`; `diode` maps to `"diode"`; `bjt` and `vbic` map to `"bjt"`; all other types map to `"other"`. `.model` is the model name, and `.port_nets` preserves the node-list order. When a `"mos"` leaf device has exactly four nodes, `.terminals` is `{"d": ..., "g": ..., "s": ..., "b": ...}` (mapped positionally to d, g, s, b), and `None` in all other cases.

H.7.2 **Built-in primitives and black boxes**: Master names that are neither a subcircuit name nor a `model` name (including Spectre built-in primitive names) are treated as black boxes per Chapter 14 (14.3.3): `device_kind == "other"`, `.terminals` is `None`, and parameters retain their evaluated numeric values. Laylark 0.2 assigns no specialized device kinds to built-in Spectre primitive names without a `model` declaration.

H.7.3 **Effective scale**: Known geometric parameters are written in meters and square meters with scale $S = 1$. This appendix does not support simulator options that alter scale; if `scale` or `scalem` appears in a skipped option statement (H.1.2), an error must be reported to avoid silently producing erroneous dimensions.

H.7.4 **Known geometric parameters and unit conversion**: The known geometric parameter table, conversion formulas, and runtime numeric types exposed to Laylark (`.params` uniformly returning `"num"`, `.count` returning `"int"`, and `.indices` returning `tuple[int, ...]`) match Appendix G, G.7.5 (with $S = 1$; see Chapter 14, Sections 14.2.2–14.2.3). Example: for `M0 (d g s b) nch w=2u l=180n` when `model nch bsim4` is visible, `params["w"] == 2` and `params["l"] == 9/50`.

## H.8 Multiplier Keys and `.count`

H.8.1 **Multiplier key and `.count`**: The sole multiplier key is `m` (Spectre's instance multiplicity parameter); `mult` and `multi` are ordinary parameters, because PDK subcircuits commonly pass them down into internal instances' `m` and treating them as multiplier keys as well would double-count multiplicity. The `.count` calculation follows Appendix G, G.8.2–G.8.4: the product of factors across multiplier keys, taking the value written on the instance line first, or the value of a same-name parameter declared on the called subcircuit otherwise, or `1` when no factor is present; every factor must be a positive integer.

H.8.2 **Required formal parameter `m`**: When a subcircuit declares a required formal parameter `m` without a default value via `parameters m` and the instance line omits `m`, reading `.count` or `.params["m"]` on that instance must report `E14-6` rather than falling back to `1`:

```spectre
subckt U (a)
    parameters m
ends U
subckt T (a)
    X0 (a) U
ends T
```

Given `t = nl.subckts["T"]`, reading either `t.instances["X0"].count` or `t.instances["X0"].params["m"]` reports `E14-6` attributed to `X0`. After removing `parameters m`, `t.instances["X0"].count == 1` and `"m" not in t.instances["X0"].params`.

## H.9 Buses and Arrays

H.9.1 **Notation**: Expansion rules for buses `net<a:b>` and `net<a:b:step>`, comma concatenation, and arrayed instance names `<base><a:b>` follow Appendix G, G.9.1–G.9.2 (this appendix has no `*.BUSDELIMITER`), and port binding follows G.9.3. Node lists may be enclosed in parentheses.

H.9.2 **Example**: `cap_unit` has two scalar ports:

```spectre
subckt cap_unit (d b)
    C0 (d b) cmock c=1p m=3
ends cap_unit
subckt sampler (out<0:3> vss)
    Xbank<3:0> (out<0:3> vss) cap_unit
ends sampler
```

The elements of `Xbank<3:0>` in declaration order have indices 3, 2, 1, 0; the first column pairs in declaration order so `Xbank<3>` connects to `out<0>` and `Xbank<0>` connects to `out<3>`, while all four elements share `vss`. If written as `Xbank<3:0> (out<1:0> vss) cap_unit`, two nets can neither be sliced across four elements nor match formal port width 1, reporting a width error.

## H.10 Global Nets

`global n1 n2 ...` declares global nets; node `0` is ground and is always a global net. Name collisions between a port name and a global net follow Appendix G, G.10.2.

## H.11 Mandatory Error Conditions

H.11.1 **Adapter diagnostics**: The conditions below are adapter diagnostics subject to the same requirements as Appendix G, G.11.1 (identifiers and error codes are implementation-defined; when triggered during evaluation/generation they halt evaluation without outputting GDS; diagnostics report file and physical line number together with instance path and parameter name when applicable; conditions determinable when reading begins — items 1–6 — disqualify the file from being read under this dialect per Chapter 14, 14.1.4; conditions determinable only upon reading a value — item 7 — report an error when that value is read or depended upon, and if triggered for the first time during assertion checking — including offline checking — by `assert_param_match`, preserve the original adapter diagnostic identifier and already generated valid GDS per Chapter 14, 14.3.5, 14.4.1 and [Chapter 17](17-reports.md), 17.3.1, item 3, aborting only the affected check top with process exit code `1`):
1. **Lexical**: Invalid UTF-8; dangling `\` at end of file; missing digits in exponent; suffix outside H.3.2; unclosed quote or parenthesis.
2. **Statements**: Unclosed `subckt` or mismatched `ends` name; malformed structural statement; rejected statement (H.4.3).
3. **Includes and section selection**: Plain `include` targeting a file with named sections; selected section absent; duplicate section definition of the same name in the same library file; unclosed `section` block or mismatched `endsection` name; inclusion cycle; entry `section` key inconsistent with main netlist file (H.6).
4. **Duplicate names**: Duplicate subcircuit definitions with the same name; duplicate device or instance names in the same subcircuit body, including collisions after array expansion or with an array base name (H.4.4).
5. **Bus and port widths**: Same as Appendix G, G.11.1, item 5 (H.9).
6. **Scale**: Appearance of `scale` or `scalem` in a skipped option statement (H.7.3).
7. **Multiplicity**: A multiplier factor is not a positive integer when `.count` is read (H.8.1).

H.11.2 **Conditions reporting language error codes**: Same as Appendix G, G.11.2.

## H.12 Examples

H.12.1 **Arrays, multiplicity, and section selection**: Self-written netlists with entry declaration `{"path": "sampler.scs", "format": "spectre"}`:

```spectre
// sampler.scs (self-written example)
simulator lang=spectre
include "corners.scs" section=TT
subckt sampler (out<0:3> vss)
    Xbank<3:0> (out<0:3> vss) cap_unit m=4
ends sampler
```

```spectre
// corners.scs (self-written example)
parameters outside=7u
section TT
    parameters unit_width=2u
    model cmock capacitor
    subckt cap_unit (d b)
        parameters w=unit_width
        C0 (d b) cmock c=1p w=w m=3
    ends cap_unit
endsection TT
section FF
    parameters unit_width=3u
    model cmock capacitor
    subckt cap_unit (d b)
        parameters w=unit_width
        C0 (d b) cmock c=1p w=w m=3
    ends cap_unit
endsection FF
```

Given `top = netlist("sch").subckts["sampler"]` and `group = top.instances["Xbank"]`:
- `group.indices == (3, 2, 1, 0)` and `len(group) == 4`; `group[3]` is `Xbank<3>`, connected to `out<0>` and `vss`; `top.instances["Xbank<3>"]` reports `E14-5`, and `group[4]` reports `E14-5`.
- `elem = group[3]`: `elem.count == 4`; `elem.params["w"] == 2/1000000` (subcircuit parameters retain source units, Chapter 14, 14.5.2).
- `c0 = elem.devices["C0"]`: `c0.device_kind == "cap"` (`model cmock capacitor` is visible), `c0.params["w"] == 2` (known geometric parameter converted to μm), `c0.params["c"] == 1/10^12`, and `c0.count == 3`. The total capacitor unit count across the branch, `elem.count * c0.count == 12`, is multiplied by the caller as needed.
- Only section `TT` is read: `netlist("sch").params["unit_width"] == 2/1000000`, while `netlist("sch").params.get("outside")` outside sections is `None`; switching to `section=FF` yields `c0.params["w"] == 3`.

H.12.2 **Dialect switching and continuation lines**:

```spectre
simulator lang=spectre
include "legacy.spi"
parameters diagnostic=1M \ // next line belongs to the same statement
           cap_tag=1p
```

```spice
simulator lang=spice
.param a=1 ; comment ends at end of physical line
+ b=2
```

`legacy.spi` strips comments and joins continuation lines per Appendix G, defining `a` and `b`; upon returning to the caller, Spectre reading resumes, yielding `nl.params["b"] == 2`, `nl.params["cap_tag"] == 1/10^12`, and `nl.params["diagnostic"] == 1000000`.
