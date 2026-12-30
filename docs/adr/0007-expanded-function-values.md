# 0007: Function values are expanded, not stored

**Status:** accepted; implemented in 0.2.

## Decision

`x => ...` and function names can only be passed as arguments. A function that receives one is expanded
at the call, and the function value where it is called. The same is done for library functions with
untyped parameters.

## Alternatives

- *Closures as objects* can be stored and returned. They need a heap object, an indirect call, a type
  syntax for functions, and rules for captured `mut` variables that outlive their block.
- *One copy per function value* (as Rust and C++ do) needs a type for each and leaves the inlining to
  LLVM. Expansion does it in the compiler and lets the body use the surrounding variables directly.

## Consequences

- `map`, `filter` and `sort_by` cost the same as a loop written by hand, also at `-O0`.
- Captured variables can be read and changed safely, because the function value cannot outlive them.
- Callbacks cannot be kept in a struct or list. A program can branch on data instead.
- A function that receives a function value cannot call itself, and expansion is limited to 64 levels.
- Each call adds code. This matters only for large functions called in many places.
