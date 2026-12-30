# 0009: Small blocks come from our own lists

**Status:** accepted; implemented in 0.2.

## Problem

Programs that make many small texts, lists and json values spent much of their time in `malloc` and
`free`. A block of the C library also has to find out its own size when it is freed.

## Decision

Blocks of up to 256 bytes come from one list of unused blocks for each multiple of 8 bytes
(`block`, `unblock` and `reblock` in `runtime/flash_rt.c`). Whoever frees an object knows its size: the
capacity times the size of an element. Larger blocks still come from `malloc`.

## Alternatives

- *Another allocator as a library*: a dependency, and larger executables.
- *Freeing everything at the end*: long-running programs, such as MCP servers, would grow.

## Consequences

- Building and dropping trees takes about a third of the time it took before; json and lines of text gain too.
- Memory of small blocks is reused for blocks of the same size, but never given back to the system.
- The lists are not safe for threads. When FLASH gets threads, each needs its own.
- Memory checkers do not see inside the 64 kB chunks. To look for mistakes, compile the runtime with
  `SMALL = 0` and the program at `-O0` or `-O1`: optimized programs use the lists without a call
  (`blocks` in `compiler/src/backend/llvm.rs`, which must agree with the sizes here).
