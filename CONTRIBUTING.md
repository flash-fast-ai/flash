# Contributing

Start with [docs/architecture.md](docs/architecture.md). Then:

```sh
cargo test                                      # unit tests and all programs in tests/
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

## Rules for a change

1. Every feature or fix comes with a test. Most need only a `.fl` file:
   - `tests/pass/x.fl` with its output in `x.out`
   - `tests/fail/x.fl`, first line `# error: CODE @ line:col`
   - `tests/panic/x.fl`, first line `# panic: message @ line:col`
2. A change to the language also changes `specs/`. Open an issue first; include the source size and
   the effect on the grammar.
3. A decision that is hard to reverse gets a short record in `docs/adr/`.
4. Unfinished features report an error. They never pretend to work.
5. Performance claims come from `benchmarks/run.py` or another script in the repository.
6. A new dependency needs a reason that outweighs keeping the build free of them.

By contributing you agree that your work is licensed under the project's [license](LICENSE).
