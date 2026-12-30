#!/usr/bin/env python3
"""Compare FLASH with other languages on the programs in benchmarks/programs.

    benchmarks/run.py            source size, compile time, edit-to-run, run time, binary size
    benchmarks/run.py --syntax   source size only (needs no other compilers)

Each program is first checked to print the same output in every language.
Languages whose compiler is not installed are skipped and listed; "–" marks a
program not written in that language. Method and
limits: benchmarks/README.md. Standard library only.
"""
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
FLASH = HERE.parent / "target/release/flash"
PROGRAMS = ["hello", "fizzbuzz", "fib", "primes", "spring", "words", "matrix"]
TIMED = ["fib", "primes", "spring", "words", "matrix"]
# Source sizes are added up over the programs that every language has.
SHARED = PROGRAMS[:5]

# name: (source file, compile command, run command, version command, tool)
LANGS = {
    "FLASH": ("main.fl", [str(FLASH), "build", "{src}", "-O3", "-o", "{exe}"], ["{exe}"], [str(FLASH), "version"]),
    "C": ("main.c", ["clang", "-O3", "-ffp-contract=off", "{src}", "-o", "{exe}"], ["{exe}"], ["clang", "--version"]),
    "C++": ("main.cpp", ["clang++", "-std=c++20", "-O3", "-ffp-contract=off", "{src}", "-o", "{exe}"], ["{exe}"], ["clang++", "--version"]),
    "Rust": ("main.rs", ["rustc", "-Copt-level=3", "{src}", "-o", "{exe}"], ["{exe}"], ["rustc", "--version"]),
    "Rust, overflow checks": ("main.rs", ["rustc", "-Copt-level=3", "-Coverflow-checks=on", "{src}", "-o", "{exe}"], ["{exe}"], ["rustc", "--version"]),
    "Go": ("main.go", ["go", "build", "-o", "{exe}", "{src}"], ["{exe}"], ["go", "version"]),
    "Swift": ("main.swift", ["swiftc", "-O", "{src}", "-o", "{exe}"], ["{exe}"], ["swiftc", "--version"]),
    "Java": ("Main.java", ["javac", "-d", "{exe}.d", "{src}"], ["java", "-cp", "{exe}.d", "Main"], ["java", "--version"]),
    "Python": ("main.py", None, ["python3", "{src}"], ["python3", "--version"]),
}

# From changed source to finished output, the way each tool runs a program during
# development: no optimization flags. A command that needs two steps is a list of two.
EDIT_RUN = {
    "FLASH": [[str(FLASH), "run", "{src}"]],
    "C": [["clang", "{src}", "-o", "{exe}"], ["{exe}"]],
    "C++": [["clang++", "-std=c++20", "{src}", "-o", "{exe}"], ["{exe}"]],
    "Rust": [["rustc", "{src}", "-o", "{exe}"], ["{exe}"]],
    "Go": [["go", "run", "{src}"]],
    "Swift": [["swiftc", "{src}", "-o", "{exe}"], ["{exe}"]],
    "Java": [["java", "{src}"]],
    "Python": [["python3", "{src}"]],
}

TYPES = set("""i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 bool str char int long double float void
int64_t boolean float64 int64 Int Bool Double Body record""".split())
TOKEN = re.compile(r'''"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\w+(?:\.\d+)?|\.\.[=<]|\.\.\.|=>|->|::|:=|[-+*/%<>=!&|]=|\+\+|--|<<|>>|&&|\|\||[^\w\s]''')


def measure(text, ext):
    comment = "#" if ext in ("fl", "py") else "//"
    lines = [l.rstrip() for l in text.splitlines()]
    lines = [l for l in lines if l.strip() and not l.strip().startswith(comment)]
    toks = TOKEN.findall("\n".join(lines))
    code = [t for t in toks if t[0] not in "\"'"]
    return {
        # Indentation is layout, not typing: count each line without it.
        "characters": sum(len(re.sub(r"\s+", " ", l.strip())) for l in lines),
        "tokens": len(toks),
        "lines": len(lines),
        "punctuation": sum(len(t) for t in code if not re.match(r"\w", t)),
        "type names": sum(t in TYPES for t in code),
    }


def table(head, rows):
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" + "---:|" * (len(head) - 1))
    for r in rows:
        print("| " + " | ".join(str(c) for c in r) + " |")
    print()


def syntax():
    langs = [l for l in LANGS if "," not in l]
    data = {}
    for lang in langs:
        for p in PROGRAMS:
            f = HERE / "programs" / p / LANGS[lang][0]
            if f.exists():
                data[lang, p] = measure(f.read_text(), f.suffix[1:])
    print("## Source size\n\nCharacters (without indentation, comments and blank lines):\n")
    table(["Language", *PROGRAMS, "total of first five"],
          [[l, *(data[l, p]["characters"] if (l, p) in data else "–" for p in PROGRAMS),
            sum(data[l, p]["characters"] for p in SHARED)] for l in langs])
    keys = ["tokens", "lines", "punctuation", "type names"]
    print("Totals over the first five programs:\n")
    table(["Language", *keys], [[l, *(sum(data[l, p][k] for p in SHARED) for k in keys)] for l in langs])


def fill(cmd, src, exe):
    return [c.format(src=src, exe=exe) for c in cmd]


def seconds(cmd):
    t = time.perf_counter()
    r = subprocess.run(cmd, capture_output=True, text=True)
    dt = time.perf_counter() - t
    if r.returncode:
        sys.exit(f"failed: {' '.join(cmd)}\n{r.stderr}")
    return dt, r.stdout


def native():
    if not FLASH.exists():
        sys.exit("build the compiler first: cargo build --release")
    langs = [l for l in LANGS if shutil.which((LANGS[l][1] or LANGS[l][2])[0])]
    skipped = [l for l in [*LANGS, "Zig"] if l not in langs]
    OUT.mkdir(exist_ok=True)

    def paths(lang, p):
        return HERE / "programs" / p / LANGS[lang][0], OUT / (p + "-" + re.sub(r"\W+", "_", lang.replace("+", "p")))

    def build(job):
        lang, p = job
        if LANGS[lang][1]:
            seconds(fill(LANGS[lang][1], *paths(lang, p)))

    # Building all programs at once is safe: nothing is being timed yet.
    jobs = [(l, p) for l in langs for p in PROGRAMS if paths(l, p)[0].exists()]
    with ThreadPoolExecutor(max(1, (os.cpu_count() or 2) // 2)) as pool:
        list(pool.map(build, jobs))

    # Everything below runs alone, one process at a time.
    first = {}
    for lang, p in jobs:
        dt, out = seconds(fill(LANGS[lang][2], *paths(lang, p)))
        first[lang, p] = dt
        want = first.setdefault(("output", p), out)
        if out != want:
            sys.exit(f"{lang} {p}: different output\n{out}\nwanted\n{want}")

    print("## Environment\n")
    print(f"- {platform.platform()}, {platform.machine()}, {os.cpu_count()} CPUs")
    for l in langs:
        if "," not in l:
            r = subprocess.run(LANGS[l][3], capture_output=True, text=True)
            print(f"- {l}: {(r.stdout or r.stderr).splitlines()[0]}; `{' '.join(LANGS[l][1] or LANGS[l][2]).replace(str(FLASH), 'flash')}`")
    print(f"- Skipped, not installed: {', '.join(skipped) or 'none'}\n")

    rows = []
    for lang in langs:
        row = [lang]
        for p in TIMED:
            if (lang, p) not in first:
                row.append("–")
                continue
            # Slow programs vary little between runs, so the first run is enough.
            slow = first[lang, p] > 2
            ts = [first[lang, p]] if slow else [
                seconds(fill(LANGS[lang][2], *paths(lang, p)))[0] for _ in range(10)]
            row.append(f"{statistics.median(ts) * 1000:.0f} ({min(ts) * 1000:.0f}–{max(ts) * 1000:.0f})")
        rows.append(row)
    print("## Run time\n\nMilliseconds including process start: median (min–max) of 10 runs; 1 run if over 2 s.\n")
    table(["Language", *TIMED], rows)

    rows = []
    for lang in (l for l in langs if l in EDIT_RUN):
        ts = []
        src = OUT / ("edit-" + re.sub(r"\W+", "_", lang.replace("+", "p"))) / LANGS[lang][0]
        src.parent.mkdir(exist_ok=True)
        text = (HERE / "programs/hello" / LANGS[lang][0]).read_text()
        for i in range(11):
            want = f"Hello {time.time_ns()}"
            src.write_text(re.sub(r'"Hello[^"\\]*', '"' + want, text))
            # A new file each time, as a linker makes: macOS checks new programs once.
            exe = src.parent / f"program{i}"
            exe.unlink(missing_ok=True)
            t = 0
            for cmd in EDIT_RUN[lang]:
                dt, out = seconds(fill(cmd, src, exe))
                t += dt
            if want not in out:
                sys.exit(f"{lang}: the edit did not reach the output: {out}")
            ts.append(t)
        ts = ts[1:]  # The first run fills each tool's own caches.
        how = " && ".join(" ".join(c) for c in EDIT_RUN[lang]).replace(str(FLASH), "flash").format(src=LANGS[lang][0], exe="program")
        rows.append([lang, f"`{how}`", f"{statistics.median(ts) * 1000:.0f} ({min(ts) * 1000:.0f}–{max(ts) * 1000:.0f})"])
    print("## Edit to output\n\nMilliseconds from a changed `hello` to its finished output, development settings: median (min–max) of 10 edits, after one unmeasured edit.\n")
    table(["Language", "Command", "ms"], rows)

    rows = []
    for lang in langs:
        cmd = LANGS[lang][1]
        if not cmd:
            continue
        src, exe = paths(lang, "primes")
        ts = [seconds(fill(cmd, src, exe))[0] for _ in range(5)]
        size = f"{exe.stat().st_size / 1024:.0f}" if exe.exists() else "–"
        rows.append([lang, f"{statistics.median(ts) * 1000:.0f} ({min(ts) * 1000:.0f}–{max(ts) * 1000:.0f})", size])
    print("## Compile time and binary size\n\n`primes`, full optimization, median (min–max) of 5 builds; size in KiB, not stripped.\n")
    table(["Language", "ms", "KiB"], rows)


if __name__ == "__main__":
    print("<!-- Generated by benchmarks/run.py. Do not edit. -->\n")
    if "--syntax" not in sys.argv:
        native()
    syntax()
