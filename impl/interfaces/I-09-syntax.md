# I-09 Syntax trees, builder and printer

| | |
| --- | --- |
| Status | I-09 v2 for Laylark 0.2 |
| Provider | W14, `laylark-syntax` (L2) |
| Users | W15 (evaluation and loading), W18 (formatting and edits), W19 (LSP), W24 (import) |
| Machine-readable part | Proposed Rust types and entry points in `../crates/laylark-syntax/src/` |
| Design sources | Spec chapters 1, 3 and 4 and appendix C, toolchain.md 2.2, 5–7 and 8.4, S3 |
| Implementation | Public Rust entry points are available for consumer review. |

W14 receives one source snapshot. The caller owns file acquisition, mount configuration, loading and
evaluation. W14 uses [I-00](I-00-diagnostics.md) for logical paths, spans and diagnostics and
[I-02](I-02-numbers.md) for exact numbers. Names and signatures below are proposals for review.

## 1. Entry points and source positions

```rust
fn parse(source: Source, options: &ParseOptions) -> ParsedFile;
fn resolve(module: ModuleRef<'_>, options: &ResolveOptions<'_>)
    -> Result<Resolution, Box<Diagnostic>>;
fn parse_v2(source: Source, options: &ParseOptions) -> ParsedFile;
```

- `Source` holds a logical `VPath` and shared `Arc<[u8]>`. A caller can hand over the bytes from
  [I-01](I-01-host.md) directly. Line breaks and bytes stay as supplied, including malformed UTF-8.
- Every source span is a half-open `u32` byte range into that snapshot. Token and node views carry
  the span of their syntax. CST trivia tokens expose their original ranges and their owners.
  The module CST root covers the entire buffer. Offsets inside a literal, including f-string
  replacement expressions, refer to the original source rather than its decoded value.
- Node, token and binding IDs are typed indices scoped to the snapshot or its resolution. Borrowed
  views and ordered iterators expose the owner and its data. Editing creates a new snapshot, and
  associations across snapshots use explicit range maps. IDs have no external wire format.
- `ParsedFile` exposes diagnostics, an optional CST and a checked module view through
  `ParsedFile::module()`. In strict mode, a
  basic error or a resource abort prevents access to a checked module. The first diagnostic is the
  primary error for evaluation. Editor mode retains a recoverable CST and bounded diagnostics.
  A checked module is available when the syntax and static declaration checks succeed. W15 runs
  `resolve` before evaluation. Its caller supplies module-load context when reporting a diagnostic.
- After comments, blank lines and an optional module docstring, `parse` and `parse_v2` require
  `from __future__ import laylark_0_2`. Encoding and lexical errors before or within the marker
  take priority. A recognized but unsupported version gives `E1-1` at the marker before any
  body lexical, grammar or whitelist errors (§1.5.2, §4.3.3 step 5). The recoverable CST
  can still contain later diagnostics.
- The lexer preserves the raw token and records lexical errors. `E1-5` and `E2-8` include
  replacement suggestions in the I-00 diagnostic. The lexical diagnostic for a binary literal
  includes the alternative `int` form.
- Parse-time budgets cover input bytes, tokens, nodes, nesting and recovery work. A limit abort may
  leave the original `Source` as the only available artifact. Resource diagnostics use the I-00
  `limit:` namespace. Rejected files within the limits retain the CST needed for original printing.
  The default token budget is one million. A caller handling dense files may raise it up to
  `Limits::MAX_TOKENS` (two million).

Diagnostic columns follow I-00 and count Unicode scalars from 1. Two cases need special handling
when creating `TextLoc`. Invalid UTF-8 uses the first bad byte range and a location computed from
the valid prefix. An unmatched bracket currently reports `E1-2` at the prototype's EOF line, which
can be one past the last physical line. Its byte anchor is the empty span at EOF. The editor should
anchor both cases by byte span. Opening BOM also currently reports `E1-2`.

## 2. CST for formatters and editors

Each node exposes its kind, parent and children in source order. Child traversal includes both
nodes and tokens. Real leaf spans are disjoint and cover every input byte exactly once. Delimiters,
separators, line breaks, comments, continuations and the original spelling of literal tokens are
observable. Recovery nodes own skipped bytes. Missing tokens and virtual indentation have empty
spans and contribute no output bytes.

Trivia has a unique owner. A comment after code on the same physical line attaches to the
preceding token in its enclosing construct. A standalone comment before a sibling at the same
indentation attaches to that sibling. Comments left after the final item or before a closing
delimiter remain in the containing node. Blank lines, continuations and exact indentation remain
visible as trivia in source order. W18 can make its own placement decisions using those ranges.

`Cst::token_at(offset, Boundary)` and `node_at` select the byte on the requested side. The token
query includes real trivia and recovery tokens. The node query uses that token's structural
parent. At the start or end of the snapshot the absent side returns `None`. `Cst::parent`,
`element_span` and `trivia_owner` expose ownership and original ranges. The parent and trivia
queries populate a lazy index once per CST. W19 converts byte ranges to client coordinates
using its snapshot and the I-00 line index.

## 3. AST, resolution and static loading data

The checked module exposes typed statement, expression, target, parameter and argument views.
Every node exposes its own syntax span and originating CST node or token range. Explicit grouping
remains visible in the CST even when the AST lowers it into the enclosed expression. A literal
handle exposes its raw spelling and the decoded string or bytes when applicable. A number handle
exposes its raw spelling and converts on request through `Num::from_literal` under a caller-supplied
bit budget. The bounded conversion checks the final `bit_size()` as well as I-02's up-front limit
checks. Spelling errors produce `E1-2`, while exceeding the size budget is a resource abort.

Traversal preserves written order for statements, dictionary pairs, arguments (including `*` and
`**`), and comprehension clauses. Targets distinguish a binding from an attribute or index write.
Null tests have an explicit AST form. The right-hand `None` of a null test is a literal. Decorator
arguments, parameter defaults, class definitions and f-string expressions are available with
their source ranges. Cell-name templates carry the original literal's anchor and decoded parts.
Each field has a separate CST and AST with spans in its decoded snapshot. Diagnostics in a field
use the original anchor. The decoded fields share token and node budgets for the file.

`Resolution` exposes scope, binding and reference records. In addition to source ranges useful for
navigation, the records describe local and module slots, captures and their owning slots,
predeclared names, and class-body lookup with its fallback. Module binding records distinguish
ordinary variables, definitions and file-local imports. They supply export candidates for W15,
which applies the full export rules when loading. The caller detects `E3-2` on reading an
uninitialized slot at runtime. W14 reports static name errors, including references in dead code,
using user bindings before the removed-builtin sentinels. Non-ASCII symbol keys follow the
prototype's NFKC comparison while the CST retains their original bytes.

`Resolution::statement_scope` and `ResolvedTree::expression_scope` identify the scopes created by
definitions, lambdas and comprehensions. Definition scopes identify the enclosing slot filled by
the statement. A name expression has a reference and the scope in which it executes. A capture
identifies its owning slot and, for a transitive capture, the capture forwarded by the immediately
enclosing lexical environment. Class bodies are outside the capture chain. A class read records
its class slot and optional module or predeclared fallback. A class write records the slot alone.
`Resolution::template_fields` associates the separate expression trees with their template parts.
The template's local scope is initialized from its owning cell's parameters.

`ResolveOptions` sets independent budgets for scopes, bindings and captures. The default
predeclared block follows Laylark 0.2, including `assert_keepout` and `waiver`. An explicitly
enabled extension can provide additional predeclared names. User bindings retain precedence
over the predeclared block and the removed-builtin diagnostic.

### Load statements and paths

Under the [0.2 contract](I-09-v2-proposal.md#load-statements-and-paths), `package` and `use`
are ordinary identifiers. The parser requires a direct top-level `load` with at least one item
(`E4-1`, §4.3.1). Each load must occupy its own logical line. Paths and symbols must be direct
string literals. Bare symbols must be valid non-keyword identifiers and precede aliases.
Violations of these syntax rules and argument unpacking give `E1-3`. NFKC-equivalent spellings
of `load` obey the same placement rule and cannot serve as aliases.

`Ast::info().imports` lists each `Import::Load { statement, path, symbols }` in source order.
Read the decoded, unnormalized `Expr::String` at `ast.expression(path).kind` and use the node's
span for the original spelling. Parsing, formatting and static name resolution leave path
validation to W15. Run `resolve` before execution to check bindings, including `E3-1` and `E3-3`.

When execution reaches the load, W15 calls `LoadPath::parse` on the decoded path and then
`canonical_from_path(&caller_file)` (§4.3.3 step 1). If either returns `None`, W15 reports
`E4-1` at the path. For example, `x = 1 / 0` followed by `load("/bad.lyk", "A")` parses and resolves.
Execution fails at the division with `E2-1` before reaching the load (§3.5.1). W15 applies
overrides per symbol before checking mounts and cross-root privacy, then checks physical
containment at step 3. It owns dependency cycles, export lookup and loaded-file identity.

## 4. Builder and printing

`ModuleBuilder` builds a source file and `FragmentBuilder` builds a statement or expression. Both
use typed constructors. The initial surface includes the marker, `load`,
definitions and decorators, statement blocks, names, member access, calls and ordered arguments,
targets, containers and literals. These cover record-level constructors and `place(...)` calls for
W24, plus the fragments W18 uses to insert or replace an argument or a literal. Constructors
validate identifier and declaration forms. The final product carries builder node IDs, and
generated items acquire source spans when printed. The caller can parse and resolve the result
with the same front end it uses for handwritten source.

`ModuleBuilder` supplies the 0.2 file marker and
appends declarations and statements in insertion order. Use `ModuleBuilder::syntax` to construct
the statements and `finish` to obtain a `BuiltModule`. For an edit, use `FragmentBuilder::fragment`
with an expression, target or whole statement. Handles are local to the builder that issued them.

| Operation | Output and guarantees |
| --- | --- |
| `write_original(cst, byte_sink)` | Visits real CST leaves and streams their bytes in order. Applies to accepted and recovered trees, including invalid UTF-8, mixed line endings and a missing final newline. |
| `write_module(&module, &options, text_sink)` | Emits a complete UTF-8 file with four-space indentation and LF line endings. Uses deterministic spacing, escapes and parentheses. |
| `write_fragment(fragment, position, &options, text_sink)` | Emits a UTF-8 expression, target or statement. Expression positions carry the surrounding operator or postfix context and adjacent characters. Whole-statement positions carry the indentation and include a final line break. |

The generated printer emits items in builder order and treats single-item tuple commas as syntax.
It uses I-02 canonical text for exact numbers. A finite decimal is emitted exactly, and a
non-terminating rational is emitted as a parenthesized division expression.
Signs are unary operators. Generated string and bytes spelling preserves values under the rules
of chapter 1. `BuildLimits` bounds arena entries, payload storage and numeric bit size.
`PrintOptions` bounds generated bytes and nesting, and can enable a postorder range map.
Each occurrence of a reused ID has its own range. Expression ranges include printer-added
parentheses and exclude whitespace added at the two fragment boundaries. Statement ranges
include indentation and line breaks. A caller committing generated text should commit only
after the printer succeeds.

W18 uses CST ranges for minimal replacements and the checked fragment printer for new text. The
caller checks revision identity, edit ranges and overlap before applying a batch. W18 owns
formatting policy, applies appendix C.1, and can associate old syntax ranges with newly emitted
ranges. W24 can consume one generated file at a time before passing it to the formatter.

## 5. Storage, determinism and acceptance

Source bytes are shared once per snapshot. Compact arenas target 12 bytes per token, 20 bytes per
CST node, 4 bytes per CST child entry and a 16-byte AST header, excluding AST variant payloads and
the resolver side tables. The layouts are implementation targets. Consumers access them through
views. Independent files can be parsed in parallel, and immutable results can be shared between
threads. The core performs no I/O and starts no threads. Traversal and budget checks are independent
of platform pointer width and randomized ordering.

Resolution uses an 8-byte reference entry and a 4-byte scope index per AST expression, plus a
4-byte scope index per module statement. Scope records hold their own bindings and captures.
The collection pass assigns slot IDs and builds a per-file symbol index. The reference pass
maintains the innermost active binding while entering and leaving lexical scopes. It visits
intermediate scopes when wiring a new transitive capture. The temporary lookup tables stay local
to the resolver call and are dropped before evaluation.

The builder stores typed expressions, statements and declarations in separate arenas. Child
handles are 4-byte indices. Reusing a node reuses storage and emits the node at each occurrence.
The printer streams through the sink with bounded traversal depth. Range recording is opt-in.
The lazy CST editor index adds four bytes per node and eight per token once requested.

W14 runs all 2,369 S3 inputs against archived Python results after adapting fixture markers
in memory. It checks reviewed differences and prints each CST back to the adapted bytes.
The comparison uses
primary error code and line for rejections and a normalized AST for accepted files. Fixed-seed
mutation runs and `record_equal!` check recovery, bounded work and native/Wasm byte equality.
The 10,000 mutations use four fixed seeds with 2,500 inputs each. The generated-source,
editing and scale checks also record bytes. The [acceptance notes](../crates/laylark-syntax/README.md)
give the 3 MB S3 workload and four independent scale profiles.
The resolver comparison uses chapter 1, 3 and 4 prototype test sources and the V1 manifests.
It compares the failure stage, code and line, or the module bindings and annotated references
for accepted files.

## 6. Review before freezing

- W15 should check the split between lexical path validation and per-symbol loading.
- W18 and W19 should check token boundary selection, comment ownership, span mappings and the
  amount of recovery data they need for in-progress edits.
- W24 should check the builder's coverage of generated declarations and expressions, numeric
  fragments and the per-file sink. W14 will record agreed specification readings and remaining
  questions in the crate's `ISSUES.md` as the implementation lands.
