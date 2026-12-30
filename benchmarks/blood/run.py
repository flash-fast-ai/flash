#!/usr/bin/env python3
"""FLASH, Blood, C and Python on tests from https://blood-lang.org.

    BLOOD=path/to/blood KERNELS=path/to/blood-benchmarks/benches/clbg-kernels \
        python3 benchmarks/blood/run.py [test ...] > benchmarks/blood/RESULTS.md

`KERNELS` is a folder of https://github.com/anomalyco/blood-benchmarks; its
Blood and C programs are used as they are. Python runs once where it is slow.
"""
import hashlib
import json
import os
import platform
import random
import shutil
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "programs")
FLASH = os.path.join(HERE, "../../target/release/flash")
BLOOD, KERNELS = os.environ["BLOOD"], os.path.abspath(os.environ["KERNELS"])
OUT = os.environ.get("OUT", os.path.join(HERE, "out"))
RUNS = 15
PYTHON = 3  # It is slow, and nobody needs its decimals.
LEVEL = 0.02  # Smaller differences say nothing.
FIVE = ["nbody", "spectral-norm", "fannkuch-redux", "mandelbrot", "binary-trees"]


def data():
    orders, log, floats = (os.path.join(OUT, f) for f in ("orders.json", "app.log", "floats.txt"))
    r = random.Random(7)
    if not os.path.exists(orders):
        items = [
            {
                "id": i,
                "customer": {"name": f"user{r.randrange(9999)}", "tags": ["a", "b", "new"][: r.randrange(4)]},
                "price": round(r.random() * 500, 2),
                "paid": r.random() < 0.6,
                "note": f'line "{i}" text',
            }
            for i in range(130000)
        ]
        json.dump(items, open(orders, "w"))
    if not os.path.exists(log):
        words = "start stop user disk net ok slow retry done queue".split()
        with open(log, "w") as f:
            for i in range(800000):
                level = "ERROR" if r.random() < 0.02 else "INFO"
                rest = "the quick brown fox"[: r.randrange(20)]
                a, b, n = r.choice(words), r.choice(words), r.randrange(10**9)
                f.write(f"2026-12-{i % 28 + 1:02} {i:06} {level} {a} {b} id={n} {rest}\n")
    if not os.path.exists(floats):
        gen = os.path.join(KERNELS, "../float-url/data/gen.py")
        subprocess.run([sys.executable, "-I", gen, OUT], check=True, capture_output=True)
    return {"orders": orders, "search": log, "regex": log, "floats": floats}


def build(name):
    """The command for each language."""
    exe = lambda lang: os.path.join(OUT, f"{lang}-{name}")
    kernel = name in FIVE
    src = os.path.join(KERNELS if kernel else SRC, name)
    subprocess.run([FLASH, "build", "-O3", f"{SRC}/{name}.fl", "-o", exe("flash")], check=True, capture_output=True)
    # From a copy, because Blood may run in a sandbox that cannot see this folder.
    copy = os.path.join(OUT, "src", name)
    os.makedirs(copy, exist_ok=True)
    for file in ("main.blood", "package.blood", "package.lock"):
        if os.path.exists(os.path.join(src, file)):
            shutil.copy(os.path.join(src, file), copy)
    cmd = [BLOOD, "build", ".", "--release", "-o", exe("blood")]
    done = subprocess.run(cmd, cwd=copy, capture_output=True, text=True)
    if done.returncode:
        sys.exit(done.stdout + done.stderr)
    if kernel:
        # Blood's own flags; without the last one C rounds differently.
        flags = ["-O3", "-march=native", "-ffp-contract=off"]
        subprocess.run(["clang", *flags, f"{src}/c/main.c", "-o", exe("c"), "-lm"], check=True, capture_output=True)
    commands = {"FLASH": [exe("flash")], "Blood": [exe("blood")]}
    if kernel:
        commands["C"] = [exe("c")]
    return commands | {"Python": [sys.executable, f"{SRC}/{name}.py"]}


def once(cmd):
    start = time.perf_counter()
    out = subprocess.run(cmd, capture_output=True, check=True).stdout
    return (time.perf_counter() - start) * 1000, hashlib.sha256(out).hexdigest()


def main():
    os.makedirs(OUT, exist_ok=True)
    files, rows, sizes = data(), [], []
    load = os.getloadavg()[0]
    for name in sys.argv[1:] or FIVE + list(files):
        commands = build(name)
        times = {lang: [] for lang in commands}
        outputs = set()
        for i in range(RUNS + 1):
            # Each round starts with another one: nobody is always first.
            order = list(commands.items())
            for lang, cmd in order[i % len(order) :] + order[: i % len(order)]:
                if lang == "Python" and i > (0 if name in FIVE else PYTHON):
                    continue
                ms, out = once(cmd + ([files[name]] if name in files else []))
                outputs.add(out)
                if i > 0 or (lang == "Python" and name in FIVE):
                    times[lang].append(ms)
        if len(outputs) != 1:
            sys.exit(f"{name}: the outputs differ")
        ms = {lang: statistics.median(t) for lang, t in times.items()}
        cell = lambda lang: f"{ms[lang]:,.{int(ms[lang] < 1000)}f}" if lang in ms else "–"
        ratio = ms["Blood"] / ms["FLASH"]
        first = "level" if abs(ratio - 1) < LEVEL else "FLASH" if ratio > 1 else "Blood"
        cells = [cell(x) for x in ("FLASH", "Blood", "C", "Python")]
        rows.append(f"| {name} | {' | '.join(cells)} | {first}, {ratio:.2f}× |")
        sizes.append([os.path.getsize(commands[x][0]) for x in ("FLASH", "Blood")])
        print(rows[-1], file=sys.stderr)
    version = lambda *cmd: subprocess.run(cmd, capture_output=True, text=True).stdout.split("\n")[0].strip()
    chip = version("sysctl", "-n", "machdep.cpu.brand_string") if shutil.which("sysctl") else platform.processor()
    print("# FLASH next to Blood\n\nWritten by `benchmarks/blood/run.py`; see [README.md](README.md).\n")
    print(f"- {chip}, {platform.platform()}; load average {load:.1f} at the start")
    print(f"- {version(FLASH, 'version')}; {version(BLOOD, '--version')}")
    print(f"- {version('clang', '--version')}; Python {platform.python_version()}")
    print(f"- Milliseconds for the whole program, median of {RUNS} rounds after one that does not count;")
    print(f"  Python ran the first five once and the others {PYTHON} times. All outputs are identical.")
    print(f"- The last column is Blood's time divided by FLASH's. Under {LEVEL:.0%} apart counts as level.\n")
    print("| Test | FLASH | Blood | C | Python | Faster |\n|---|--:|--:|--:|--:|---|")
    print("\n".join(rows))
    small, large = (sorted(s[i] for s in sizes) for i in (0, 1))
    print(f"\nExecutables: FLASH {small[0] // 1000}–{small[-1] // 1000} kB, Blood {large[0] // 1000}–{large[-1] // 1000} kB.")


main()
