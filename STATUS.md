# Status

- **Goal:** the language an AI reaches for to get things done with tools: short, native speed, memory
  safe, and quick from edit to output. Open source.
- **State (2026-12-30):** 0.2.0 on `main`. Language, JSON, regular expressions, MCP, web
  pages, iOS simulators, Android emulators and narrated 3D videos work. Tested on macOS arm64 and, by CI, Linux.
  Public at `flash-fast-ai/flash`; website https://flash-fast-ai.github.io/.
- **Measured:** `benchmarks/RESULTS.md`, `benchmarks/agent/RESULTS.md`, `benchmarks/blood/RESULTS.md`.
  Against Blood 0.0.27, FLASH is faster in six of
  nine tests and level in three (nbody, mandelbrot, floats).
- **Next:** enums, `match` and programs of several files.
