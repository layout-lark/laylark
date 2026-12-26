# Laylark 0.2 formatter core

Pass an I-09 `Source` and a borrowed `FormatOptions` to one of these functions.
All parse through `parse_v2`. The caller supplies the snapshot and decides when
to publish a successful result. No operation resolves names or loads modules.

| Operation | Success |
| --- | --- |
| `format_source` | Complete UTF-8 string |
| `check_formatted` | Whether the complete result is byte-identical to the input |
| `format_with_map` | Text and ordered half-open byte ranges for code tokens and comments |

For a statement or expression start, look up its first token's original
offset in `ranges` and use the corresponding formatted start. Convert offsets
with the line index for each snapshot. Callers recompute affected file digests after formatting (appendix C.1).
CLI, LSP and write-back integration are separate work.

## Layout

Only `load` statements form import sections. Their items retain source order, quote spelling
and commas. The formatter separates the following top-level code with two blank lines.
The AST identifies sections and unary operators. The CST supplies the original
spelling and order, including Unicode identifiers, groups, all commas, numeric
categories and explicit continuations. The formatter copies f-string interiors
as a unit of layout. Physical CR and CRLF become LF, including inside multiline
literals as in the source decoder. Escapes and literal whitespace stay intact.

The default keeps authored line breaks and quotes while T-7 is open. Set
`line_width` to `Some(columns)` for soft wrapping. Each group is measured
using normalized flat spacing and Unicode scalar counts, independent of
existing soft breaks. The writer can break inside delimiters, after commas
and before comprehension clauses. It never splits a literal or adds punctuation
to fit a width. Comments, ungrouped expressions and indivisible tokens can
exceed this limit. Indentation uses four spaces per suite and hanging level.

## Bounds and failure

The formatter runs iterative passes on a checked file. The plan uses five
bytes per token and a stack of open delimiters. The optional map reserves
one pair of 8-byte spans per token. Separate calls share no mutable state.
For input size N and output size M, the passes take O(N + M) time, with
O(tokens + nesting) auxiliary storage beyond I-09 and the output.

`FormatError::Syntax` carries the original diagnostic including its spans and
resource code. Output byte and token budgets include generated whitespace.
Storage reservation failures, arithmetic overflow and output limits return
errors before any text or mapping becomes visible to the caller.

## Verification

Run `cargo test -p laylark-fmt` from `impl/`. The corpus test upgrades historical 0.1
fixture markers in memory. Production formatting requires the 0.2 marker.

The corpus test compares the original and formatted token streams, AST node
kinds and intervals in token order, decoded strings and bytes, normalized
names, numeric spellings and categories. It also checks idempotence at default
and 80-column settings and verifies the original diagnostics on rejected
files.
