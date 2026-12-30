# 0004: Value semantics with reference counts and copy on write

**Status:** accepted; implemented in 0.2. Replaces the first version, which planned moves, `.copy()`
and `own` parameters.

## Decision

Memory safety comes from *mutable value semantics*: variables never share mutable data, and borrowing
exists only as a way to pass parameters. Heap values are reference counted and copied when they are
changed while shared. Rules: [specs/memory-model.md](../../specs/memory-model.md).

## Why the plan changed

The first plan made every costly copy visible: assigning would move, and a second use would need
`.copy()`. FLASH is meant to be written by AI models as well as people. Each such rule is one more
error to make and repair, and none of them makes the program safer. With counts, `let b = a` is always
correct, and values never form cycles, so nothing leaks.

## Alternatives

| Approach | Why not |
|---|---|
| Ownership with stored references (Rust) | Most flexible, but needs lifetime annotations and is hard to learn; both conflict with short syntax |
| Moves with explicit copies | Shows costs, but adds errors that only concern speed |
| Tracing garbage collector | Unpredictable pauses and memory use; excluded by the project goals |
| Regions only | Good for groups of objects, awkward for single values |

[Swift](https://docs.swift.org/swift-book/documentation/the-swift-programming-language/classesandstructures/)
uses copy on write for its collections. [Hylo](https://docs.hylo-lang.org/language-tour/functions-and-methods)
explores value semantics without counts, as described in
[Native Implementation of Mutable Value Semantics](https://arxiv.org/pdf/2106.12678).

## Consequences

- No lifetime syntax, no moves, no manual copies.
- Counting has a cost. Parameters are borrowed, and expression results are handed over, to avoid most
  of it. Elements that are plain numbers are never counted.
- An accidental copy of a large value is possible and not visible in the source.
- Threads will need a plan: counts are not atomic.
