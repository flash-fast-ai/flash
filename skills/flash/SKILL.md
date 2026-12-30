---
name: flash
description: Write and run FLASH (.fl) programs. Use for scripts that drive tools (Blender, Remotion, HyperFrames, MCP servers, any command), test web pages and Android or iOS apps, make narrated 3D videos, process JSON or text, or need native speed.
---

# FLASH

Runs like a script, at native speed. Types are inferred; memory is automatic;
`let b = a` is an independent copy.

    flash run app.fl [-- args]     # `-` reads standard input; -O3 for heavy work
    flash fix app.fl               # repairs what it can, prints what is left

```flash
let name = "Ann"                   # `mut` instead of `let` if it changes
mut n = 0
n += 2
print("hi {name}, {n + 1}", n)     # `\{` for a plain brace; """raw""" for code

fn add(a, b) => a + b              # `=>` starts every body, on this line or
fn grade(p: i64): str =>           # indented below. The last value is returned,
    if p >= 90 => ret "A"          # `ret` leaves early. Types are optional.
    "B"
struct Point: x, y: f64
let p = Point(1.0, 2.0)
let size = if n > 1 && !(p.x > 5.0) => "big" else => "small"
if n == 1 => print(size)
else if n == 2 => print(add(1, 2), grade(95), p.x)
else => print("other")
for i in 0..3 => print(i)          # 0 1 2; 0..=3 includes 3
while n > 0 => n -= 1

mut xs = [3, 1, 2]                 # or []
xs.push(4)
xs.sort_by(x => -x)
print(xs.len, xs[0], xs[1..3], xs.map(x => x * 2).filter(x => x > 2).sum())
for i, x in xs => print(i, x)
mut ages = ["ann": 30]             # or [:]; needs no types
ages["bob"] += 1                   # a missing key starts at zero
for name, age in ages => print(name, age)
print(ages.get("eve") ?? 0, ages.keys().sorted().join(", "))

let j = json.parse("""{"user": {"tags": [1, 2]}, "price": 2.5, "paid": true}""")!
mut sum = 0.0                      # json converts by itself where a type is known
if j.paid => sum += j.price * j.user.tags[1]
print("{sum:.2f}", j.nope.deep ?? "missing", j.user.tags[0] + 1)
let out: json = ["ok": true, "items": [1, "two", none]]
print(out)                         # JSON text

fn port(s: str): i64? =>           # failure is `none`; error() says why
    let n = to_i64(s)?             # `?` hands none on
    if n > 0 => some(n) else => none
print(port("80")!, port("x") ?? 1) # `!` stops the program on none
if let v = port("90") => print(v)

let r = run(["git", "--version"])  # no shell; run(cmd, input, seconds)
print(if r.ok() => r.out.trim() else => r.err)
```

A `mut` parameter changes the caller's variable: `fn grow(mut xs) => xs.push(1)`, then
`xs.grow()` or `grow(mut xs)`. `7 / 2` is `3`; convert numbers with `f64(n)`, `i64(x)`, `str(x)`. A fraction in
json needs a float: start sums at `0.0`, write `f64(j.x) / 2.0`. `a.f(b)` is `f(a, b)`;
all functions need `()`, only `len` and fields have none. There are no classes,
exceptions, enums, `match`, imports or threads.

- list: `push pop insert remove sort sort_by(f) sorted() sorted(f) reversed map filter
  fold(start, f) each any all count(f) first(f) contains position(x) sum min max
  join(sep) extend range(a, b) fill(x, n)`; map: `get contains remove keys values`
- text: `split() split(sep) lines trim upper lower replace contains starts_with
  ends_with find chars repeat`; formats `{x:.2f} {n:5} {s:<10} {n:05}`
- regex: `re.find(text, pattern)`, `re.test all replace split`: `flash skill more`
- numbers: `abs min max sqrt pow floor ceil round sin cos`
- files: `read(path)! write(path, s) append(path, s) exists(path) files(dir)!`
- system: `args() env(name) stdin() line() eprint(x) now() sleep(s) exit(code)
  panic(msg) assert(cond) sh(script) http.get(url)! http.post(url, json)!`

More, only when needed: `flash skill screens` (web pages, Android, iOS),
`flash skill video` (3D, voice, captions, MP4),
`flash skill mcp` (MCP clients and servers), `flash skill more` (all types,
`mut` parameters, long-running programs, tests).
