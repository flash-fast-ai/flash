#!/usr/bin/env python3
"""Puts the measured numbers and the example programs into index.html.

    python3 website/build.py

Every number comes from a RESULTS.md in `benchmarks/`; nothing is typed here.
"""
import datetime
import json
import re
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
BENCH = HERE.parent / "benchmarks"


def rows(path):
    """The rows of the first table, as lists of cells."""
    lines = [l for l in path.read_text().splitlines() if l.startswith("|")]
    return [[c.strip() for c in l.strip("|").split("|")] for l in lines[2:]]


number = lambda s: None if s in ("–", "") else float(s.replace(",", "")) if "." in s else int(s.replace(",", ""))
NAMES = {
    "orders": "Best customers", "log": "Read a log", "commands": "Run commands", "web": "Test a web page",
    "mcp_client": "Use an MCP server", "mcp_server": "Write an MCP server", "primes": "Count primes",
}
TESTS = {
    "nbody": ("Planets", "Five planets, five million steps."),
    "spectral-norm": ("Matrix norm", "Floating-point arithmetic on a matrix that is never stored."),
    "fannkuch-redux": ("Flipping", "Every order of ten numbers, turned over again and again."),
    "mandelbrot": ("Mandelbrot", "A picture of 4,000 by 4,000 points."),
    "binary-trees": ("Trees", "Builds and drops millions of small objects."),
    "orders": ("JSON", "Reads 17 MB of JSON and adds up a part of it."),
    "search": ("Log search", "Finds the lines with a text in a 45 MB log."),
    "regex": ("Patterns", "All matches of a regular expression in that log."),
    "floats": ("Reading numbers", "Two million numbers from text."),
}

agent = {r[0]: r[1:] for r in rows(BENCH / "agent/RESULTS.md")}
tokens = {k: [number(x) for x in agent[k][:3]] for k in NAMES}
seven, six = agent["all seven"], agent["the six in Blood"]
race = {r[0]: r[1:] for r in rows(BENCH / "blood/RESULTS.md")}
guide = int(re.search(r"is (\d+) tokens", (BENCH / "agent/RESULTS.md").read_text())[1])
theirs = int(re.search(r"Blood's own guide: (\d+)", (BENCH / "agent/README.md").read_text())[1])

data = {
    "programs": [
        {
            "name": NAMES[k],
            "flash": (BENCH / f"agent/{k}.fl").read_text().rstrip(),
            "python": (BENCH / f"agent/{k}.py").read_text().rstrip(),
            "tokens": tokens[k][:2],
        }
        for k in ("web", "mcp_server", "orders", "mcp_client", "log")
    ],
    "tokens": [[NAMES[k], *tokens[k]] for k in NAMES],
    "tokenNote": f"All seven: {seven[0]} tokens in FLASH, {seven[1]} in Python. The six that exist in Blood: "
    f"{six[0]} in FLASH, {six[2]} in Blood, which has no browser control. Counted with OpenAI’s o200k_base; we wrote the tasks.",
    "race": [
        {
            "name": TESTS[k][0],
            "what": TESTS[k][1],
            "ms": {l: number(v) for l, v in zip(("FLASH", "Blood", "C", "Python"), race[k]) if number(v)},
        }
        for k in ("fannkuch-redux", "search", "mandelbrot", "nbody", "spectral-norm", "binary-trees", "orders", "regex", "floats")
    ],
    "guide": [[f"{guide:,}", "tokens to learn FLASH"], [f"{theirs:,}", "tokens for Blood’s guide"]],
    "video": (HERE / "video.txt").read_text().strip(),
    "date": "Measured " + datetime.date.today().strftime("%B %Y"),
}
page = HERE / "index.html"
text = json.dumps(data, ensure_ascii=False).replace("</", "<\\/")
new = re.sub(r"/\*DATA\*/.*?/\*END\*/", lambda _: f"/*DATA*/{text}/*END*/", page.read_text(), flags=re.S)
page.write_text(new)
