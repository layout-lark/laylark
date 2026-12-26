# I-09 v2 · Syntax trees, resolution and generation for Laylark 0.2

| | |
| --- | --- |
| Status | v2 for Laylark 0.2 |
| Provider | W14 [`laylark-syntax`](../crates/laylark-syntax/src/lib.rs) |
| Users | W15 evaluation and loading, W18 formatting and edits, W19 LSP, W24 import |
| Baseline | Laylark 0.2 chapters 1–5, appendices A, C and I at `1b9b18be` |

See [I-09](I-09-syntax.md) for CST, storage, limits and printing behavior.

## One language version

`parse` and `parse_v2` share one implementation. After comments, blank lines and an optional
single ordinary docstring, the first statement must be `from __future__ import laylark_0_2`.
Missing, malformed and unsupported markers, including `laylark_0_1`, give `E1-1`.
Encoding and lexical errors before or within the marker take priority. A recognized
unsupported version takes precedence over lexical errors in the body (§1.5.2).
A later `from` statement gives `E1-5`. Every checked module has
`Ast::language_version() == (0, 2)`. Apply the same parser to every dependency.
Both `FILE_MARKER` and `FILE_MARKER_V2` contain the required statement. Every
`ModuleBuilder` constructor selects it.

## Load statements and paths

`package` and `use` are ordinary identifiers. There is no package scanner, declaration,
namespace binding or contextual callee. The former `E4-6` is retired.
To discover dependencies without evaluating code, parse once and walk
`Ast::info().imports`. Each `Import::Load { statement, path, symbols }` identifies a direct
module statement and its single string path. Each symbol holds a string expression ID and an
optional alias span. Obtain decoded strings with `Ast::expression(id).kind` and inspect
`Ast::body()` for top-level `Stmt::Def` and `Stmt::Class` definitions.

- Each load occupies its own logical line. NFKC-equivalent spellings of `load` obey
  the same rule and cannot serve as aliases. Bare symbols must be non-keyword identifiers
  and precede aliases. Violations, unpacking and nonliteral operands give `E1-3`.
  Empty item lists and nested loads give `E4-1`.
- The AST preserves the decoded path. When execution reaches the load (§4.3.3 step 1),
  W15 calls `LoadPath::parse` to validate and split it into `slot` and `relative`, then
  `canonical_from_path(&caller_file)` to obtain the override lookup key. W15 reports `E4-1`
  if either returns `None`, including traversal above the caller root. A drive prefix is
  forbidden at the start of `relative`, including after a slot. `sub/i:cell.lyk` is valid.
  Local `./@pdk/a.lyk` and cross-root `@pdk/a.lyk` have distinct keys.
- W15 checks overrides before using `crosses_private_path()` on unmatched requests.
  Missing or private exports, invalid aliased target names and forbidden cross-root private
  paths give `E4-2` during loading. Same-root private paths are permitted.
- Run `resolve` for local binding checks. Duplicate or overwritten import bindings give
  `E3-3`. Binding `ABSTRACT`, `DBU` or `GRID` gives `E3-12`.
  `Resolution::module_exports()` excludes load bindings and names starting with `_`.

The [name table](../crates/laylark-syntax/src/resolve/names.rs) supplies
the 104 identifiers. `None`, `True` and `False` are literals. Leave
`ResolveOptions::additional_predeclared` empty for standard 0.2. The resolver
sorts and deduplicates this set. Look up each `PredeclaredId` in
`resolution.predeclared[id.index()]` regardless of the table's iteration order.

## Source and identity

- W18 and W19 use `parse_cst` for recovery and `Cst::write_original` for exact
  bytes. `Source::slice` takes a half-open byte span. `AstHead` gives that span
  and the half-open CST token interval `first_token..end_token`. IDs belong to
  one snapshot and tree. Use `Cst::token_at` and `node_at` with the desired
  `Boundary` and `trivia_owner` for comments. Reparse after editing. Convert
  positions with I-00.
- `Name::span` preserves the spelling. `Name::text(cst)` gives the NFKC key.
  Follow `Ast::body`, `statement` and `expression` for source order. Read
  `Ast::info()` for ordered imports and cell templates.
- For each `Import::Load` symbol, use `item.slot(&resolution)` for the local
  module slot and `item.local_name(&resolution)` for the borrowed binding key.
  Use the resolution of that same AST. An explicit alias uses its NFKC key.
  An unaliased symbol uses its exact decoded string. `item.alias` still gives
  the original label span and `item.symbol` the exported string expression.
  The resolver stores two 32-bit indices per load symbol in source order.
  Lookups use binary search and allocate nothing.
- Read `Resolution::tree(TreeId::MODULE).reference(id)` and `name_scope(id)`
  for value reads. `statement_scope`, `Scope::definition_binding`, captures and
  `target_binding(tree, id)` locate the owning slots. W15 applies export rules
  to module bindings and diagnoses uninitialized reads (`E3-2`).
- `Ast::assignment_annotation`, `Parameter::annotation` and
  `Definition::return_annotation` give optional expression IDs. Use
  `Resolution::type_reference` for type roots. Builtin types take priority
  there. Other roots skip function and comprehension locals. For a class
  access, try its bound slot then the recorded outer fallback. W15 evaluates
  dotted members, defaults and runtime types. `Ast::member` identifies the
  defining class, cell method and placeholder. Retain the defining statement
  and the `binding_span` of each effective write separately. This span covers
  the keyword for `def` and `class`, or the statement for assignments.

## Calls and templates

W14 retains every `Expr::Call` argument in written order, including expansions
and duplicate keys. For each `Argument::Named`, use `named_span(ast)` for the
whole item, `Name::span` for its label and the value's AST head for its expression.
Use `Argument::direct_container` for fresh list/dict displays and comprehensions,
then `Ast::direct_container` for nested children. Tuples pass context through.
Expansion cuts propagation. W15 records explicit `grid` after expansion and
before filling defaults.

### Argument order and decorator binding

W14 checks argument order before interpreting special forms, including
`load`, class bases and decorators. A positional argument
after a keyword, a keyword after `**` or a second `**` gives `E1-3`.
Ordinary calls preserve all argument occurrences. W15 evaluates arguments
left to right in written order, including `*args` and `**kwargs`, before
checking duplicate bindings, including duplicates introduced by expansion
(§§3.4.2–3). Read `Argument::named_span(ast)` for each complete named item.
It includes internal trivia and grouping and excludes trailing trivia and
commas. It returns `None` for positional and expansion arguments.

For `@cell` and `@entry`, W14 rejects `Argument::Star` at the star (`E1-3`)
and retains a final `Argument::DoubleStar` with its operand for static checks.
W14 checks the string literal and decoded field syntax of **every** cell
`name=` (`E5-3`). Only the **last** template is retained for field name
resolution. Each field has a separate CST and AST in a parenthesized decoded
snapshot. Map `Resolution::template_fields` by definition and part index.
Anchor field diagnostics at the original literal. An unbound name gives
`E5-3`. System constant writes, removed builtins and invalid `ABSTRACT` uses
retain `E3-12`, `E2-8` and `E2-12` respectively. Thus
`@cell(name="{missing}", name="ok")` reaches loading and fails with `E3-8`.
Reversing those arguments gives static `E5-3`.

At definition time W15 binds from the ordered decorator arguments
(§§5.2.6–7, 5.6.2). Use `E3-8` for cell argument errors and `E5-4` for entry
argument errors in steps 1 and 2.

1. Reject any `Argument::Positional` before evaluating options. Treat any
   surviving `Argument::Star` the same way.
2. Visit **all** remaining arguments left to right. On `Argument::DoubleStar`
   stop immediately without evaluating its operand. Reject unknown keys
   and, for cells, repeated keys when reached, without evaluating that item.
   Cells recognize `name`, `tech` and `check_flatten`. Evaluate each accepted
   option once before advancing. In `@cell(tech=fail("earlier"), **{})`,
   the earlier `E2-9` wins. In `@cell(tech=BaseTech, **fail("late"))`,
   the result is `E3-8`.
3. After all options succeed, require valid top-level `tech=` or, for a cell
   method, a `BaseTech` owner and no explicit `tech=` (`E18-7`). Thus a
   top-level `@cell(check_flatten=1)` gives `E18-7`.
4. Finally require the saved cell `check_flatten` value to be strictly
   `bool` (`E2-2`, default `False`). In
   `@cell(tech=BaseTech, check_flatten=1, other=0)`, step 2 gives `E3-8`.

Decorator checks point to the start of the decorator call. Errors evaluating
an argument point to the failing subexpression. W15 evaluates cell template
fields at call time only when the caller omitted the reserved `name` override
(§5.2.3). `check_flatten` remains available as an ordinary user parameter.

## Generation and verification

W24 builds ordered declarations and statements through the module builder
and its `syntax()` arena. Use `load` and `push`
in file order. Use `annotated_assign`, `define_v2` with `FunctionStyle` and
`abstract_class` for typed declarations. Pass `finish()` to `write_module`.
W18 uses `FragmentBuilder::fragment` and `write_fragment` with the surrounding
`FragmentPosition`. Both writers use `PrintOptions::record_ranges` to emit
one output byte range per occurrence, relative to the generated text.
Use `number_literal` for a parsed numeric token or `int` and `num` for explicit
categories. `number` canonicalizes integral values to integer spelling.
Preserve `1.0` as a `num` even when its exact value equals `1`.

The [dual-target tests](../crates/laylark-syntax/tests/v2_ready.rs) check initial names
and a marker-adapted prelude fixture. W15 supplies the prelude and owns execution and cache
identity. W14 performs no file acquisition in production.
