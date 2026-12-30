# 0008: `flash run` does not link

**Status:** accepted; implemented in 0.2 for macOS on Apple silicon.

## Problem

macOS checks every new executable the first time it runs. On our machine that took about 270 ms, many
times longer than compiling a small program. An edit-and-run loop always runs a new executable.

## Decision

`flash run` and `flash test` compile to an object file. A runner, which contains the runtime and is
linked once per machine, maps the object file into memory, applies its relocations and calls `main`
(`runtime/loader.c`). `flash build` still links a normal executable.

## Alternatives

- *A dynamic library*, loaded by the runner: still needs the linker, and is a new signed file too.
- *An interpreter for development*: a second implementation that can disagree with the first.
- *LLVM's JIT*: needs the LLVM libraries, against [ADR 0002](0002-llvm-ir-as-text.md).

## Consequences

- Edit to output of a small program takes about 18 ms instead of 320 ms.
- About 200 lines of C that depend on the object file format. If the runner does not work on a machine,
  `flash` notices when it first builds it, and links instead.
- Other systems keep the normal path. Linux has no such check, so linking costs less there.
- Debuggers do not see the program's symbols under `flash run`; use `flash build`.
