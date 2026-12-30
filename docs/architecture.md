# Compiler architecture

```text
.fl text ┐
         ├→ lexer → parser → syntax tree → sema → FIR → LLVM IR → clang → object file ┬→ ld → executable
std.fl  ─┘                                             (flash build)                  │
                                                       (flash run, Apple silicon)     └→ loader → runs
```

| Part | File | Job |
|---|---|---|
| Lexer | `compiler/src/lexer.rs` | Tokens, including layout |
| Parser | `compiler/src/parser.rs` | Syntax tree (`ast.rs`); recovers at the next top-level item |
| Sema | `compiler/src/sema.rs` | Names, type inference, generic copies, expansion, reference counts, lowering |
| Types | `compiler/src/types.rs` | Type data and the inference table |
| FIR | `compiler/src/ir.rs` | Typed intermediate representation |
| Demand | `compiler/src/demand.rs` | Asks the library only for the parts of a value that are used |
| Unique | `compiler/src/unique.rs` | Moves the check that a list is not shared out of loops; finds lists that do not overlap |
| Ranges | `compiler/src/ranges.rs` | Proves that sums and products cannot overflow; at `-O2` and `-O3` |
| Backend | `compiler/src/backend/llvm.rs` | FIR to LLVM IR, and functions generated per type |
| Linking | `compiler/src/backend/link.rs` | Finds tools, caches, compiles, links |
| Diagnostics | `compiler/src/diag.rs` | Errors as text or JSON |
| Library | `stdlib/std.fl` | The part of the library written in FLASH; compiled with every program |
| Runtime | `runtime/flash_rt.c` | Text, maps, json, files, programs, failure messages |
| Powers | `runtime/powers.h` | A table for reading numbers exactly; compiled as the start of `flash_rt.c` |
| Patterns | `runtime/regex.c` | Regular expressions; compiled as the end of `flash_rt.c` |
| Check | `runtime/check.c` | Compares fast paths of the runtime with simple ways, on random input; run by the tests |
| Loader | `runtime/loader.c` | Runs an object file without linking it |
| CLI | `cli/src/main.rs` | The `flash` command |
| Screens | `stdlib/screen.fl` | Web pages through the DevTools protocol over a pipe; phones through `flash driver` |
| Videos | `stdlib/video.fl` | Draws with WebGL and encodes with WebCodecs in the browser; `ffmpeg` adds the sound |
| Drivers | `cli/src/driver/`, `drivers/` | `flash driver android` or `ios`; the messages are in `docs/drivers.md` |
| MCP server | `tools/mcp.fl` | `flash mcp`, written in FLASH |

Rules that keep the parts separate:

- Nothing before `backend/` knows about LLVM. A new backend needs only `ir::Program`.
- Problems in the user's program are `Diag` values. A panic in the compiler is always a bug.
- Output is deterministic: no order may come from hashing.

## FIR

A function is a graph of basic blocks. Temporaries are assigned once (SSA). Variables are typed memory
slots, as in clang's output for LLVM; LLVM turns them into SSA registers. Operations that can fail
carry a source position. `flash build x.fl --emit llvm` shows the result after translation.

Reference counts are explicit in FIR (`Retain`, `Release`). An operation either gives its result one
count or borrows it; `ir.rs` says which. Optimization is LLVM's work, except for what only FLASH can know:
see [ADR 0011](adr/0011-less-work.md).

## Values of the library's types

`str`, lists, maps and json are pointers to objects that start with a reference count and a length.
The layout is shared by `flash_rt.c` and `llvm.rs`. Code that depends on an element type, such as
releasing a list of structs, is generated the first time it is needed and passed to the runtime as a
callback where C has to loop.

## Expansion

A call that passes a function value is replaced by the body of the function, and calls of the function
value by its body. So are calls of library functions with untyped parameters. Failures inside library
code carry the position of the user's call. See [ADR 0007](adr/0007-expanded-function-values.md).

## The path of `flash run`

1. Hash the compiler, the source text and the options. If the cache has that program, run it.
2. Check and translate it, then run `clang -c`.
3. On Apple silicon, start the *runner*: the runtime and the loader, linked once per machine. It maps
   the object file into memory, applies relocations and calls `main`. Elsewhere, link and run.

The cache is `~/.cache/flash` (`FLASH_CACHE_DIR` changes it) and can be deleted at any time.
See [ADR 0008](adr/0008-run-without-linking.md).

## Differences from the first plan

The project brief proposed a folder per component (`safety/`, `optimizer/`, `package-manager/`, …).
We add a folder when there is code for it: empty ones suggest features that do not exist. `semantic/`
and `types/` are files in one crate because each is small.

`website/` is the home page. `website/build.py` fills it with the numbers from `benchmarks/`.
