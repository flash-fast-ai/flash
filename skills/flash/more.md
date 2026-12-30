# More FLASH

Types: `i64` `f64` (defaults), `i8 i16 i32 u8 u16 u32 u64 f32`, `bool`, `char`
(`'a'`), `str`, `json`, `[T]`, `[K: V]`, `T?`. Overflow, a bad index or a missing
key stops the program with its position, exit code 101. After `if x == none => ret`,
`x` is the plain value.

```flash
struct Box: items: [i64]
fn grow(mut xs, x) => xs.push(x)     # changes the caller's variable
mut b = Box(items: [1])
b.items.grow(2)
print(b, b.items[1..], "héllo"[0..1], 5 % 3, 6 & 3, 1 << 4)

let p = spawn(["cat"])!              # keeps running; talks in lines
p.send("hello")
print(p.recv(5.0)!)                  # waits at most 5 seconds
p.close()

mut data: json = [:]
data.count = 2
data["a key"] = [1, 2]
for k, v in data => print(k, v)
let server = spawn(["python3", "-m", "http.server", "8123"])!  # not `sh("... &")`: it would wait
server.close()
print(run(["wc", "-w"], "text for its input").out.trim())
print(run(["sleep", "9"], "", 0.1).code)   # 124 after the time limit

let m = re.find("id 42", """(\w+) (\d+)""")!   # text first; [match, group 1, ...]
print(m[2], re.replace("a-b", "(a)-(b)", "$2-$1"))

test "adds" => assert(1 + 2 == 3)    # flash test app.fl
```

`re.all` gives a list of such lists. Patterns know `(?i)` and lazy `*?`, but no
look-around or `\1`.

Function values (`x => x + 1`, `(a, b) => a + b`, `add`) are passed to functions but
not stored. `http.request(method, url, headers, body)!` gives `.status` and `.body`.
Also `write_bytes(path, [u8])`, `set_env(name, v)`, `cd(path)`, `cwd()`, `absolute(path)`. `flash check --json`
gives diagnostics; `flash build -O3 -o app` an executable.
