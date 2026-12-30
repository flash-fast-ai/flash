<div align="center">

<img src="docs/assets/flash.svg" alt="FLASH" width="820">

**Write less. Run fast. One small language for everything your AI does.**

[Website](https://flash-fast-ai.github.io) · [Get started](#get-started) · [Examples](#examples) · [Speed](#speed) · [Language](specs/language.md) · [Roadmap](ROADMAP.md)

<a href="website/flash.mp4"><img src="docs/assets/video.gif" alt="Lightning forges the word FLASH above the Earth; then Saturn, a web page with two phones, and token counts as towers" width="820"></a>

<sub>Made by FLASH itself, from [one file](website/showcase.fl). [▶ Watch it with sound](website/flash.mp4)</sub>

</div>

> [!WARNING]
> **FLASH 0.2 is early, and the language still changes.**
> Not there yet: programs of several files, enums, `match` and threads. Do not use it in production.

FLASH is a compiled language for AI agents. Programs are short like scripts and run as native code.

- **Few tokens.** Six everyday programs take 375 tokens in FLASH, 515 in Python and 1,426 in Blood. The whole language fits in a guide of 1,234 tokens.
- **No waiting.** A changed small program shows its result in about 18 ms, compiling included.
- **One tool for every screen.** The same functions fill, tap, read and take pictures in web pages, Android emulators and iOS simulators.
- **3D videos with a voice.** Planets, camera flights, captions and music, saved as MP4.
- **MCP in two lines.** Write a server, or use anyone else's.
- **Safe by default.** Overflow, a bad index or a missing key stops the program and says where. Memory is automatic, without a garbage collector.
- **Repairs itself.** `flash fix` corrects common mistakes, including habits from Python, JavaScript, Rust, Go and Swift.

## Get started

Paste this into your AI coding agent (Claude Code, Codex, Cursor, ...):

```text
Set up FLASH from https://github.com/flash-fast-ai/flash and read its skill.
```

Or run this in a terminal yourself:

```sh
curl -fsSL https://flash-fast-ai.github.io/install.sh | sh
```

This installs FLASH in `~/.flash` and its skill in `~/.claude/skills` for Claude and `~/.agents/skills` for
Codex, Cursor, Gemini and Copilot. Start a new session of your agent, and it knows FLASH in every project: "Use FLASH to test the
sign-in page at localhost:3000." Run the same line again to update.
To remove FLASH, delete `~/.flash`, `~/.cache/flash` and the `flash` folders with the skill.

> **For AI agents:** run the line above, then `~/.flash/bin/flash skill` and read what it prints. If it says
> that `clang` is missing, tell the user the command it shows. Until a new terminal is open, call FLASH as
> `~/.flash/bin/flash`.

| Platform | Needs |
|---|---|
| macOS 13 or newer on Apple silicon | `xcode-select --install` |
| Linux x86-64 and arm64 (glibc 2.35+) | Clang 16+ |

Some parts use programs you may already have: web pages and videos need a browser of the Chrome family,
videos also `ffmpeg`, Android the Android SDK, and iOS needs Xcode.

| Other ways | Command |
|---|---|
| The skill for one project only | `flash skill install my-project` |
| As an MCP server | `claude mcp add flash -- flash mcp` (example for Claude Code) |
| A chat that runs no commands | paste the output of `flash skill` |
| From source, with [Rust](https://rustup.rs) 1.85+ | `git clone https://github.com/flash-fast-ai/flash && cd flash && cargo install --path cli` |

## Examples

### Add up JSON

No types to declare and nothing to import. A missing key starts at zero.

```rust flash
let orders = json.parse("""[
    {"who": "ann", "price": 20.5, "paid": true},
    {"who": "bob", "price": 12, "paid": false},
    {"who": "ann", "price": 4.25, "paid": true}
]""")!

mut totals = [:]
for o in orders =>
    if o.paid => totals[o.who] += o.price
for who, sum in totals => print("{who}: {sum:.2f}")
```

It prints `ann: 24.75`.

### Test a login page

Every step waits for what it needs, so there is no `sleep`. For a phone, start with `android.open(...)`
or `ios.open(...)` instead; the rest stays the same.

```rust flash
let p = web.open("http://localhost:3000")!
p.fill("Email", "ann@example.com")
p.fill("Password", "secret")
p.tap("Sign in")
print(p.see("Welcome")!.text)
p.shot("page.png")
```

### Write an MCP server

This is the whole server. Your AI can call `add` right away.

```rust flash
fn handle(name, a) => a.a + a.b
mcp.serve("calc", [tool("add", "Add two numbers", ["a": "number", "b": "number"])], handle)
```

### Make a narrated 3D video

<img src="docs/assets/mars.jpg" alt="Mars with craters, a title and a caption" width="560">

The computer's own voice reads the text, and the captions follow it. An AI that had never seen FLASH read
the guide and made [this one about the solar system](website/video.mp4).

```rust flash
mut v = video.new(1280, 720)
v.scene("This is Mars. Its year has six hundred and eighty-seven days.", """
  paint("mars", "rock", ["#7a3219", "#d08050"]);
  background("#05060c", "#0b0f1e"); stars(); lamp(-6, 3, 6);
  camera([0, 0.3, 6 - ease(t, 0, d, 0, 1)], [0, 0.1, 0]);
  ball({at: [0, 0, 0], size: 2, turn: [0, t * 0.3, 0], paint: "mars", air: "#ff9a6a"});
  title("Mars", {y: 0.1, alpha: ease(t, 0.5, 1)});
""")
v.save("mars.mp4")
```

### Find a mistake with a test

`page_count` forgets the last page when it is not full.

```rust flash
fn page_count(rows: i64): i64 => rows / 25

test "all rows fit on the pages" =>
    for rows in 0..1000 =>
        assert(page_count(rows) * 25 >= rows, "{rows} rows do not fit")
```

`flash test` answers `FAIL all rows fit on the pages`, with both values and the place in the file.

[More examples](examples/tools) drive Blender, Remotion and HyperFrames.

## Speed

<p align="center">
  <img src="docs/assets/tokens.svg" alt="Tokens to write the same six programs: FLASH 375, Python 515, Blood 1,426" width="49%">
  <img src="docs/assets/wait.svg" alt="Milliseconds from a change to its output: Python 17, FLASH 18, C 390, Rust 410, Go 450" width="49%">
</p>

Nine tests from the site of [Blood](https://github.com/anomalyco/blood), another language for AI agents.
FLASH is faster in six and level in three. Milliseconds, less is better:

| Test | FLASH | Blood | C | Python |
|---|--:|--:|--:|--:|
| Matrix norm | **76.0** | 166.5 | 167.6 | 25,630 |
| Search a 45 MB log | **27.7** | 70.9 | – | 91.6 |
| Trees of small objects | **79.8** | 94.1 | 247.9 | 922.2 |
| Pattern in that log | **27.3** | 30.1 | – | 278.4 |
| 17 MB of JSON | **21.3** | 22.0 | – | 171.6 |
| Flipping numbers | **145.3** | 149.2 | 175.5 | 2,934 |
| Read 2 million numbers | 44.5 | 45.0 | – | 521.4 |
| Planets | 118.1 | 118.8 | 117.9 | 12,484 |
| Mandelbrot | 684.8 | 683.2 | 680.5 | 61,124 |

One computer (Apple M3 Max), and we wrote many of the programs ourselves. C is faster in some of our other
tests. Everything is there to check: [next to Blood](benchmarks/blood/RESULTS.md),
[everyday AI tasks](benchmarks/agent/RESULTS.md), [next to C, C++, Rust, Go, Swift, Java and Python](benchmarks/RESULTS.md).

## Batteries included

No packages to choose and nothing to download.

| Area | What you get |
|---|---|
| Data | `json`, text, lists, maps, regular expressions in linear time |
| Screens | `web`, `android`, `ios`: fill, tap, swipe, read, wait, take pictures |
| Video | 3D shapes, planets, light and shadow, camera flights, voice, captions, music |
| AI tools | MCP client and server |
| System | files, HTTP requests, any command, long-running programs, time limits |

### Tools

| Command | What it does |
|---|---|
| `flash run app.fl` | Compiles and runs |
| `flash build app.fl -O3` | Makes a small executable |
| `flash check app.fl --json` | Explains errors, with fixes, for people or programs |
| `flash fix app.fl` | Applies those fixes |
| `flash test app.fl` | Runs the `test` blocks |
| `flash skill` | Prints the guide for an AI |
| `flash mcp` | Serves all of this over MCP |

## Repository

| Folder | Contents |
|---|---|
| [`examples/`](examples) | Small programs |
| [`specs/`](specs) | The [language](specs/language.md), its [memory model](specs/memory-model.md) and [grammar](specs/grammar.md) |
| [`stdlib/`](stdlib) | The library, written in FLASH |
| [`compiler/`](compiler), [`runtime/`](runtime) | The compiler in Rust, the runtime in C; [how they work](docs/architecture.md) |
| [`skills/flash/`](skills/flash/SKILL.md) | The guide for AI agents |
| [`benchmarks/`](benchmarks) | Programs and results |
| [`docs/adr/`](docs/adr) | Why things are as they are |

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md). FLASH is licensed under
[Apache-2.0 with the LLVM exception](LICENSE). Programs you compile with it carry no license conditions from it.
