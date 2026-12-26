# Laylark syntax acceptance

The crate implements [I-09](../../interfaces/I-09-syntax.md). The Laylark 0.2 interface describes
the parsed snapshots, generated syntax handles, coordinate queries and printer positions.

The regular syntax tests include all 2,369 S3 files with lossless CST round trips
and 1,177 files from prototype chapters 1, 3 and 4 and the converted V1 cases. The
[differential drivers](../../tools/difftest/drivers/syntax/README.md) document their provenance.
See [resolver input versions](tests/resolve_diff/README.md) for the offline
V1 source pack. The tests adapt old markers in memory and check expected language differences.
Generated-source tests reparse complete modules and compare normalized ASTs, exact literals,
ordered arguments and resolved exports. Editing tests check both sides of each replacement,
including CRLF, UTF-8 comments, grouping and token separation.

The mutation test uses four fixed xorshift64 seeds and 2,500 cases per seed. It inserts,
deletes, replaces and duplicates bytes and short sequences. It verifies ordered token
coverage, tree leaves and original output. Every mutation goes through syntax validation,
and the accepted modules also go through name resolution. A per-seed fingerprint records
the mutated bytes, token kinds and ranges, and primary diagnostics for `record_equal!`.

## Scaling baseline

From `impl/`, run this command with the Rust toolchain used by `xtask` and Node available.
The toolchain argument below is for the Windows GNU build.

```powershell
python -I -B tools/difftest/drivers/syntax/profile.py --toolchain 1.97.1-x86_64-pc-windows-gnu
```

The driver builds the release test executable for native and `wasm32-wasip1`. It runs the
1×, 2× and 4× sizes for each input family. Every fresh process builds one source snapshot
and runs eight parses with grammar validation and a streaming CST round trip per parse.
The CSV reports median wall time, CPU time, throughput and peak resident memory across
five processes. Times include process startup, input assembly and, for Wasm, Node and
module startup. Peak memory is for the entire process. The CST used bytes column counts
only the retained token, node and child arrays. It excludes spare capacity, source bytes,
the AST, diagnostics and the lazy editor index.

S3 follows the original large-file generator's selection and group order using the frozen S3
fixture. The largest input has 3,000,052 bytes and 1,372,755 lossless tokens. The profile
explicitly raises the token budget to two million. The ordinary scale test also checks the
large input on both targets, bounds CST and AST item growth between sizes, and checks that
4,096 unmatched opening brackets abort at the nesting limit with the original source intact.

Measured on an Intel Core i7-12700KF under Windows with Rust 1.97.1 and Node 24.14.1.
CPU times are the 1× / 2× / 4× medians for eight passes. Throughput and peak memory
use the 4× case. The 4× nested case has 2,000 lines at depth 64.

| Input | Bytes at 4× | CST used bytes at 4× | Native CPU ms | WASI CPU ms | Native / WASI MB/s | Native / WASI peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| S3 synthesis | 3,000,052 | 28,432,172 | 297 / 531 / 1,078 | 359 / 625 / 1,016 | 22.18 / 25.56 | 77.38 / 142.08 |
| Flat list | 480,047 | 7,680,348 | 47 / 94 / 156 | 125 / 172 / 250 | 24.30 / 17.02 | 27.16 / 85.16 |
| Nested lists | 268,035 | 7,408,188 | 63 / 109 / 234 | 172 / 219 / 281 | 9.65 / 7.88 | 28.42 / 84.09 |
| Long string line | 2,880,048 | 308 | 16 / 31 / 63 | 94 / 109 / 156 | 397.15 / 137.33 | 12.29 / 67.16 |
| Dense comments | 1,260,035 | 4,000,188 | 31 / 63 / 109 | 141 / 156 / 188 | 80.42 / 69.38 | 17.25 / 76.33 |

The S3 CST grows from 7.31 to 28.43 MB as the input grows from 0.75 to 3.00 MB.
The long-line CST holds 15 tokens and three nodes at every size. Its source and decoded
string account for the input-dependent storage. Process startup is a larger share of the
short WASI runs, so the automated growth checks use arena counts.

The CST lexer and group builder consume source bytes and token events in order. Each
token and child edge is emitted once. The parser appends AST entries as it consumes
syntax. Flat lists grow through amortized vector appends, and long strings and comments
are scanned by byte range. Deep paths have explicit nesting limits. The editor index is a
separate linear pass over the existing CST, built only for parent or trivia queries.
