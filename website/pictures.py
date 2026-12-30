#!/usr/bin/env python3
"""Draws the banner and the charts of the README from the measured results.

    python3 website/pictures.py
"""
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "docs/assets"
YELLOW, INK, HOT = "#ffdf00", "#141310", "#e5261f"
FONT = "font-family=\"-apple-system,'Segoe UI',Helvetica,Arial,sans-serif\""


def row(file, name):
    """The cells after the name in the first table row that starts with it."""
    for line in (ROOT / "benchmarks" / file).read_text().splitlines():
        cells = [c.strip() for c in line.strip("|").split("|")]
        if line.startswith("|") and cells[0] == name:
            return cells[1:]
    raise SystemExit(f"{file}: no row {name}")


def banner():
    # Letters as shapes, so that they look the same everywhere. 100 high.
    letters = [
        (0, "M0 0H70V22H26V40H62V61H26V100H0Z"),
        (82, "M0 0H26V78H66V100H0Z"),
        (150, "M32 0H62L94 100H66L61 82H33L28 100H0ZM39 61H55L47 31Z"),
        (252, "M74 25H34Q26 25 26 31T34 38H50Q76 38 76 68T48 100H2V77H42Q50 77 50 70T42 62H28Q0 62 0 31T28 0H74Z"),
        (342, "M0 0H26V38H54V0H80V100H54V61H26V100H0Z"),
    ]
    word = "".join(f'<path transform="translate({x} 0)" d="{d}"/>' for x, d in letters)
    streaks = "".join(
        f'<rect class="s" style="animation-delay:{-i * 0.7:.1f}s" x="-300" y="{y}" width="{w}" height="6"/>'
        for i, (y, w) in enumerate([(52, 180), (112, 90), (176, 240), (238, 130), (296, 200)])
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 340" role="img" aria-label="FLASH">
<style>.s{{fill:#fff;opacity:.75;animation:go 3.5s linear infinite}}@keyframes go{{to{{transform:translateX(1700px)}}}}
@media(prefers-reduced-motion:reduce){{.s{{display:none}}}}</style>
<clipPath id="c"><rect width="1200" height="340" rx="20"/></clipPath>
<g clip-path="url(#c)"><rect width="1200" height="340" fill="{YELLOW}"/>{streaks}
<g transform="translate(800 -190) scale(.8)"><path d="M420 0 170 470h170L230 900 560 350H370L540 0z" fill="#e5b800"/>
<path d="M385 0 135 455h170L195 885 525 335H335L505 0z" fill="#fff"/>
<path d="M505 0 335 335h190L195 885l22-85 252-428H272L455 0z" fill="#fff6b8"/></g>
<g transform="translate(118 78) skewX(-10) scale(1.72)" fill="{INK}" fill-rule="evenodd">{word}</g></g>
</svg>
"""


def chart(title, note, bars, unit):
    most = max(v for _, v in bars)
    lines, step = [], 230 / len(bars)  # All charts have the same height.
    for i, (name, value) in enumerate(bars):
        y, width = round(98 + i * step + (step - 28) / 2), max(3, value / most * 330)
        color = HOT if name == "FLASH" else INK
        lines.append(
            f'<text x="28" y="{y + 20}" font-size="19" font-weight="{700 if name == "FLASH" else 500}">{name}</text>'
            f'<rect x="120" y="{y}" width="{width:.0f}" height="28" fill="{color}"/>'
            f'<text x="{130 + width:.0f}" y="{y + 20}" font-size="19" font-weight="700">{value:,}{unit}</text>'
        )
    high = 350
    said = title + ": " + ", ".join(f"{n} {v:,}{unit}" for n, v in bars)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 580 {high}" role="img" aria-label="{said}">
<rect width="580" height="{high}" rx="16" fill="{YELLOW}"/>
<g {FONT} fill="{INK}"><text x="28" y="46" font-size="26" font-weight="800">{title}</text>
<text x="28" y="74" font-size="16">{note}</text>
{chr(10).join(lines)}
</g></svg>
"""


OUT.mkdir(parents=True, exist_ok=True)
(OUT / "flash.svg").write_text(banner())
six = [int(x) for x in row("agent/RESULTS.md", "the six in Blood")[:3]]
bars = sorted(zip(("FLASH", "Python", "Blood"), six), key=lambda b: b[1])
(OUT / "tokens.svg").write_text(chart("Tokens to write", "The same six everyday programs", bars, ""))
wait = []
for name in ("Python", "FLASH", "C", "Rust", "Go"):
    # The first table with this language is run time, so look for the command.
    text = (ROOT / "benchmarks/RESULTS.md").read_text().split("## Edit to output")[1]
    wait.append((name, int(re.search(rf"\| {name} \| `.*?` \| (\d+)", text)[1])))
wait.sort(key=lambda b: b[1])
(OUT / "wait.svg").write_text(chart("Change to output", "Edit a tiny program, wait for its result", wait, " ms"))
