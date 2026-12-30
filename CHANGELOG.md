# Changelog

## 0.2.0 (unreleased)

- Text, lists, maps, `json`, optionals (`T?`, `?`, `!`, `??`, `if let`) and function arguments.
- `x ?? ret ...` and `x ?? panic(...)`; after `if x == none => ret`, `x` is a plain value.
- `json` converts by itself where a number, text, `bool`, list or map is needed; operators work on it.
- `{x:.2f}`, `{n:5}`, `{s:<10}`, `{s:>10}` and `{n:05}` in text; `sorted(xs, key)`.
- Regular expressions: `re.test find all replace split`, in linear time.
- Memory is managed by counting references; values are copied when a shared one is changed.
- Statements at the top level are the program. Constants, `test` blocks.
- Library: text, lists, maps, numbers, files, programs, HTTP, MCP client and server.
- Screens: `web` drives a browser of the Chrome family; the same functions for `android` and `ios`.
- Videos: `video` makes narrated MP4 files with 3D, titles, captions and music from a browser and `ffmpeg`.
- Commands `test`, `fix`, `skill`, `mcp`, `driver`; `-` reads a program from standard input.
- `flash run` starts programs without linking, and unchanged programs without compiling.
- `flash fix` repairs habits from Python, JavaScript, Rust, Go and Swift.
- A literal negative index, such as `xs[-1]`, is a compile error.
- Endless recursion stops with a message.
- One line installs FLASH and its skill, without Rust: `website/install.sh`.
- `flash skill install` puts the guide where Claude, Codex, Cursor, Gemini and Copilot look for skills.
- `write_bytes`; faster loops that change lists, faster JSON, numbers, small objects and lines of text;
  smaller executables. Text to `f64` is exact for all doubles without the C library.
- Videos: surfaces worked out by the graphics chip, sharp from near (`earth` with its real coasts, `land`,
  `bands`, `rock`, `clouds`, `fire`, `dust`, `marble`, `wood`), metal, air around planets, bloom, soft
  shadows, blur of what moves, `orbit`, `line`, `around`, `fly` for one smooth camera flight, `film`,
  shadows from `lamp`, `stars` with the Milky Way; `v.sheet` shows a whole video in one small picture.
- Videos: `v.voice` can be a folder of recordings, one for each sentence.
- Videos: `sound` plays `boom zap whoosh tap ding rise`; `wave`, `shake`, and `rays` and `fringe` in `film`.
- `0`, `false` and `""` in `json` are values for `??`, `!`, `?` and `if let`; they counted as none.
- Less work in optimized programs: checks that cannot fail are left out, `json.parse` builds only what the
  program looks at, lines that are numbers are not copied, small lists are made and dropped without a
  call, loops over lists that do not overlap are joined. Regular expressions pass over places where no
  match can start.
- Fixed: a pattern on a very large text could miss a match that starts where an earlier try had failed.
- Fixed: pictures and paintings on a `box` stood upside down.
- Tools of `flash mcp` stop after 60 seconds, or `seconds`, and shorten very long output.

## 0.1.0 (unreleased)

First working compiler: functions with inferred and generic types, numbers, text literals, structs,
control flow, `print`, checked arithmetic, and the commands `run`, `build` and `check`.
