# Everyday AI tasks, FLASH and Python

```sh
cargo build --release
uv run --with tiktoken --with playwright --with mcp benchmarks/agent/run.py > benchmarks/agent/RESULTS.md
```

Every pair prints the same output. The Python programs are written as a good Python programmer
would, with the usual library for the task.

## Blood

`blood/` has six of the tasks in [Blood](https://github.com/anomalyco/blood) 0.0.26, written by an AI
that read Blood's own guide and was asked for the best short version. `web` is missing because Blood has
no way to control a browser. `mcp_server` would probably be shorter with Blood's `mcp` package, which
could not be downloaded in our sandbox. Blood's own guide: 5836 tokens. Blood's times include about 14 ms for that sandbox.

## Limits

- Seven tasks, chosen and written by the authors of FLASH. Three of them (`web`, `mcp_client`,
  `mcp_server`) use things that FLASH has built in and Python has in libraries.
- Models already know Python. FLASH costs the tokens of its guide once in every session, so it
  saves tokens only after enough programs, or enough avoided retries.
- Tokens to write a program are not all tokens: reading output, errors and retries count too.
- Times include starting the interpreter or compiling, and depend on the computer's load.
