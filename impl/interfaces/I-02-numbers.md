# I-02 Exact numbers

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W02, crate `laylark-num` (layer L2; depends on `laylark-diag` and `dashu`) |
| Users | W03 (geometry), W05 (evidence), W11 (layout), W14 (literals), W15 (evaluation) |
| Machine-readable part | `crates/laylark-num/src/lib.rs` and its modules |
| Design sources | toolchain.md 2.2, 8.3; spec 2.2, 2.3.2, 1.2.2, 3.6.2, 6.4.6, E.1, F.1.3; smoke test S2 |
| Stub | none needed: everything below is implemented and tested |

## 1. The type

`Num` is an exact rational `p/q`, reduced, with `q > 0`; an integer is `q = 1` (spec 2.2.1).
There is no float anywhere. `bool` is not a number: the evaluator keeps them apart (2.1.6).

Representation (F.1.3), private to the crate:

| Form | Holds |
| --- | --- |
| `Small(i64)` | every integer that fits in `i64` |
| `Big(Arc<IBig>)` | an integer outside `i64` |
| `Ratio(Arc<RBig>)` | a non-integer, reduced, denominator > 1 |

- Every result is folded back to the smallest form. So each value has exactly one form, and
  equality, ordering and hashing work on forms directly.
- Every operation tries the `i64` path first, with checked arithmetic, so an overflow falls
  through. Then it tries big integers when both operands are integers, and big rationals
  otherwise.
- The backend is `dashu` (S2: 1.8 times faster than `num` on integers and about 3 times faster
  on rationals, the same on wasm32). No `dashu` type appears in the interface, so the backend
  can change without touching users.

## 2. Operations

| Spec | Method | Errors |
| --- | --- | --- |
| 2.2.5 `-x`, `+ - *` | `neg`, `add`, `sub`, `mul`; operators on references (`&a + &b`, `-&a`) | none |
| 2.2.5 `/` | `div` | `DivisionByZero` |
| 2.2.5 `//`, `%` | `floor_div`, `rem` (remainder has the sign of the divisor) | `DivisionByZero` |
| 2.2.5 `**` | `pow(exp, max_bits)` | `NotIntegerArgument`, `DivisionByZero` (`0 ** -n`), `TooLarge` |
| 2.2.5 `~ & \| ^` | `bit_not`, `bit_and`, `bit_or`, `bit_xor` | `NotIntegerOperand` |
| 2.2.5 `<< >>` | `shl(n, max_bits)`, `shr(n)` | `NotIntegerOperand`, then `NegativeShift`; `TooLarge` |
| 2.2.6 | `Eq`, `Ord`, `Hash`; `abs` | none |
| 2.2.8 | `floor`, `ceil`, `trunc`, `round_half_up`; `floor_to`, `ceil_to`, `trunc_to`, `round_to` (grid) | `GridNotPositive` for grid methods |
| Laylark 0.1 fixed-point output | `fixed_decimal_string(digits)` | `TooManyDecimalDigits` |
| 6.4.6, A.3 | `sqrt_floor_to`, `sqrt_ceil_to` (grid) | `NegativeSqrt`, then `GridNotPositive` |
| 2.2.9 | `parse_int(s, base)` | `BadBase`, `BadIntString` |
| 1.2.2, 2.2.4 | `from_literal(text, max_bits)` | `BadLiteral`, `TooLarge` |
| 2.3.2 | `Display`: the canonical text | none |
| E.1 | `to_exact() -> laylark_diag::Exact`; `From<&Num> for laylark_diag::Value` | none |

The remaining items are listed by purpose:

- **Constructors and predicates:**
  - constructors include `From<i32/i64/u32/u64/i128>` and `Num::ratio(p: i64, q: i64)`.
    For arbitrary-precision operands, construct two `Num` values and use `Num::div`.
  - constants: `ZERO` and `ONE`;
  - predicates: `is_integer`, `is_zero`, `is_negative`, `is_positive` and `signum`.
- **Parts and sizes:**
  - `to_i64` returns a value only for an integer in range;
  - `numerator` and `denominator`;
  - `bit_size` is the larger bit length of `|p|` and `q`, the measure of the resource limit
    (3.6.2). Zero has `bit_size() == 0`.
- **Errors:** `NumError::code()` gives the diagnostic code:
  - `E2-1` for `DivisionByZero`;
  - `E2-2` for `NotIntegerOperand`;
  - `E2-3` for `NotIntegerArgument`, `NegativeShift`, `GridNotPositive`, `NegativeSqrt`
    and `TooManyDecimalDigits`;
  - `E2-10` for `BadBase` and `BadIntString`;
  - `E1-2` for `BadLiteral`;
  - the resource code `limit:number-size` for `TooLarge`.

  The caller adds the message, location and context. It reports `BadLiteral` as `E1-2`
  and `TooLarge` as an I-00 resource abort with code `limit:number-size`.
- **Literal forms:** `from_literal` accepts exactly the literal forms of 1.2.2:
  - decimal `0` or `[1-9][0-9]*`;
  - `0x`/`0o` integers;
  - decimals `d.`, `.d`, `d.d` and `dE±k`.

  It refuses `0b`, `_` and leading zeros of unprefixed integers. W14 retains the token
  spelling and supplies its location when converting the value.
- The evaluator owns `name_num` (11.1.2) and integer `%d`/`%x` formatting (2.3.3).
  It uses `Display` and `to_i64` from this crate.

### Laylark 0.1 additions to v1

- `Num::trunc(&self) -> Num` rounds toward zero. It takes the floor for nonnegative
  values and the ceiling for negative values.
- `Num::trunc_to(&self, grid: &Num) -> Result<Num, NumError>` applies the same rule
  in multiples of the grid. A zero or negative grid returns `GridNotPositive`.
- `Num::fixed_decimal_string(&self, digits: u32) -> Result<String, NumError>` computes
  `k = floor(x * 10^digits + 1/2)` exactly, including ties toward positive infinity.
  It prints the signed decimal value of `k / 10^digits` with exactly `digits`
  fractional digits, using ASCII digits and a decimal point only when `digits > 0`.
  There is no grouping or exponent. Zero has no sign, so `-0.005` at two places
  gives `0.00`. Canonical `Display` and E.1 text are unchanged.

The crate exports `FIXED_DECIMAL_MAX_DIGITS: u32 = 1000`. Larger precisions return
`TooManyDecimalDigits` before allocating the scale or output. Scaling is private
to formatting and may exceed the evaluator's number limit. Temporary storage
grows with the input bit length and the requested precision. No state is shared
between calls. The evaluator must check the original argument before narrowing
it to `u32`.

## 3. Limits (spec 3.6.2)

- **Up-front checks.** Powers, left shifts and literals take `max_bits`. They return
  `TooLarge` before allocating a big value when the input proves it would exceed the limit.
  - `**` refuses when `(bit_size(x) - 1) * |n| >= max_bits` for bases other than 0, 1 and -1.
  - `<<` refuses when `bit_size(x) + n > max_bits`.
  - A literal checks its significant digits in radix 8, 10 or 16. For a decimal it also
    checks the scale and mantissa before joining or parsing the digits. It accounts for
    trailing zeroes and possible reduction by factors of 2 or 5.
- **Afterwards.** A successful `from_literal` or `pow` result at a positive limit satisfies `bit_size() <= max_bits`.
  The evaluator checks reduced results against its inclusive limit (`DEFAULT_NUMBER_BITS`,
  333 by default, configurable with `--max-number-bits`). Exact temporaries may be wider.
  Exceeding the limit is a resource abort (`limit:number-size`).
  In basic rational arithmetic, operands of at most `k` bits can produce up to `2k + 1`
  bits. Addition or subtraction can add a bit when combining the cross-products. For
  example, `7/6 + 7/5 = 77/30` goes from two 3-bit operands to a 7-bit result.

## 4. Memory and parallelism

- A `Num` is 16 bytes: a tag plus an `i64` or a pointer.
- Big values sit behind an `Arc`, so a clone never copies digits, and a value of a frozen cell
  argument can be shared between threads.
- Integers that fit `i64` never allocate. That covers almost every coordinate in dbu and every
  loop counter (F.1.3).
- No global state, and every type is `Send + Sync`. Parallel generations compute independently.
- `Hash` serves in-process tables. For big values it depends on the platform's word size.
  Persist canonical text or the E.1 object for cross-target interchange.

## 5. Agreement with the prototype

- **Spec tests.** `tests/ch02.rs` ports the number part of `prototype/tests/test_ch02_values.py`,
  case by case.
- **Kept vectors.** `tests/difftest.rs` evaluates the difference vectors of
  `impl/tools/difftest/drivers/num/` and requires the prototype's text, character for character.
  - The driver uses the prototype's own literal reader, operators, builtins and printing.
  - The kept batch is 2047 expressions, 256 of them errors. It is also compared between the
    native and the wasm32 builds.
  - A batch of 50 047 random expressions (seed 7) also agreed when this draft was written.

## 6. Open before freezing

1. Comments from W03 and W11 on the operations they need. For example, they may want in-place
   operations or a borrowed view of `i64` coordinates for tight loops. These would be
   backward-compatible additions.
