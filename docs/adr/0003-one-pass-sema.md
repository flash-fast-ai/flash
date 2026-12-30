# 0003: Type checking and lowering in one pass

**Status:** accepted.

## Decision

`sema` walks the syntax tree once per function copy and produces FIR directly. Types in FIR may be
inference variables until the end; then postponed checks run and all variables are replaced.

## Alternatives

A separate typed tree between checking and lowering is easier to read, but it repeats every construct
of the language in one more data type and one more pass.

## Consequences

- Less code and memory. A generated file of 160 000 lines of 40 000 functions is checked in about 0.3 s.
- Decisions made while walking may use only what is known at that point. Field access therefore needs
  a known type on its left.
- Reference counting (0.2) is done in the same pass: it knows where each value is created and used.
- An editor needs types for incomplete code. If this pass cannot provide that, we revisit the choice.
