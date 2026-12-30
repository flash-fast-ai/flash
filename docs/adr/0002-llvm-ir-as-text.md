# 0002: LLVM through textual IR and clang

**Status:** accepted.

## Decision

The first backend writes LLVM IR as text and runs `clang` to optimize, assemble and link it.

## Alternatives

- **LLVM's C++ or C API:** avoids printing and parsing text, but every contributor must install or
  build a matching LLVM, and the API changes between releases.
- **Cranelift:** a Rust library that generally compiles faster than LLVM and produces slower code. A
  good second backend for development builds.
- **C as output:** signed overflow and aliasing rules in C differ from FLASH's.

## Consequences

- No Rust dependencies, and any recent clang works, including Apple's.
- Starting clang dominates compile time: about 90 ms for a small program, against well under 1 ms in
  our own code. About 35 ms of it is compiling the C runtime again each time. Caching the compiled
  runtime is the next step; a fast development backend comes later.
- The IR uses opaque pointers and `memory(...)` attributes, so clang 16 or later is required. We have tested only Apple clang 21.
