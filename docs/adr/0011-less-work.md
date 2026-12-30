# 0011: Leave out work that the program cannot notice

**Status:** accepted; implemented in 0.2.

## Problem

Blood was faster in eight of the nine tests in `benchmarks/blood/`. Profiles showed work that nothing
needed: overflow checks that can never fail, JSON members that nobody reads, copies of lines that become
numbers, calls for each small list, and tries to match a pattern where none can start.

## Decision

What a program does stays the same, including where and why it stops. We leave out only what we can prove.

- **Ranges** (`ranges.rs`): intervals of whole numbers, followed through loops, conditions and calls. If a
  result always fits, the operation has no check, and LLVM may use vectors.
- **Demand** (`demand.rs`): which members of a `json.parse` result can the program look at? The runtime gets
  a description of them. It checks all of the text and builds only those. If the text is wrong, it is read
  again in full, so the message is the same. A line that is only read as a number is read in place.
- **Lists that do not overlap** (`unique.rs`): a list that was made unique before a loop shares no memory
  with the others in it. LLVM is told so, and at `-O3` it joins four rounds of an outer loop
  (`-enable-unroll-and-jam -allow-unroll-and-jam`; both are needed). LLVM drops these facts when the
  function is placed inside another loop, so such functions are not inlined.
- **Small lists**: optimized code takes a block from the lists of ADR 0009 without a call.
- **Text**: the runtime looks at 16 to 64 bytes at a time for line ends, plain ASCII and the beginnings of a
  match. A table of states, made while matching, answers "surely no match here" before the exact engine runs.

## Alternatives

- *Turning checks off for speed*: `docs/adr/0005-checked-arithmetic.md` rules that out.
- *Fixed-size arrays in the language*: more to learn. Variables do the same for a few values.
- *Linking the runtime into the program before optimizing*: would inline more, but every build would compile
  the runtime again.

## Tried without gain

Other thresholds for LLVM's vectorizer, 60 orders of the statements in nbody, reading files in pieces, and
one call for finding a line and reading its number (2 %).

## Consequences

- Against Blood: faster in six tests, level in three. Compile time and size did not change measurably.
- The runtime is harder to read. `runtime/check.c` compares each fast path with a simple way to do the same,
  on random input and with memory checks. It found an old mistake in the engine for very large texts.
- That engine is still not exact for repeats of something that can be empty, as in `(a?)*`: a match may end
  elsewhere or a group may hold other text. It runs only if a text needs more than 8 MB of marks.
