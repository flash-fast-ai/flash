# FLASH

## What this is
An original programming language and its compiler (Rust, no dependencies; LLVM through `clang`).
Public repo `flash-fast-ai/flash`. The website is `website/`; `website/publish.sh` opens a pull request that puts it online.

## Commands
- Build: `cargo build --release` → `target/release/flash`
- Try: `cargo run -q -- run examples/hello.fl`
- Test: `cargo test`
- Web tests need a browser of the Chrome family and are skipped without one
- Lint / format: `cargo clippy --all-targets -- -D warnings`, `cargo fmt`
- Benchmarks: `python3 benchmarks/run.py > benchmarks/RESULTS.md`

## Structure
- `compiler/src/` — lexer → parser → sema → ir → backend (see `docs/architecture.md`)
- `cli/` — the `flash` command; `cli/tests/programs.rs` runs everything in `tests/`
- `stdlib/*.fl` — the library in FLASH, compiled with every program; functions of the C runtime are listed in `RT` in `sema.rs`
- `runtime/flash_rt.c` — compiled into every program; `regex.c` is its end; `loader.c` runs object files for `flash run`
- `tools/mcp.fl` — `flash mcp`; `skills/flash/SKILL.md` — `flash skill`, the page an AI reads
- `cli/src/driver/`, `drivers/` — phone drivers; the messages are in `docs/drivers.md`
- `website/install.sh` — the installer; `.github/workflows/release.yml` builds what it downloads when a tag `v*` is pushed
- `specs/` — the language as implemented; `docs/adr/` — decisions

## Conventions
- Follow `CONTRIBUTING.md`. Language changes update `specs/` and `SKILL.md` in the same change.
- Never claim a speed or size that `benchmarks/` does not show.

## Gotchas
- `Trap` numbers in `backend/llvm.rs` must match the table in `flash_rt.c`.
- `flash` code blocks in the README and specs are compiled by the tests; use `text` for planned syntax.
- After an intended change to JSON output, regenerate `tests/json/unknown_name.json`.
