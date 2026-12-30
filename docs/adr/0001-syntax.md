# 0001: Syntax

**Status:** accepted for 0.1; measured again before 1.0.

## Decision

Start from the examples in the project brief and settle what they leave open.

| Question | Decision | Why |
|---|---|---|
| Blocks | `=>` and indentation; no braces | One form for one-line and longer bodies. Offering braces as well would give two styles |
| Mutable variables | `mut x = 0`, not `let mut` | Shorter, and the difference shows in the first word |
| Return type | `fn f(a: i64): i64 =>` | `:` always means "has type"; `->` beside `=>` is easy to confuse |
| Parameters without a type | Generic, one copy per use | Makes `fn add(a, b) => a + b` from the brief work for every number type |
| Default integer | `i64` | Native speed on 64-bit machines and overflows less often than `i32` |
| Conversion | `i32(x)` | Same form as creating a struct |
| Comments | `#` | One character |
| Text with values | `"{x}"`, no prefix | A prefix is easy to forget; literal braces are rare |
| Early return | `ret` | Rare, because the last expression is the result |
| Calls | Parentheses required | `print x` would make `f -1` ambiguous |
| Chained comparisons | Error | `a < b < c` means different things in C and Python |

## Consequences

- Errors in generic functions appear at the call. Notes point to it. Public functions of packages
  will need written types, so that their interface does not depend on their body.
- We are not the shortest. Python is shorter on our programs and Swift on some of them
  (benchmarks/RESULTS.md). Much of the difference is `fn main() =>`, which they do not need, and
  `=>` after `else`.
- Ideas to measure next: statements at the top level instead of `main`; `else` without `=>`.
