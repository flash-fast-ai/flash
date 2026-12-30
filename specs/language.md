# The FLASH language, version 0.2

This describes what the compiler implements today. Sections marked **Planned** describe the design
only. Every `flash` code block here is compiled by the test suite. Until 1.0, any of it may change.

The formal syntax is in [grammar.md](grammar.md). A shorter version for AI models is
[SKILL.md](../skills/flash/SKILL.md).

## Principles

1. Leave out what the compiler can work out, and nothing else.
2. One way to write each thing, so that people and tools produce the same code.
3. Safe by default. Shorter syntax never removes a check.
4. Optimization never changes what a program does.

## Programs

A program is one `.fl` file. Statements at the top level run in order. Functions, structs and tests
may stand anywhere between them. Comments start with `#`.

```flash
greet("FLASH")

fn greet(name) => print("Hello, {name}!")
```

Instead of top-level statements, a program may have a function `main` without parameters. It cannot
have both.

A function does not see the variables of the top level, with one exception: a `let` whose value is a
literal is a constant that is visible everywhere.

```flash
let limit = 3
fn within(x) => x < limit
print(within(2))
```

## Layout

`=>` introduces a body: one statement on the same line, or an indented block on the lines below.
There are no braces and no semicolons. Indentation uses spaces.

A line that ends in an operator, `=` or `,` continues on the next line, and so does anything inside
brackets. Inside brackets, a line that ends in `=>` still opens an indented block.

```flash
let sum = 1 +
    2
if sum == 3 => print("three")
else =>
    print("not three")
print([1, 2].map(x =>
    let y = x * 10
    y + 1
))
```

An `else` that starts a line belongs to the `if` that starts a statement in the same block, never to
an `if` inside a one-line body.

## Variables

`let` declares a variable that cannot change, `mut` one that can. "Cannot change" includes its parts.
A block may redefine a name from an outer block, but not one of its own.

```flash
let limit = 10
mut total: i32 = 0
for i in 0..limit => total += i32(i)
print(total)
```

## Types

| Type | Values |
|---|---|
| `i8 i16 i32 i64` | signed integers |
| `u8 u16 u32 u64` | unsigned integers |
| `f32 f64` | IEEE 754 floating point |
| `bool` | `true`, `false` |
| `char` | one Unicode scalar value: `'a'`, `'\u{e9}'` |
| `str` | UTF-8 text |
| `[T]` | list |
| `[K: V]` | map; keys are integers, `char`, `bool` or `str` |
| `T?` | a `T` or `none` |
| `json` | any JSON value |
| structs | see below |

All of them are values: a copy never changes when the original does. See the
[memory model](memory-model.md). All can be printed, and compared with `==`. Numbers, `char` and
`str` have an order; text is ordered by its bytes.

**Conversions** are written `T(value)`. Numbers never convert by themselves. A conversion stops the
program if the value does not fit; float to integer drops the fraction. `str(x)` gives what `print`
writes. `i64("42")` reads a number and stops the program if there is none; `to_i64` and `to_f64` give
an optional instead.

**Literals** take the type they are used at. An integer literal can also be a float where a float is
needed. With nothing to decide it, an integer literal is `i64` and a float literal is `f64`. An empty
list or map needs a type from somewhere: from later use in the same function, or written down.

```flash
fn half(x: f64) => x / 2

let small: u8 = 200
let names: [str] = []
print(half(3), i64(small) + 100, i32(2.9), names.len)
```

A plain value is accepted where an optional or `json` is expected, and a [`json`](#json) value where
another type is needed.

## Functions

The last expression of the body is the result. `ret` returns early.

A parameter without a type is generic. The function is checked and compiled once for each combination
of argument types it is called with. A literal passed to such a parameter gets its default type.

```flash
fn larger(a, b) => if a > b => a else => b

fn sign(x: i64): i64 =>
    if x == 0 => ret 0
    if x > 0 => 1 else => -1

print(larger(3, 7), larger(1.5, 0.5), sign(-9))
```

A recursive function needs a written return type only if no path shows what it returns.

Without a written return type, a function whose last expression is an `if` that gives a value on one
path only returns nothing. With one, every path must give a value.

*Consequence:* an error in the body of a generic function appears when it is called, with a note that
points to the call. A generic function that is never called gets warning `W0001`.

**Calls with a dot.** `x.f(a)` means `f(x, a)` for every function, yours or the library's.

**`mut` parameters** change the caller's variable. The call repeats `mut`, except for the value before
the dot. Other parameters are read-only.

```flash
fn grow(mut xs, by) => for i in 0..by => xs.push(0)

mut list = [1]
grow(mut list, 2)
list.grow(1)
print(list)
```

**Function values** are written `x => ...`, `(a, b) => ...` or as the name of a function. They can
only be passed to functions, which call them. `ret` inside one returns from the function value.

```flash
fn twice(f, x) => f(f(x))

let step = 5
print(twice(x => x + step, 1), [3, 1, 2].filter(x => x > 1).sorted())
```

A function that receives a function value is expanded at each call, so it cannot call itself.

## Structs

Fields that share a type can share its name. Create a struct with all fields in order, or with all of
them named.

```flash
struct Point: x, y: f64

struct User:
    name: str
    age: i32
    home: Point?

mut u = User(name: "Ann", age: 30, home: none)
let before = u
u.age += 1
u.home = Point(1, 2)
print(u, before == u)
```

A struct cannot contain itself directly, but it can contain a list of itself.

## Lists and maps

```flash
mut xs = [3, 1, 2]
xs[0] = 5
print(xs[0], xs[1..], xs.len, [[1, 2], [3]][0][1])

mut ages = ["ann": 30]
ages["bob"] = 25
ages["eve"] += 1
print(ages, ages.get("zed") ?? 0)
for name, age in ages => print(name, age)
```

- Indexes start at 0. An index outside the list stops the program; a negative number written as an index,
  such as `xs[-1]`, is an error when compiling. Use `xs[xs.len - 1]`.
- `xs[a..b]` is a new list from `a` up to, without, `b`. Either end may be left out.
- Reading a missing key with `m[k]` stops the program; `m.get(k)` gives an optional. Assigning adds
  the key. With `+=` and the like, a missing key starts from zero, an empty text or an empty list; so
  does `m[k].push(x)`.
- Maps keep the order in which keys were added. `[:]` is the empty map.

## Text

In a string, `{expression}` inserts a value; `\{` and `\}` are braces. Other escapes: `\n \t \r \0 \\
\" \' \u{hex}`. Text between `"""` may span lines and has no escapes and no insertions; the common
indentation is removed.

A format may follow the expression. There are no other forms, and two of them cannot be combined.

| | |
|---|---|
| `{x:.2f}`, `{x:.2}` | a number with two decimals (`.2` is not "two digits", as it is in Python) |
| `{x:8}` | at least 8 characters wide: numbers to the right, text to the left |
| `{x:<8}`, `{x:>8}` | to the left, to the right |
| `{n:08}` | a number with zeros in front |

```flash
let price = 2.5
let name = "tea"
print("{name:<8}{price:.2f} {7:03}")
```

`s.len` and `s[a..b]` count bytes. A range that cuts a character in two stops the program.
`for c in s` and `s.chars()` give characters.

## Optionals

`none` stands for a missing value. A `T?` must be opened before its value can be used:

| | |
|---|---|
| `x ?? y` | the value, or `y` (evaluated only if needed) |
| `if let v = x => ...` | runs with the value; also `while let` |
| `x?` | the value, or return `none` from this function |
| `x!` | the value, or stop the program |

```flash
fn port(text: str): i64? =>
    let n = to_i64(text)?
    if n > 0 => some(n) else => none

print(port("80")!, port("x") ?? 8080)
if let p = port("x") => print(p) else => print("failed:", error())
```

Library functions that can fail return `none` and record why; `error()` gives that text, and `!` shows
it. `set_error(text)` does the same for your functions. At the top level, in `main` and in tests, `?`
stops the program like `!`.

**Leaving.** An expression that never returns, such as `panic(...)` or `exit(1)`, fits any type, as a
branch of `if` too. The right side of `??` may also be `ret`, `break` or `continue`. A value after
`ret` extends as far as it can: `x ?? ret a + b` returns `a + b`.

**After a check.** Once `x` is compared with `none`, it can be used as a plain value where it cannot
be none:

- in the block of `if x != none` or `while x != none`, and in the `else` of `if x == none`;
- after `if x == none => ...` in the same block, if its body always leaves (`ret`, `break`,
  `continue`, `panic`, `exit`);
- to the right of `x != none &&` and of `x == none ||`.

`!`, `&&` and `||` combine such checks. It works for parameters and variables that cannot change, not
for `mut` ones, fields or elements, nor for a `T??`. The operators in the table still accept `x`.

```flash
fn area(width: str?, height: str?): i64 =>
    if width == none || height == none => ret 0
    let w = to_i64(width) ?? ret -1
    let h = to_i64(height) ?? panic("bad height {height}")
    w * h

print(area("3", "4"), area("3", none), area("x", "4"))
```

## JSON

`json` holds any JSON value. `json.parse(text)` gives a `json?`. Printing or `str(j)` gives compact
JSON; a text value alone is given without quotes.

```flash
let j = json.parse("""{"user": {"name": "Ann", "tags": [1, 2]}}""")!
print(j.user.name, i64(j.user.tags[0]) + 1, j.missing.key ?? "default")

mut out: json = ["ok": true, "items": [1, "two", none]]
out.count = 2
out.items.push(3.5)
print(out)
for key, value in out => print(key, value)
```

- `j.key`, `j["key"]` and `j[0]` read a member; a missing one is null. Assigning creates objects on
  the way. `j.len` is the number of members, so a key called `len` needs `j["len"]`.
- Null works like `none` with `??`, `if let`, `?`, `!` and `== none`.
- `i64(j)`, `f64(j)`, `bool(j)` and `str(j)` convert; a wrong kind of value stops the program.
- `j[a..b]` works on lists and text. `j.contains(x)` looks for a part of a text, an element of a list
  or a key of an object.
- Structs, lists, optionals and maps with text keys become json where json is expected.
- Finding a key takes time in proportion to the number of keys. For large tables use a map.

**Where another type is needed, json converts by itself.** That is a `bool`, a number, a `str`, or a
list or map (with text keys) of these: in typed variables, fields, parameters and results, in
assignments, as an index, map key or end of a range. It is the same as writing `f64(j)` and so on,
with one difference: null is never text. A value of the wrong kind stops the program with a message
such as `expected a number, found null (at o.price)`. A null becomes none where an optional is needed.

```flash
let orders = json.parse("""[{"who": "Ann", "price": 2.5, "qty": 2, "paid": true}, {"who": "Bob"}]""")!
mut totals: [str: f64] = [:]
for o in orders => if o.paid => totals[o.who] += o.price * o.qty
print(totals)
```

- In a condition, and beside `!`, `&&` and `||`, null counts as false. Anything else but a `bool`
  stops the program.
- `+ - * %`, `-x` and `< <= > >=` work on two json values: numbers with numbers, and `+` and
  comparisons also on two texts. The result of an operator is json. Integers stay integers and are
  checked for overflow.
- With a value of a known type, the result has that type: `o.n + 1` is an `i64` and stops the program
  if `o.n` is 2.5; `o.n * 1.5` is an `f64`. Comparisons do not convert, so `o.price > 2` is exact.
- `/` needs a known type on one side, or an `f64` as the result: `f64(o.sum) / o.count`.
- `j.n += 1` keeps the kind of number that `j.n` holds.
- A library function for text or numbers accepts json: `o.name.upper()`, `sqrt(o.x)`. Functions on json itself
  come first. A list or object is not text for them; write `str(j)` for its JSON.
- The first element decides the type of a list: `["a", o.id]` is a `[str]`, `[o.id, "a"]` is `[json]`.
  If one branch of an `if` gives json, so does the other.
- In a map whose type is not written, json keys are text. In a map of json values, `m[k] += x` with a
  new key stores `x`.
- Json never becomes a struct or a `char` by itself.

## Regular expressions

The text comes first, then the pattern. Write patterns between `"""`, where `\d` and `{4}` need no
escapes; in `"..."` they are errors that `flash fix` repairs.

| | |
|---|---|
| `re.test(text, pattern)` | whether it matches somewhere |
| `re.find(text, pattern)` | `[str]?`: the first match and its groups, or none |
| `re.all(text, pattern)` | `[[str]]`: every match and its groups |
| `re.replace(text, pattern, with)` | every match replaced; in `with`, `$0` is the match, `$1` to `$9` are groups, `$$` is `$` |
| `re.split(text, pattern)` | `[str]`: what is between the matches, and the groups, as in Python |

```flash
let line = "2026-12-30 disk 91%"
let m = re.find(line, """(\d+)%""")!
print(m[0], m[1])
print(re.replace(line, """(\d+)-(\d+)-(\d+)""", "$3.$2.$1"))
```

A group that did not take part is `""`. The first match from the left wins, and in it the first
alternative, as in Perl and Python:

| | |
|---|---|
| Characters | `.`, `[a-z_]`, `[^,]`, `\d \w \s` (ASCII) and `\D \W \S`, `\n \t \r \f \v \x41 \u00e9`, `\` before a sign |
| Repeated | `* + ? {m} {m,} {,n} {m,n}`, at most 1000 times; with `?` after it as few times as possible |
| Groups | `(...)`, `(?:...)`, `(?<name>...)` (numbered like the others), `a\|b` |
| Positions | `^`, `$` (also before a line break at the end), `\b \B`, `\A`, `\z` or `\Z` (only the end) |
| Flags | `(?i)` for ASCII letters, `(?m)`: `^` and `$` at each line, `(?s)`: `.` also matches a line break; `(?i:...)` for a part |

- Characters are whole, never single bytes.
- A search takes time in proportion to the length of the text, whatever the pattern. That is why looking
  ahead or behind and references such as `\1` do not exist; they are errors.
- A wrong pattern stops the program with its position, also if the text is empty. So does one with more
  than 99 groups or 10,000 steps after repetitions are written out.
- If a repeated part can be empty, as in `(a*)*`, its group may hold another part than in Python; in
  rare cases a match also ends elsewhere.

## Control flow

`if` is a statement or, with `else`, a value. Conditions are `bool` only and need no parentheses.
`while`, `break` and `continue` work as usual. `for` goes over:

| | |
|---|---|
| `a..b`, `a..=b` | integers, without or with `b` |
| a list, text | the elements; with two names, position and element |
| a map | the keys; with two names, key and value |
| json | the members; with two names, key and value |

A loop goes over the value as it was at the start, even if the body changes the variable.

## Operators

From loosest to tightest. All are left-associative except comparisons, which cannot be chained.

| Operators | Meaning |
|---|---|
| `\|\|` | or; right side runs only if needed |
| `&&` | and; right side runs only if needed |
| `== != < <= > >=` | comparison |
| `\|` | bit or |
| `^` | bit exclusive or |
| `&` | bit and |
| `<< >>` | shift; `>>` keeps the sign of signed integers |
| `+ - +% -%` | add (also text), subtract; `%` forms wrap around |
| `* / % *%` | multiply, divide, remainder; `*%` wraps around |
| `??` | value of an optional, or the right side, which may leave: `x ?? ret` |
| `- ! ~` | negate, not, bit not (prefix) |
| `x? x! x[i] x.f` | after a value |

Unlike C, bit operators bind tighter than comparisons, so `x & 1 == 0` means `(x & 1) == 0`. Each
binary operator has a compound assignment, such as `+=`, except the wrapping, comparison, logical and
`??` ones.

Integer division rounds toward zero. The remainder has the sign of the left side.

## Failures

These stop the program with exit code 101 and a message with the source position:

- integer overflow in `+ - * /`, negation, or `%` of the minimum by -1
- integer division or remainder by zero
- a shift by a negative amount, or by at least the width of the type
- a conversion whose value does not fit, or is of the wrong kind
- an index, range or key that does not exist; `pop` on an empty list
- a wrong pattern of `re`, or `$2` in a replacement for a pattern with one group
- `!` on none, a failed `assert`, and `panic(message)`
- recursion that uses up the stack, and running out of memory (these two without a position)

They behave the same at every optimization level. Floats follow IEEE 754 and never stop the program.
Output already printed is written before the program stops.

## Tests

```flash
fn add(a, b) => a + b

test "adds" =>
    assert(add(1, 2) == 3)
    assert(add(-1, 1) == 0, "opposites")
```

`flash test` runs each test in its own process, several at a time. A failed `assert` of a comparison
shows both sides. `flash run` ignores tests.

## Library

Always available, without imports. Your own functions and structs hide library ones with the same name.

| | |
|---|---|
| Output | `print(a, b)`: arguments separated by spaces, then a new line |
| Lists | `push pop insert remove extend sort sort_by sorted reverse reversed map filter fold each any all count first contains position get sum min max join range fill` |
| Maps | `get contains remove keys values` |
| Text | `split lines trim upper lower replace contains starts_with ends_with find chars bytes repeat pad_left pad_right to_i64 to_f64` |
| Patterns | `re.test re.find re.all re.replace re.split` |
| Numbers | `abs min max clamp sqrt pow floor ceil round sin cos tan atan2 exp ln fixed` |
| Files | `read write append exists files`; `write_bytes(path, bytes)` takes a `[u8]` |
| System | `args env stdin line now sleep exit panic assert error set_error` |
| Programs | `run(cmd[, input[, seconds]])` (code 124 after the time limit), `sh(script)`, `spawn(cmd)`, then `send recv close`; `cd cwd absolute set_env eprint` |
| HTTP | `http.get http.post http.request`, through `curl` |
| MCP | client: `mcp.open`, then `tools call close`, and `text` for results; server: `mcp.serve`, `tool` |
| Screens | `web.open web.show android.open ios.open`, then `look see tap fill press swipe shot go close`; web only: `eval errors size`; phones only: `rotate install` |
| Videos | `video.new(w, h)`, then `scene picture sheet frame save`; the drawing functions are in `skills/flash/video.md` |

`upper` and `lower` change only ASCII letters. `run` gives `.code`, `.out` and `.err`; a program that
could not start has code 127. The source is [stdlib/std.fl](../stdlib/std.fl).

`try_look try_tap try_fill try_press try_swipe try_shot` return none or false where the functions
without `try_` stop the program. `web` needs a browser of the Chrome family (`FLASH_BROWSER` chooses
one) and gives it an empty profile that is deleted afterwards. It does not reach into frames from other
sites or follow links into new tabs. `android` and `ios` use `flash driver`, see
[docs/drivers.md](../docs/drivers.md), so a built program needs `flash` in `PATH`.

`mcp.open` speaks the protocol versions 2026-07-28 and 2025-11-25 over standard input and output.
`mcp.serve` answers both.

## Planned

Not implemented. The words `async await enum match parallel pub trait unsafe use` are reserved for
these.

```text
enum Shape: Circle(r: f64), Square(w: f64)
match shape =>
    Circle(r) => 3.14159 * r * r
    Square(w) => w * w
parallel for x in items => process(x)     # structured concurrency
use "geometry.fl"                         # several files
```
