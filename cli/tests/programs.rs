//! Runs the real `flash` binary on every program in `tests/`.
//!
//! * `tests/pass/x.fl` must print exactly `x.out`.
//! * `tests/fail/x.fl` must report the error on its first line: `# error: CODE @ line:col`.
//! * `tests/panic/x.fl` must stop with the message on its first line.
//!
//! Programs run at `-O0` and `-O3`: optimization must not change behavior.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn flash(args: &[&str]) -> Output {
    flash_with(args, "")
}

/// Runs `flash` with this standard input. Programs report leaked objects.
fn flash_with(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash"))
        .current_dir(root())
        .args(args)
        .env("FLASH_RT_LEAKS", "1")
        .env("FLASH_CACHE_DIR", env!("CARGO_TARGET_TMPDIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A program may end without reading its input.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

/// The `.fl` files in a folder, as paths relative to the repository.
fn programs(dir: &str) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(root().join(dir))
        .unwrap()
        .map(|e| format!("{dir}/{}", e.unwrap().file_name().into_string().unwrap()))
        .filter(|f| f.ends_with(".fl"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

fn read(file: &str) -> String {
    std::fs::read_to_string(root().join(file)).unwrap()
}

/// The text after `# kind: ` on the first line.
fn header(file: &str, kind: &str) -> String {
    let text = read(file);
    let line = text.lines().next().unwrap();
    line.strip_prefix(&format!("# {kind}: ")).unwrap_or_else(|| panic!("{file}: no header")).to_string()
}

/// Runs `test` on every job, a few at a time, and fails with all messages.
fn run_all<T: Sync>(jobs: &[T], test: impl Fn(&T) -> Option<String> + Sync) {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..(cpus / 2).max(1) {
            s.spawn(|| {
                while let Some(job) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    if let Some(f) = test(job) {
                        failures.lock().unwrap().push(f);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn at_each_level(dir: &str) -> Vec<(String, &'static str)> {
    programs(dir).into_iter().flat_map(|f| [(f.clone(), "-O0"), (f, "-O3")]).collect()
}

#[test]
fn pass() {
    run_all(&at_each_level("tests/pass"), |(file, opt)| {
        let want = read(&file.replace(".fl", ".out"));
        let o = flash(&["run", file, opt]);
        let (got, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let ok = o.status.success() && got == want && err.is_empty();
        (!ok).then(|| format!("{file} {opt}\n--- want\n{want}--- got\n{got}--- stderr\n{err}"))
    });
}

#[test]
fn fail() {
    let mut failures = Vec::new();
    for file in programs("tests/fail") {
        let want = header(&file, "error");
        let (code, at) = want.split_once(" @ ").unwrap();
        let o = flash(&["check", &file]);
        let err = String::from_utf8_lossy(&o.stderr);
        let found = err.matches("error[").count() == 1
            && err.contains(&format!("error[{code}]"))
            && err.contains(&format!("--> {file}:{at}\n"));
        if o.status.code() != Some(1) || !found {
            failures.push(format!("{file}: want only {want}\n{err}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn panic() {
    run_all(&at_each_level("tests/panic"), |(file, opt)| {
        let want = header(file, "panic");
        let (msg, at) = want.split_once(" @ ").unwrap();
        let o = flash(&["run", file, opt]);
        let err = String::from_utf8_lossy(&o.stderr);
        let ok = o.status.code() == Some(101) && err == format!("panic: {msg}\n  at {file}:{at}\n");
        (!ok).then(|| format!("{file} {opt}: want {want}\n{:?}\n{err}", o.status))
    });
}

/// Compares the fast paths of the runtime with simpler ways; see `runtime/check.c`.
#[test]
fn runtime_fast_paths() {
    let cc = std::env::var("FLASH_CC").unwrap_or_else(|_| "clang".into());
    let program = Path::new(env!("CARGO_TARGET_TMPDIR")).join("runtime-check");
    let built = Command::new(cc)
        .current_dir(root())
        .args(["-O1", "-g", "-Wno-everything", "-fsanitize=address,undefined"])
        .args(["-fno-sanitize-recover=undefined", "runtime/check.c", "-lm", "-o"])
        .arg(&program)
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    run_all(&["1", "2", "3", "4"], |seed| {
        let out = Command::new(&program).args([seed, "3000"]).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (!out.status.success()).then(|| format!("seed {seed}: {}{}", text(&out.stdout), text(&out.stderr)))
    });
}

#[test]
fn endless_recursion_is_a_panic() {
    for opt in ["-O0", "-O3"] {
        let o =
            flash_with(&["run", "-", opt], "fn f(n) => if n < 0 => 0 else => 1 + f(n + 1) * 2\nprint(f(1))");
        assert_eq!(o.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&o.stderr).starts_with("panic: stack overflow"));
    }
}

/// An executable and the program run from memory must behave the same.
/// Took minutes when inference followed long chains of variables.
#[test]
fn long_lists_are_quick() {
    let items: Vec<String> = (0..100_000).map(|i| i.to_string()).collect();
    let o = flash_with(&["run", "-"], &format!("let xs = [{}]\nprint(xs.len, xs[99999])", items.join(", ")));
    assert_eq!(String::from_utf8_lossy(&o.stdout), "100000 99999\n");
}

#[test]
fn built_programs_run() {
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("built");
    for file in ["tests/pass/json.fl", "tests/pass/numbers.fl"] {
        assert!(flash(&["build", file, "-o", out.to_str().unwrap(), "-O2"]).status.success());
        let o = Command::new(&out).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), read(&file.replace(".fl", ".out")));
    }
}

#[test]
fn test_command() {
    let src = "fn add(a, b) => a + b\ntest \"adds\" => assert(add(1, 2) == 3)\ntest \"fails\" =>\n    print(\"seen\")\n    assert(add(2, 2) == 5, \"sum\")\n";
    let o = flash_with(&["test", "-"], src);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        out,
        "pass adds\nFAIL fails\n     seen\n     panic: assertion failed: add(2, 2) == 5\n       left:  4\n       right: 5\n       note:  sum\n       at stdin.fl:5:5\n1 passed, 1 failed\n"
    );
    let o = flash_with(&["test", "-", "--json"], src);
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"passed\":1,\"failed\":1"));
}

/// Habits from other languages, and what `flash fix` makes of them. `None`
/// where only a person or a model can decide: then there is help.
#[rustfmt::skip]
const SLIPS: &[(&str, Option<&str>)] = &[
    ("let xs = [1, 2]\nprint(len(xs))", Some("let xs = [1, 2]\nprint(xs.len)")),
    ("let xs = [1, 2]\nprint(xs.length)", Some("let xs = [1, 2]\nprint(xs.len)")),
    ("let xs = [1, 2]\nprint(xs.len())", Some("let xs = [1, 2]\nprint(xs.len)")),
    ("let s = \"ab\"\nprint(len(s + \"c\"))", Some("let s = \"ab\"\nprint((s + \"c\").len)")),
    ("mut xs = [1, 2]\nxs.append(3)\nprint(xs)", Some("mut xs = [1, 2]\nxs.push(3)\nprint(xs)")),
    ("let xs = [1]\nxs.push(3)\nprint(xs)", Some("mut xs = [1]\nxs.push(3)\nprint(xs)")),
    ("let x = 1\nprint(f\"{x} a\")", Some("let x = 1\nprint(\"{x} a\")")),
    ("let x = 1\nprint(f'{x} \"a\"')", Some("let x = 1\nprint(\"{x} \\\"a\\\"\")")),
    ("print('text')", Some(r#"print("text")"#)),
    ("print('it {x}')", Some(r#"print("it \{x\}")"#)),
    ("print('')", Some(r#"print("")"#)),
    ("let s = \"abc\"\nprint(s == 'a')", Some("let s = \"abc\"\nprint(s == \"a\")")),
    ("let x = 2\nprint(`n: ${x + 1}`)", Some("let x = 2\nprint(\"n: {x + 1}\")")),
    ("let x: i64? = None\nprint(x)", Some("let x: i64? = none\nprint(x)")),
    ("let x: i64? = null\nprint(x)", Some("let x: i64? = none\nprint(x)")),
    ("let x: i64? = nil\nprint(x)", Some("let x: i64? = none\nprint(x)")),
    ("let ok = True\nprint(ok, False)", Some("let ok = true\nprint(ok, false)")),
    ("def add(a, b):\n    return a + b\nprint(add(1, 2))", Some("fn add(a, b) =>\n    ret a + b\nprint(add(1, 2))")),
    ("fn add(a, b)\n    a + b\nprint(add(1, 2))", Some("fn add(a, b) =>\n    a + b\nprint(add(1, 2))")),
    ("fn add(a, b) = a + b\nprint(add(1, 2))", Some("fn add(a, b) => a + b\nprint(add(1, 2))")),
    ("fn add(a: i64, b: i64) -> i64 { a + b }\nprint(add(1, 2))", Some("fn add(a: i64, b: i64): i64 => a + b\nprint(add(1, 2))")),
    ("function add(a, b) {\n    return a + b;\n}\nconsole.log(add(1, 2));", Some("fn add(a, b) =>\n    ret a + b\nprint(add(1, 2))")),
    ("fn f()\n{\n    print(1)\n}\nf()", Some("fn f() =>\n    print(1)\nf()")),
    ("let x = 1\nif x > 0 {\n    print(1)\n} else if x < 0 {\n    print(2)\n} else {\n    print(3)\n}", Some("let x = 1\nif x > 0 =>\n    print(1)\nelse if x < 0 =>\n    print(2)\nelse =>\n    print(3)")),
    ("let x = 1\nif (x > 0) { print(1) } else { print(2) }", Some("let x = 1\nif (x > 0) => print(1) else => print(2)")),
    ("let x = 1\nif x > 0:\n    print(1)\nelif x < 0:\n    print(2)\nelse:\n    print(3)", Some("let x = 1\nif x > 0 =>\n    print(1)\nelse if x < 0 =>\n    print(2)\nelse =>\n    print(3)")),
    ("let x = 1\nif x > 0\n    print(1)", Some("let x = 1\nif x > 0 =>\n    print(1)")),
    ("let x = 1\nif x > 0 then\n    print(1)", Some("let x = 1\nif x > 0 =>\n    print(1)")),
    ("let x = 1;\nlet y = 2; let z = 3;\nprint(x, y, z);", Some("let x = 1\nlet y = 2\nlet z = 3\nprint(x, y, z)")),
    ("let a = true\nlet b = false\nprint(a and b, a or b, not a)", Some("let a = true\nlet b = false\nprint(a && b, a || b, !a)")),
    ("let a = 1\nlet b = 2\nif not a == b => print(1)", Some("let a = 1\nlet b = 2\nif !(a == b) => print(1)")),
    ("let xs = [1]\nif 1 in xs => print(1)", Some("let xs = [1]\nif xs.contains(1) => print(1)")),
    ("let xs = [1]\nif 2 not in xs => print(1)", Some("let xs = [1]\nif !xs.contains(2) => print(1)")),
    ("for (let i = 0; i < 3; i++) {\n    print(i)\n}", Some("for i in 0..3 =>\n    print(i)")),
    ("for (int i = 0; i <= 3; i += 1) print(i)", Some("for i in 0..=3 => print(i)")),
    ("for i := 0; i < 3; i++ {\n    print(i)\n}", Some("for i in 0..3 =>\n    print(i)")),
    ("let xs = [1]\nfor (const x of xs) {\n    print(x)\n}", Some("let xs = [1]\nfor x in xs =>\n    print(x)")),
    ("let xs = [1]\nfor x of xs => print(x)", Some("let xs = [1]\nfor x in xs => print(x)")),
    ("for i in range(3) => print(i)", Some("for i in 0..3 => print(i)")),
    ("for i in range(1, 3):\n    print(i)", Some("for i in range(1, 3) =>\n    print(i)")),
    ("for i in range(0, 10, 2) => print(i)", None),
    ("let xs = [1]\nfor i in range(len(xs)) => print(i)", Some("let xs = [1]\nfor i in 0..xs.len => print(i)")),
    ("let xs = [1]\nfor i, x in enumerate(xs) => print(i, x)", Some("let xs = [1]\nfor i, x in xs => print(i, x)")),
    ("let d = [\"a\": 1]\nfor k, v in d.items() => print(k, v)", Some("let d = [\"a\": 1]\nfor k, v in d => print(k, v)")),
    ("for (i, x) in [1, 2] => print(i, x)", Some("for i, x in [1, 2] => print(i, x)")),
    ("let x = 1\nprint x", Some("let x = 1\nprint(x)")),
    (r#"print "a", 1"#, Some(r#"print("a", 1)"#)),
    (r#"print("a" + 1)"#, Some(r#"print("a" + str(1))"#)),
    ("let n = 2\nprint(\"n: \" + n)", Some("let n = 2\nprint(\"n: \" + str(n))")),
    ("let n = 2\nprint(n + \" items\")", Some("let n = 2\nprint(str(n) + \" items\")")),
    ("mut x = 1\nx++\nprint(x)", Some("mut x = 1\nx += 1\nprint(x)")),
    ("mut x = 1\n++x\nprint(x)", Some("mut x = 1\nx += 1\nprint(x)")),
    ("mut x = 1\nx--\nprint(x)", Some("mut x = 1\nx -= 1\nprint(x)")),
    ("let mut x = 1\nx = 2\nprint(x)", Some("mut x = 1\nx = 2\nprint(x)")),
    ("const x = 1\nprint(x)", Some("let x = 1\nprint(x)")),
    ("var x = 1\nx = 2\nprint(x)", Some("mut x = 1\nx = 2\nprint(x)")),
    ("x := 1\nprint(x)", Some("let x = 1\nprint(x)")),
    ("x = 1\nprint(x)", Some("let x = 1\nprint(x)")),
    ("x = 1\nx = x + 1\nprint(x)", Some("mut x = 1\nx = x + 1\nprint(x)")),
    ("let xs = [1, 2]\nprint(xs.map(fn(x) => x * 2))", Some("let xs = [1, 2]\nprint(xs.map(x => x * 2))")),
    ("let xs = [1, 2]\nprint(xs.map(|x| x * 2))", Some("let xs = [1, 2]\nprint(xs.map(x => x * 2))")),
    ("let xs = [1, 2]\nprint(xs.fold(0, |a, b| a + b))", Some("let xs = [1, 2]\nprint(xs.fold(0, (a, b) => a + b))")),
    ("let xs = [1, 2]\nprint(xs.map(lambda x: x * 2))", Some("let xs = [1, 2]\nprint(xs.map(x => x * 2))")),
    ("let xs = [1, 2]\nprint(xs.map(x -> x * 2))", Some("let xs = [1, 2]\nprint(xs.map(x => x * 2))")),
    ("let xs = [1, 2]\nprint(xs.map(x => { return x * 2 }))", Some("let xs = [1, 2]\nprint(xs.map(x => ret x * 2))")),
    ("let xs = [1, 2]\nprint(xs.map { $0 * 2 })", None),
    ("let double = x => x * 2\nprint(double(2))", Some("fn double(x) => x * 2\nprint(double(2))")),
    ("let d = {\"a\": 1}\nprint(d)", Some("let d = [\"a\": 1]\nprint(d)")),
    ("let d = {\n    \"a\": 1,\n    \"b\": 2\n}\nprint(d)", Some("let d = [\n    \"a\": 1,\n    \"b\": 2\n]\nprint(d)")),
    ("let d = {name: \"x\"}\nprint(d)", Some("let d = [\"name\": \"x\"]\nprint(d)")),
    ("mut d = {}\nd[\"a\"] = 1\nprint(d)", Some("mut d = [:]\nd[\"a\"] = 1\nprint(d)")),
    ("import json\nprint(1)", Some("print(1)")),
    ("import os, sys\nprint(1)", Some("print(1)")),
    ("from os import path\nprint(1)", Some("print(1)")),
    ("use std::fs;\nprint(1)", Some("print(1)")),
    ("const fs = require(\"fs\")\nprint(1)", Some("print(1)")),
    ("try:\n    print(1)\nexcept Exception as e:\n    print(e)", None),
    ("try {\n    print(1)\n} catch (e) {\n    print(e)\n}", None),
    (r#"throw "bad""#, None),
    (r#"raise ValueError("bad")"#, None),
    ("class A:\n    x: int", Some("struct A:\n    x: i64")),
    ("class A {\n    constructor(x) { this.x = x; }\n}", None),
    ("struct P { x: f64, y: f64 }\nprint(P(1.0, 2.0))", Some("struct P: x: f64, y: f64\nprint(P(1.0, 2.0))")),
    ("struct P {\n    x: f64,\n    y: f64,\n}\nprint(P(1.0, 2.0))", Some("struct P:\n    x: f64\n    y: f64\nprint(P(1.0, 2.0))")),
    ("struct P: x, y: f64\nprint(P { x: 1.0, y: 2.0 })", Some("struct P: x, y: f64\nprint(P(x: 1.0, y: 2.0))")),
    ("struct P: x, y: f64\nprint(P(x=1.0, y=2.0))", Some("struct P: x, y: f64\nprint(P(x: 1.0, y: 2.0))")),
    ("struct P: x, y: f64\nprint(new P(1.0, 2.0))", Some("struct P: x, y: f64\nprint(P(1.0, 2.0))")),
    ("let x = 1\nmatch x {\n    1 => print(1)\n}", None),
    ("let x = 1\nswitch (x) { case 1: print(1) }", None),
    ("enum Color: Red, Green", None),
    ("let x = 1.5\nprint(x as i64)", Some("let x = 1.5\nprint(i64(x))")),
    ("let x = 1\nprint(x as f64 * 2.0)", Some("let x = 1\nprint(f64(x) * 2.0)")),
    ("let s = \"1\"\nprint(parseInt(s))", Some("let s = \"1\"\nprint(i64(s))")),
    ("let s = \"1\"\nprint(int(s), float(s))", Some("let s = \"1\"\nprint(i64(s), f64(s))")),
    ("let s = \"1.5\"\nprint(parseFloat(s))", Some("let s = \"1.5\"\nprint(f64(s))")),
    ("let n = 1\nprint(String(n), string(n))", Some("let n = 1\nprint(str(n), str(n))")),
    ("let n = 1\nprint(n.to_string())", Some("let n = 1\nprint(str(n))")),
    ("let n = 1\nprint(n.toString())", Some("let n = 1\nprint(str(n))")),
    ("fn f(s: string): String => s\nprint(f(\"a\"))", Some("fn f(s: str): str => s\nprint(f(\"a\"))")),
    ("fn f(s: &str) -> usize => s.len\nprint(f(\"a\"))", Some("fn f(s: str): u64 => u64(s.len)\nprint(f(\"a\"))")),
    ("fn f(xs: Vec<i64>) => xs.len\nprint(f([1]))", Some("fn f(xs: [i64]) => xs.len\nprint(f([1]))")),
    ("fn f(xs: list[int]) => xs.len\nprint(f([1]))", Some("fn f(xs: [i64]) => xs.len\nprint(f([1]))")),
    ("fn f(xs: List[str]) => xs.len\nprint(f([\"a\"]))", Some("fn f(xs: [str]) => xs.len\nprint(f([\"a\"]))")),
    ("fn f(xs: i64[]) => xs.len\nprint(f([1]))", Some("fn f(xs: [i64]) => xs.len\nprint(f([1]))")),
    ("fn f(xs: []i64) => xs.len\nprint(f([1]))", Some("fn f(xs: [i64]) => xs.len\nprint(f([1]))")),
    ("fn f(d: dict[str, int]) => d.len\nprint(f([\"a\": 1]))", Some("fn f(d: [str: i64]) => d.len\nprint(f([\"a\": 1]))")),
    ("fn f(d: HashMap<String, Vec<i64>>) => d.len\nprint(f([\"a\": [1]]))", Some("fn f(d: [str: [i64]]) => d.len\nprint(f([\"a\": [1]]))")),
    ("fn f(x: Option<i64>) => x ?? 0\nprint(f(some(1)))", Some("fn f(x: i64?) => x ?? 0\nprint(f(some(1)))")),
    ("fn f(x: Optional[int]) => x ?? 0\nprint(f(some(1)))", Some("fn f(x: i64?) => x ?? 0\nprint(f(some(1)))")),
    ("fn f(x: i64 | None) => x ?? 0\nprint(f(some(1)))", Some("fn f(x: i64?) => x ?? 0\nprint(f(some(1)))")),
    ("fn f(a: i64): void => print(a)\nf(1)", Some("fn f(a: i64) => print(a)\nf(1)")),
    ("def f(a: int) -> None:\n    print(a)\nf(1)", Some("fn f(a: i64) =>\n    print(a)\nf(1)")),
    ("let x = 1\nlet s = x > 0 ? \"a\" : \"b\"\nprint(s)", Some("let x = 1\nlet s = if x > 0 => \"a\" else => \"b\"\nprint(s)")),
    ("let x = 1\nlet s = \"a\" if x > 0 else \"b\"\nprint(s)", Some("let x = 1\nlet s = if x > 0 => \"a\" else => \"b\"\nprint(s)")),
    ("let x = 1\nlet s = if x > 0 { \"a\" } else { \"b\" }\nprint(s)", Some("let x = 1\nlet s = if x > 0 => \"a\" else => \"b\"\nprint(s)")),
    ("print(2 ** 3)", Some("print(pow(2, 3))")),
    ("print(7 // 2)", None),
    ("let x = 7 // the number of days\nprint(x)", Some("let x = 7 # the number of days\nprint(x)")),
    ("/* a note */\nprint(1)", Some("# a note\nprint(1)")),
    ("/*\n * a\n * b\n */\nprint(1)", Some("#\n# a\n# b\n#\nprint(1)")),
    ("let x: i64? = none\nif x is None => print(1)\nif x is not None => print(2)", Some("let x: i64? = none\nif x == none => print(1)\nif x != none => print(2)")),
    ("let x: i64? = none\nif x != null => print(1)", Some("let x: i64? = none\nif x != none => print(1)")),
    ("let x = 1\nif x === 1 => print(1)\nif x !== 1 => print(2)", Some("let x = 1\nif x == 1 => print(1)\nif x != 1 => print(2)")),
    ("let x = 1\nif x = 1 => print(1)", Some("let x = 1\nif x == 1 => print(1)")),
    ("let x = 1\nif x => print(1)", Some("let x = 1\nif x != 0 => print(1)")),
    ("let xs = [1]\nif xs => print(1)", None),
    ("let xs = [1, 2, 3]\nprint(xs[1:2], xs[1:], xs[:2], xs[:])", Some("let xs = [1, 2, 3]\nprint(xs[1..2], xs[1..], xs[..2], xs[..])")),
    ("let xs = [1, 2, 3]\nprint(xs[-1])", Some("let xs = [1, 2, 3]\nprint(xs[xs.len - 1])")),
    ("let xs = [1, 2, 3]\nprint(xs[-2:])", Some("let xs = [1, 2, 3]\nprint(xs[xs.len - 2..])")),
    ("let xs = [\"a\"]\nprint(xs.get(0).upper())", None),
    ("let xs = [\"a\"]\nprint(xs.first(x => x == \"a\").len)", None),
    ("fn grow(mut xs) => xs.push(1)\nmut a = [1]\ngrow(a)\nprint(a)", Some("fn grow(mut xs) => xs.push(1)\nmut a = [1]\ngrow(mut a)\nprint(a)")),
    ("fn grow(mut xs) => xs.push(1)\nmut a = [1]\ngrow(&mut a)\nprint(a)", Some("fn grow(mut xs) => xs.push(1)\nmut a = [1]\ngrow(mut a)\nprint(a)")),
    ("fn f(a: &[i64]) => a.len\nprint(f(&[1]))", Some("fn f(a: [i64]) => a.len\nprint(f([1]))")),
    ("let xs = [3, 1]\nxs.sorted()\nprint(xs)", None),
    ("let xs = [1, 2]\nxs.map(x => x + 1)\nprint(xs)", None),
    (r#"println!("hi")"#, Some(r#"print("hi")"#)),
    ("let x = 1\nprintln!(\"{} {}\", x, x + 1)", Some("let x = 1\nprint(\"{x} {x + 1}\")")),
    ("let x = 1\nprintln!(\"{x}\");", Some("let x = 1\nprint(\"{x}\")")),
    ("let x = 1\nprint(\"{}\".format(x))", Some("let x = 1\nprint(\"{x}\")")),
    ("let x = 1\nprint(\"%d\" % x)", Some("let x = 1\nprint(\"{x}\")")),
    (r#"printf("%d\n", 1)"#, None),
    ("let x = 1.234\nprint(f\"{x:.2f}\")", Some("let x = 1.234\nprint(\"{x:.2f}\")")),
    (r#"print("a", end="")"#, None),
    ("let s = \" a \"\nprint(s.strip().toUpperCase())", Some("let s = \" a \"\nprint(s.trim().upper())")),
    ("let s = \"a,b\"\nprint(\", \".join(s.split(\",\")))", Some("let s = \"a,b\"\nprint(s.split(\",\").join(\", \"))")),
    ("let xs = [1, 2, 3]\nlet ys = [x * 2 for x in xs]\nprint(ys)", Some("let xs = [1, 2, 3]\nlet ys = xs.map(x => x * 2)\nprint(ys)")),
    ("let xs = [1, 2, 3]\nlet ys = [x * 2 for x in xs if x > 1]\nprint(ys)", Some("let xs = [1, 2, 3]\nlet ys = xs.filter(x => x > 1).map(x => x * 2)\nprint(ys)")),
    ("fn f(n: i64) =>\n    pass\nf(1)", None),
    ("while True:\n    break", Some("while true =>\n    break")),
    ("loop {\n    break\n}", Some("while true =>\n    break")),
    ("mut n = 3\nwhile (n > 0) {\n    n -= 1;\n}\nprint(n)", Some("mut n = 3\nwhile (n > 0) =>\n    n -= 1\nprint(n)")),
    ("mut n = 3\ndo {\n    n -= 1\n} while (n > 0)", None),
    ("let a, b = 1, 2\nprint(a, b)", None),
    ("let (a, b) = (1, 2)\nprint(a, b)", None),
    ("let t = (1, 2)\nprint(t)", None),
    ("let x: i64 = 5\nprint(x!)", Some("let x: i64 = 5\nprint(x)")),
    ("int x = 5\nprint(x)", Some("let x: i64 = 5\nprint(x)")),
    ("fn main() {\n    println!(\"hi\");\n}", Some("fn main() =>\n    print(\"hi\")")),
    ("fn main() =>\n    print(1)\nmain()", Some("fn main() =>\n    print(1)\n")),
    ("def f():\n    print(1)\n\nif __name__ == \"__main__\":\n    f()", Some("fn f() =>\n    print(1)\n\nf()")),
    ("print(10u8)", Some("print(u8(10))")),
    ("print(1.0f)", None),
    ("fn f(a, b=2) => a + b\nprint(f(1))", None),
    ("fn f<T>(a: T): T => a\nprint(f(1))", None),
    ("async fn f() => 1\nprint(await f())", Some("fn f() => 1\nprint(f())")),
    ("pub fn f() => 1\nprint(f())", Some("fn f() => 1\nprint(f())")),
    ("export function f() { return 1 }\nprint(f())", Some("fn f() => ret 1\nprint(f())")),
    ("let ages = [\"a\": 1]\nprint(ages.a)", Some("let ages = [\"a\": 1]\nprint(ages[\"a\"])")),
    ("let s = \"abc\"\nprint(s[0])", None),
    ("print(Math.max(1, 2), math.sqrt(4.0))", Some("print(max(1, 2), sqrt(4.0))")),
    (r#"print("a" . "b")"#, None),
    ("let x = 5\nprint(0 < x < 10)", Some("let x = 5\nprint(0 < x && x < 10)")),
    ("let x = 1\n\tprint(x)", None),
    ("fn f() =>\n\tprint(1)\nf()", Some("fn f() =>\n    print(1)\nf()")),
    ("if 1 == 1 =>\n    print(1)\nend", None),
    ("let xs: [i64] = []\nprint(xs.is_empty(), xs.isEmpty())", Some("let xs: [i64] = []\nprint(xs.len == 0, xs.len == 0)")),
    ("let s = \"a\"\nprint(\"b\" in s)", Some("let s = \"a\"\nprint(s.contains(\"b\"))")),
    ("let s = \"\"\"a\"\"\"\nprint(s.unwrap())", Some("let s = \"\"\"a\"\"\"\nprint(s)")),
    ("let x: i64? = some(1)\nprint(x.unwrap(), x.unwrap_or(2), x.is_some(), x.is_none())", Some("let x: i64? = some(1)\nprint(x!, x ?? 2, x != none, x == none)")),
    ("let x: i64? = Some(1)\nprint(x)", Some("let x: i64? = some(1)\nprint(x)")),
    ("fn f(x: i64): i64 =>\n    return x;\nprint(f(1))", Some("fn f(x: i64): i64 =>\n    ret x\nprint(f(1))")),
    ("let d = [\"a\": 1]\nif \"a\" in d => print(d[\"a\"])", Some("let d = [\"a\": 1]\nif d.contains(\"a\") => print(d[\"a\"])")),
    ("let x = 1 if true else 2\nprint(x)", Some("let x = if true => 1 else => 2\nprint(x)")),
    ("let xs = vec![1, 2]\nprint(xs)", Some("let xs = [1, 2]\nprint(xs)")),
    ("let s = String::from(\"a\")\nprint(s)", Some("let s = str(\"a\")\nprint(s)")),
    ("let xs = [1, 2]\nlet n = xs.iter().map(x => x + 1).collect()\nprint(n)", Some("let xs = [1, 2]\nlet n = xs.map(x => x + 1)\nprint(n)")),
    ("let s = \"a\"\nprint(s.clone(), s.to_owned())", Some("let s = \"a\"\nprint(s, s)")),
    ("global x", None),
    ("assert 1 == 1", Some("assert(1 == 1)")),
    (r#"assert 1 == 1, "math""#, Some(r#"assert(1 == 1, "math")"#)),
    ("let x = 1\ndel x", None),
    ("let s = r\"a\\d{2}\"\nprint(s)", Some("let s = \"\"\"a\\d{2}\"\"\"\nprint(s)")),
    ("let s = '''\n    a\n    '''\nprint(s)", Some("let s = \"\"\"\n    a\n    \"\"\"\nprint(s)")),
    (r#"print(json.parse("{}")!)"#, Some(r#"print(json.parse("\{\}")!)"#)),
    (r#"let j = json.parse("{"a": 1}")!"#, None),
    ("let s = \"12\"\nprint(i64(s)!, i64(s) ?? 0, f64(s)!)", Some("let s = \"12\"\nprint(to_i64(s)!, to_i64(s) ?? 0, to_f64(s)!)")),
    ("let r = run([\"ls\"])\nprint(r.out.lines.map(x => x.upper).reversed)\nlet s = \"ab\"\nprint(s.chars.reversed())", Some("let r = run([\"ls\"])\nprint(r.out.lines().map(x => x.upper()).reversed())\nlet s = \"ab\"\nprint(s.chars().reversed())")),
    ("let xs = [\"a\"]\nprint(map(x => x.upper(), xs))", Some("let xs = [\"a\"]\nprint(xs.map(x => x.upper()))")),
    ("mut m = [\"a\": 1]\nm.insert(\"b\", 2)\nprint(m)", Some("mut m = [\"a\": 1]\nm[\"b\"] = 2\nprint(m)")),
    ("for i, x := range [1, 2] {\n    print(i, x)\n}", Some("for i, x in [1, 2] =>\n    print(i, x)")),
    ("mut n = 0\nfor n < 3 {\n    n += 1\n}\nprint(n)", Some("mut n = 0\nwhile n < 3 =>\n    n += 1\nprint(n)")),
    ("let x: i64? = some(1)\nif let Some(y) = x {\n    print(y)\n}", Some("let x: i64? = some(1)\nif let y = x =>\n    print(y)")),
    ("func add(a int, b int) int {\n\treturn a + b\n}\nfmt.Println(add(1, 2))", Some("fn add(a: i64, b: i64): i64 =>\n    ret a + b\nprint(add(1, 2))")),
    ("let n = 1\nfn f() => n = 2\nf()", None),
    ("let count = 1\nprint(cuont)", Some("let count = 1\nprint(count)")),
    ("let user = 1\nprint(users)", None),
    ("let x = 1\nif x > 0 =>\n    y = 2\nprint(y)", None),
    (r#"print("\x41\u0042")"#, Some(r#"print("\u{41}\u{42}")"#)),
    (r#"print("\d+")"#, Some(r#"print("""\d+""")"#)),
    (r#"print("a\/b")"#, None),
    (r#"print(re.test("a (b)", "\(\w\)"))"#, Some(r#"print(re.test("a (b)", """\(\w\)"""))"#)),
    (r#"let p = "\\d{4}""#, Some(r#"let p = """\d{4}""""#)),
    (r#"print(re.test("abcd", "[a-z]{4}"))"#, Some(r#"print(re.test("abcd", """[a-z]{4}"""))"#)),
    (r#"print(re.test("abcd", "[a-z]{2,}"))"#, Some(r#"print(re.test("abcd", "[a-z]\{2,\}"))"#)),
    ("let s = \"a1\"\nprint(re.search(r\"\\d\", s))", Some("let s = \"a1\"\nprint(re.find(s, \"\"\"\\d\"\"\"))")),
    ("let s = \"a1\"\nprint(re.findall(s, \"a\"))", Some("let s = \"a1\"\nprint(re.all(s, \"a\"))")),
    ("let s = \"a1\"\nlet p = \"a\"\nprint(re.search(p, s))", None),
    ("let s = \"a1\"\nprint(re.sub(\"a\", \"b\", s))", None),
    ("let s = \"a1\"\nprint(re.replace(s, \"(a)\", \"\\\\1-\"))", Some("let s = \"a1\"\nprint(re.replace(s, \"(a)\", \"$1-\"))")),
    (r#"let p = re.compile("a")"#, None),
    ("let xs = [3, 1]\nfor x in xs.sorted() { if x > 1 { print(x) } }", Some("let xs = [3, 1]\nfor x in xs.sorted() => if x > 1 => print(x)")),
    ("fn f(x: Vec<Vec<i64>>) => x.len\nprint(f([[1]]))", Some("fn f(x: [[i64]]) => x.len\nprint(f([[1]]))")),
    ("let x = .5\nprint(x)", Some("let x = 0.5\nprint(x)")),
    (r#"print("%.2f and %d" % (1.5, 2))"#, Some(r#"print("{fixed(1.5, 2)} and {2}")"#)),
    ("let x = 3\nprint(\"a\" if x == 1 else \"b\" if x == 2 else \"c\")", Some("let x = 3\nprint(if x == 1 => \"a\" else => if x == 2 => \"b\" else => \"c\")")),
    ("fn f() =>\r\n    return 1;\r\nprint(f());\r\n", Some("fn f() =>\r\n    ret 1\r\nprint(f())\r\n")),
    ("let f = (a, b) => a + b\nprint(f(1, 2))", Some("fn f(a, b) => a + b\nprint(f(1, 2))")),
    ("print(sum(x * 2 for x in [1, 2]))", Some("print(sum([1, 2].map(x => x * 2)))")),
    ("struct P {\n    x: i64\n}\nfn f(xs: Vec<i64>) -> Option<i64> {\n    Some(xs[0])\n}\nprint(f([1]))", Some("struct P:\n    x: i64\nfn f(xs: [i64]): i64? =>\n    some(xs[0])\nprint(f([1]))")),
    ("type P struct {\n\tX int\n}\nprint(P(1))", Some("struct P:\n    X: i64\nprint(P(1))")),
    ("let names = []string{\"a\"}\nprint(names)", Some("let names = [\"a\"]\nprint(names)")),
    ("let n = 1\nprint(\"n: \\(n + 1)\")", Some("let n = 1\nprint(\"n: {n + 1}\")")),
    ("let user = [\"name\": \"Ann\", \"age\": 30]\nprint(user)", Some("let user: json = [\"name\": \"Ann\", \"age\": 30]\nprint(user)")),
    (r#"print([1, "a"])"#, None),
    ("const fs = require(\"fs\");\nprint(1)", Some("print(1)")),
    ("let d = [\"a\": 1]\nprint(d.items())", None),
    ("for x in [\"b\", \"a\"] {\n}", None),
    ("let xs: [i64] = []\nprint(xs.isEmpty)", None),
    ("if true => print(1); print(2)", None),
    ("let xs = [1]\nlet n = xs.length;", Some("let xs = [1]\nlet n = xs.len")),
    ("let i = 1\nprint(i++)", None),
    (r#"print("{{1}}")"#, None),
    (r#"print("{1:^5}")"#, None),
    ("let f = [1, 2, 3]\nprint(f[::2])", None),
    (r#"print("a" "b")"#, None),
    ("let f = [1, 2, 3]\nprint(f[0:2:1])", None),
];

#[test]
fn slips() {
    run_all(SLIPS, |(before, want)| {
        let check = flash_with(&["check", "-", "--json"], before);
        let check = String::from_utf8_lossy(&check.stdout).into_owned();
        let o = flash_with(&["fix", "-"], before);
        let (got, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let ok = match want {
            Some(want) => o.status.success() && got == *want,
            None => check.contains("\"help\":\"") && (got == *before || !o.status.success()),
        };
        (!ok).then(|| format!("--- before\n{before}\n--- after\n{got}\n--- check\n{check}\n--- fix\n{err}"))
    });
}

/// Habits from other languages are repaired without help.
#[test]
fn fix_command() {
    let o = flash_with(
        &["fix", "-"],
        "// total\nfunc add(a: int, b: int) -> int:\n    return a + b\nvar total = 0\nfor i in 0..3:\n    total++\nlet n = 1\nn += add(1, 2)\nprintln(total, n)\n",
    );
    assert!(
        o.status.success(),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(flash_with(&["run", "-"], &String::from_utf8_lossy(&o.stdout)).stdout, b"3 4\n");
}

/// A client and a server, both written in FLASH.
#[test]
fn mcp_round_trip() {
    let client = r#"
let me = args()[0]
let m = mcp.open([me, "mcp"])!
print(m.mcp, m.tools()!.len)
print(m.call("flash_run", ["source": "print(6 * 7)"])!.text().trim())
print(m.call("nope", [:]) == none, error())
print(m.close())
"#;
    let o = flash_with(&["run", "-", "--", env!("CARGO_BIN_EXE_flash")], client);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(out, "2026-07-28 6\n42\ntrue tools/call: Unknown tool: nope\n0\n");
    // Clients from before 2026-07 start with a handshake.
    let old = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"ping"}
"#;
    let o = flash_with(&["mcp"], old);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(out.lines().count(), 2);
    assert!(out.contains("\"protocolVersion\":\"2025-11-25\"") && out.ends_with("\"id\":2,\"result\":{}}\n"));
}

/// Every ```flash block in the documentation must be a program without errors.
/// Whether this computer has a browser that `web` can use.
fn has_browser() -> bool {
    let o = flash_with(&["run", "-"], "print(web_browser() != none)");
    let found = o.stdout == b"true\n";
    if !found {
        eprintln!("skipped: no browser of the Chrome family");
    }
    found
}

#[test]
fn web_pages() {
    if !has_browser() {
        return;
    }
    run_all(&programs("tests/web"), |file| {
        let o = flash(&["run", file]);
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let ok = out == read(&file.replace(".fl", ".out")) && err.is_empty();
        (!ok).then(|| format!("{file}\n{out}\n{err}"))
    });
}

/// An AI can keep a page open between calls, and a failed action does not stop the server.
#[test]
fn mcp_screen() {
    if !has_browser() {
        return;
    }
    let call = |args: &str| {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"flash_screen\",\"arguments\":{args}}}}}\n"
        )
    };
    let input: String = [
        r#"{"action":"look"}"#,
        r#"{"action":"open","target":"tests/web/page.html"}"#,
        r#"{"action":"fill","target":"Your name","text":"Bo"}"#,
        r#"{"action":"press","target":"nonsense"}"#,
        r#"{"action":"tap","target":"Send"}"#,
        r#"{"action":"look"}"#,
        r#"{"action":"see","target":"Nowhere"}"#,
        r#"{"action":"tap","target":"Second page"}"#,
        r#"{"action":"see","target":"Second"}"#,
        r#"{"action":"press","target":"back"}"#,
        r#"{"action":"see","target":"Orders"}"#,
        r#"{"action":"shot"}"#,
    ]
    .iter()
    .map(|a| call(a))
    .collect();
    let o = flash_with(&["mcp"], &input);
    let out = String::from_utf8_lossy(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    let want = [
        "no screen is open",
        "done",
        "done",
        "unknown key",
        "done",
        "sent Bo s false",
        "no \\\"Nowhere\\\" on the screen",
        "done",
        "Second",
        "done",
        "Orders",
        "\"data\":\"iVBORw0KGgo",
    ];
    assert_eq!(lines.len(), want.len(), "{out}");
    for (line, want) in lines.iter().zip(want) {
        assert!(line.contains(want), "no {want} in {line}");
    }
    let failed = |l: &&&str| l.contains("\"isError\":true");
    assert_eq!(lines.iter().filter(failed).count(), 3, "{out}");
}

#[test]
fn documentation_examples() {
    let mut count = 0;
    for file in [
        "README.md",
        "skills/flash/SKILL.md",
        "skills/flash/more.md",
        "specs/language.md",
        "specs/memory-model.md",
    ] {
        // GitHub does not know `flash`, so the README asks for the colors of Rust.
        let text = read(file).replace("```rust flash\n", "```flash\n");
        for block in text.split("```flash\n").skip(1) {
            let code = block.split("```").next().unwrap();
            let src = flashc::diag::Source::new(file, code);
            let (program, diags) = flashc::analyze(&src, true);
            let errors: String = diags.iter().map(|d| src.render(d)).collect();
            assert!(program.is_some(), "{file}:\n{code}\n{errors}");
            count += 1;
        }
    }
    assert!(count > 5);
}

/// Applying a suggested fix must give a program with no errors.
#[test]
fn fixes_work() {
    let dir = std::env::temp_dir().join(format!("flash-fixes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in
        ["unknown_name", "unknown_fn", "assign_let", "mix_int_float", "semicolon", "arrow", "unknown_type"]
    {
        let file = format!("tests/fail/{name}.fl");
        let src = flashc::diag::Source::new(&file[..], read(&file));
        let (_, diags) = flashc::analyze(&src, false);
        let fix = diags.iter().find_map(|d| d.fix.as_ref()).unwrap_or_else(|| panic!("{name}: no fix"));
        let mut text = src.user_text().to_string();
        text.replace_range(fix.span.start as usize..fix.span.end as usize, &fix.text);
        let (_, after) = flashc::analyze(&flashc::diag::Source::new("fixed.fl", &text[..]), false);
        assert!(!after.iter().any(|d| d.is_error()), "{name}:\n{text}\n{after:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A small random number generator, so that failures can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

/// Damages a program in one of several ways.
fn damage(text: &str, r: &mut Random) -> String {
    const PIECES: &str = r##"" ' ` """ ''' { } ( ) [ ] ; : => -> = ? ! | & . .. // /* */ # \ é 😀 $ @ ++ -- ** := === f" r"
        f' 0x 1e 9_u8 in not is and or as if else for while let mut fn struct class match lambda return async pub elif
        {} {a:1} -1 Vec< >> None x::y % vec![ println!( .format( ?1:2 (((((((( ]]]] test ret [: +% 'ab' "{ "{x:.2f}" \u{ \x4 ..= , , ,"##;
    let pieces: Vec<&str> = PIECES
        .split_whitespace()
        .chain(["\t", "\r", "\r\n", "\n", "\n    ", "\n\t", "\u{a0}", "\u{feff}", "\0", " "])
        .collect();
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    let line = r.below(lines.len());
    match r.below(10) {
        0 if !lines.is_empty() => {
            lines.remove(line);
            return lines.concat();
        }
        1 if !lines.is_empty() => {
            lines.insert(r.below(lines.len()), lines[line]);
            return lines.concat();
        }
        2 => return lines[..line].concat() + "   " + &lines[line..].concat(),
        3 if r.below(10) == 0 => return text.replace('\n', "\r\n"),
        3 if r.below(5) == 0 => return text.replace("    ", "\t"),
        4 => return text.replacen("=>", ["{", ":", "", "= >"][r.below(4)], 1 + r.below(3)),
        _ => {}
    }
    let at = |n: usize| (0..=n).rev().find(|i| text.is_char_boundary(*i)).unwrap();
    let from = at(r.below(text.len() + 1));
    let to = at((from + r.below(6)).min(text.len())).max(from);
    let piece = pieces[r.below(pieces.len())];
    let space = ["", " "][r.below(2)];
    match r.below(3) {
        0 => format!("{}{}", &text[..from], &text[to..]),
        1 => format!("{}{space}{piece}{space}{}", &text[..from], &text[from..]),
        _ => format!("{}{piece}{}", &text[..from], &text[to..]),
    }
}

/// Damaged programs give errors at places that exist, quickly and without a
/// crash, and their fixes come to an end. `FLASH_FUZZ=count,seed` runs more.
#[test]
fn damaged_programs() {
    let var = std::env::var("FLASH_FUZZ").unwrap_or("300,1".into());
    let (count, seed) = var.split_once(',').unwrap();
    let mut r = Random(seed.parse::<u64>().unwrap().wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut files = programs("tests/pass");
    files.extend(programs("tests/fail"));
    files.push("tools/mcp.fl".into());
    let mut texts: Vec<String> = files.iter().map(|f| read(f)).collect();
    texts.extend(SLIPS.iter().map(|s| s.0.to_string()));
    for _ in 0..count.parse().unwrap() {
        let mut text = texts[r.below(texts.len())].clone();
        for _ in 0..=r.below(3) {
            text = damage(&text, &mut r);
        }
        let first = text.clone();
        let start = std::time::Instant::now();
        let mut rounds = 0;
        loop {
            let src = flashc::diag::Source::new("x.fl", &text[..]);
            let result = std::panic::catch_unwind(|| flashc::analyze(&src, true));
            let Ok((program, diags)) = result else { panic!("crash on:\n{text}") };
            for d in &diags {
                let ok = |s: flashc::diag::Span, end: usize| {
                    s.end as usize <= end && src.text.get(s.start as usize..s.end as usize).is_some()
                };
                // An error may point at the line end that follows the program.
                let fits =
                    ok(d.span, text.len() + 1) && d.fix.as_ref().is_none_or(|f| ok(f.span, text.len()));
                assert!(fits, "{d:?}\n{text}");
                src.render(d);
            }
            let fixed = src.apply_fixes(&diags).0;
            assert!(program.is_none() || fixed == text, "changed a correct program:\n{text}\n{fixed}");
            if fixed == text {
                break;
            }
            text = fixed;
            rounds += 1;
            assert!(rounds < 60, "the fixes never end:\n{first}\n--- became\n{text}");
        }
        assert!(start.elapsed().as_secs() < 5, "slow:\n{first}");
    }
}

#[test]
fn json_output() {
    let o = flash(&["check", "tests/fail/unknown_name.fl", "--json"]);
    let out = String::from_utf8(o.stdout).unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(out, read("tests/json/unknown_name.json"));
}

#[test]
fn output_is_deterministic() {
    let ir = || flash(&["build", "tests/pass/inference.fl", "--emit", "llvm"]).stdout;
    let first = ir();
    assert!(!first.is_empty());
    for _ in 0..5 {
        assert_eq!(first, ir());
    }
}

/// Answers with the request that arrived; `/moved` leads to `/new`.
fn echo_server() -> String {
    use std::io::{BufRead, BufReader, Read};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut from = BufReader::new(stream.unwrap());
            let (mut head, mut size) = (Vec::new(), 0);
            loop {
                let mut line = String::new();
                from.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    size = n.trim().parse().unwrap();
                }
                if line.starts_with("Expect:") {
                    from.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
                }
                head.push(line.trim().to_string());
            }
            let mut body = vec![0; size];
            from.read_exact(&mut body).unwrap();
            let zeros = body.iter().filter(|b| **b == 0).count();
            let said = format!("{} {size} {zeros}", head[0]);
            let to = from.get_mut();
            let first = if head[0].contains("/moved") { "303 See Other\r\nLocation: /new" } else { "200 OK" };
            let size = said.len();
            let _ = write!(to, "HTTP/1.1 {first}\r\nConnection: close\r\nContent-Length: {size}\r\n\r\n");
            if !head[0].starts_with("HEAD") {
                let _ = to.write_all(said.as_bytes());
            }
        }
    });
    address
}

#[test]
fn http_requests() {
    let program = r#"
let at = args()[0]
fn show(r: Response?) => if r == none => print("none", error()) else => print(r.status, r.body)
show(http.request("GET", "{at}/a?x=[1-3]&y=\{a,b\}", [:], ""))
print(http.post("{at}/moved", ["a": 1])!)
show(http.request("POST", "{at}/empty", [:], ""))
show(http.request("HEAD", at, [:], ""))
show(http.request("PUT", at, [:], "@/etc/hosts"))
show(http.request("POST", "{at}/zero", [:], "a\0b"))
show(http.request("POST", "{at}/large", [:], "x".repeat(11000000)))
show(http.request("GET", at, ["A": "1\r\nB: 2"], ""))
show(http.request("GET / HTTP/1.1\nB: 2\n", at, [:], ""))
print(http.get("file:///etc/hosts") == none)
"#;
    let o = flash_with(&["run", "-", "--", &echo_server()], program);
    let refused = "none the method, address and headers of a request cannot contain a line break\n";
    let want = [
        "200 GET /a?x=[1-3]&y={a,b} HTTP/1.1 0 0\n",
        "GET /new HTTP/1.1 0 0\n",
        "200 POST /empty HTTP/1.1 0 0\n",
        "200 \n",
        "200 PUT / HTTP/1.1 11 0\n",
        "200 POST /zero HTTP/1.1 3 1\n",
        "200 POST /large HTTP/1.1 11000000 0\n",
        refused,
        refused,
        "true\n",
    ];
    assert_eq!(String::from_utf8_lossy(&o.stdout), want.concat(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// An empty folder for one test.
fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn build_keeps_the_source() {
    let dir = folder("keeps");
    let app = dir.join("app.fl");
    std::fs::write(&app, "print(1)").unwrap();
    for (out, why) in [
        ("./app.fl", "overwrite the source"),
        ("../keeps/app.fl", "overwrite the source"),
        ("no/app", "folder does not exist"),
        (".", "it is a folder"),
    ] {
        let o = Command::new(env!("CARGO_BIN_EXE_flash"))
            .current_dir(&dir)
            .args(["build", "app.fl", "-o", out])
            .env("FLASH_CACHE_DIR", env!("CARGO_TARGET_TMPDIR"))
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&o.stderr).contains(why), "{o:?}");
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "print(1)");
    }
}

/// The cache is only for its owner, and repairs itself.
#[test]
fn cache_folder() {
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("cache").join("new");
    let run = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_flash"));
        c.current_dir(root()).args(["run", "tests/pass/hello.fl"]).env("FLASH_CACHE_DIR", &dir);
        c.output().unwrap()
    };
    let want = read("tests/pass/hello.out");
    assert_eq!(String::from_utf8_lossy(&run().stdout), want);
    for d in [&dir, &dir.join("bin")] {
        assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700);
    }
    let programs = || std::fs::read_dir(dir.join("bin")).unwrap().map(|f| f.unwrap().path());
    let old = std::time::SystemTime::UNIX_EPOCH;
    programs().for_each(|p| std::fs::File::open(p).unwrap().set_modified(old).unwrap());
    assert_eq!(String::from_utf8_lossy(&run().stdout), want);
    assert!(programs().all(|p| p.metadata().unwrap().modified().unwrap() > old), "used, so not the oldest");
    programs().for_each(|p| std::fs::write(p, "").unwrap());
    assert_eq!(String::from_utf8_lossy(&run().stdout), want, "after a crash of the computer");
}

#[test]
fn odd_surroundings() {
    use std::os::unix::ffi::OsStrExt;
    let mut flash = Command::new(env!("CARGO_BIN_EXE_flash"));
    let o = flash.arg("run").arg(std::ffi::OsStr::from_bytes(b"\xff.fl")).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("is not UTF-8"));
    // Nobody reads the output: that is not a crash.
    let script = "{ sleep 0.2; \"$0\" skill; } | true";
    let o = Command::new("/bin/sh").args(["-c", script, env!("CARGO_BIN_EXE_flash")]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stderr), "");
}

/// The profile goes away even if it cannot be deleted at first, because helpers
/// of the browser still use it.
#[test]
fn browser_profile_is_removed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("profile");
    let browser = dir.join("browser");
    let script = r#"#!/bin/sh
for a in "$@"; do case "$a" in --user-data-dir=*) d=${a#*=} ;; esac; done
mkdir "$d/busy" && touch "$d/busy/file" && chmod 500 "$d/busy"
echo "$d" > "$0.profile"
(sleep 0.3; chmod 700 "$d/busy") &
"#;
    std::fs::write(&browser, script).unwrap();
    std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
    let program = "set_env(\"FLASH_BROWSER\", args()[0])\nprint(web.open(\"about:blank\") == none)";
    let o = flash_with(&["run", "-", "--", browser.to_str().unwrap()], program);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "true\n");
    let profile = std::fs::read_to_string(dir.join("browser.profile")).unwrap();
    assert!(!Path::new(profile.trim()).exists(), "{profile}");
}

/// Endless recursion also stops the programs that this one started.
#[test]
fn stack_overflow_stops_programs() {
    let program = "fn f(n) => if n < 0 => 0 else => 1 + f(n + 1) * 2
let p = spawn([\"/bin/sh\", \"-c\", \"echo $$; exec sleep 60\"])!
print(p.recv()!)
print(f(1))";
    let o = flash_with(&["run", "-"], program);
    assert_eq!(o.status.code(), Some(101));
    let id = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let runs = || Command::new("kill").args(["-0", &id]).output().unwrap().status.success();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while runs() {
        assert!(std::time::Instant::now() < end, "{id} still runs");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn unfinished_commands_say_so() {
    let o = flash(&["fmt", "x.fl"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("not implemented yet"));
}

/// A tool of `flash mcp` cannot run for ever or fill the memory of the AI.
#[test]
fn mcp_limits() {
    let src = r#"let m = mcp.open([args()[0], "mcp"])!
let long = m.call("flash_run", ["source": "for i in 0..200000 => print(i)"])!.text()
print(long.len < 21000, long.starts_with("0\n1\n"), long.ends_with("199999\n"))
print(m.call("flash_run", ["source": "while true => sleep(0.1)", "seconds": 0.5]) == none, error())
m.close()
let p = spawn(["sleep", "9"])!
print(p.send("x".repeat(3000000), 0.2), error())
"#;
    let o = flash_with(&["run", "-", "--", env!("CARGO_BIN_EXE_flash")], src);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(
        out,
        "true true true\ntrue flash_run: exit code 124\nstopped after 0.5 seconds\nfalse the process does not read its input\n"
    );
}

/// The guide is copied to where AI tools look, but not over another skill.
#[test]
fn skill_install() {
    let home = std::env::temp_dir().join(format!("flash-skill-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let install = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_flash"))
            .args([&["skill", "install"], extra].concat())
            .env("HOME", &home)
            .output()
            .unwrap()
    };
    for _ in 0..2 {
        let o = install(&[]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 3);
    }
    assert!(home.join(".codex/skills/flash/video.md").exists() && !home.join(".gemini").exists());
    let project = home.join("project");
    std::fs::create_dir_all(project.join(".claude/skills/flash")).unwrap();
    std::fs::write(project.join(".claude/skills/flash/SKILL.md"), "another").unwrap();
    let o = install(&[project.to_str().unwrap()]);
    assert!(!o.status.success());
    assert_eq!(std::fs::read_to_string(project.join(".claude/skills/flash/SKILL.md")).unwrap(), "another");
    std::fs::remove_dir_all(&home).unwrap();
}
