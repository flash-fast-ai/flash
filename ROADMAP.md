# Roadmap

Order, not dates. A box is checked only when the feature works and has tests.

**1. Language**
- [x] Inference, generic functions, structs, function arguments, optionals with `?`, `!` and `??`
- [x] Text, lists, maps, JSON
- [x] Regular expressions in linear time (no look-around; classes are ASCII)
- [x] Memory without a collector: counted values, copied on write
- [x] `test` blocks
- [ ] Enums and `match`
- [ ] Several files
- [ ] Functions stored in variables
- [ ] Threads and structured concurrency

**2. For AI**
- [x] The language in one page, `flash skill`
- [x] Errors with codes, positions and fixes, as text and JSON; `flash fix`
- [x] MCP server and client
- [x] Examples for Blender, Remotion, HyperFrames
- [x] Web pages through a browser of the Chrome family
- [x] Narrated 3D videos
- [x] iOS simulators
- [x] Android emulators
- [ ] Android and iOS devices (Android ones should work, but are not tested)
- [ ] New tabs, and frames from other sites
- [ ] A measured comparison of how often models get programs right in FLASH and in other languages

**3. Compiler**
- [x] LLVM, `-O0` to `-O3`; `run` without linking or starting `clang` again for unchanged programs
- [x] Linux confirmed by CI
- [x] Check once before a loop that a list is not shared, instead of at every write (nested lists)
- [x] Remove overflow checks proven unnecessary
- [ ] Debug information
- [ ] `flash fmt`

**4. Ecosystem:** packages, linter, language server, debugger support
**5. Platforms:** Windows, WebAssembly, then GPU
**6. Self-hosting**
**7. Stable 1.0**
