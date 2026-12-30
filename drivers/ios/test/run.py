#!/usr/bin/env python3
"""End-to-end test of the iOS driver on a simulator of its own.

    drivers/ios/test/run.py [target/release/flash] [18.2]

Creates a simulator (with the newest iOS, or the version given), drives a small
app, Safari, a system dialog and the home screen, prints latencies, and deletes
the simulator. FLASH_IOS_TEST_DEVICE=<udid> uses a simulator that exists.
"""
import http.server
import json
import os
import pathlib
import select
import statistics
import subprocess
import sys
import tempfile
import threading
import time

HERE = pathlib.Path(__file__).resolve().parent
FLASH = sys.argv[1] if len(sys.argv) > 1 else str(HERE.parents[2] / "target/release/flash")
APP = "dev.flash.test"
PAGE = b"""<!doctype html><meta name=viewport content="width=device-width"><title>Shop</title>
<form onsubmit="out.textContent='sent '+mail.value+' '+pw.value.length;return false">
<input id=mail placeholder=Email><br><input id=pw type=password placeholder=Password><br>
<button>Send</button></form><p id=out>nothing</p>"""


def simctl(*args):
    return subprocess.run(["xcrun", "simctl", *args], check=True, capture_output=True, text=True).stdout.strip()


class Driver:
    def __init__(self, device):
        self.start = time.time()
        self.process = subprocess.Popen([FLASH, "driver", "ios", device], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.count = 0

    def ask(self, method, **params):
        """The whole answer."""
        self.count += 1
        request = {"id": self.count, "method": method, "params": params}
        started = time.time()
        self.process.stdin.write(json.dumps(request).encode() + b"\n")
        self.process.stdin.flush()
        assert select.select([self.process.stdout], [], [], 400)[0], f"no answer to {method}"
        answer = json.loads(self.process.stdout.readline())
        self.ms = (time.time() - started) * 1000
        assert answer["id"] == self.count, answer
        return answer

    def __call__(self, method, **params):
        answer = self.ask(method, **params)
        assert "result" in answer, f"{method} {params}: {answer}"
        return answer["result"]

    def error(self, method, **params):
        return self.ask(method, **params)["error"]["message"]

    def find(self, name, seconds=10):
        """Waits for the element with this text or id."""
        end = time.time() + seconds
        while time.time() < end:
            for e in self("look"):
                if name in (e["text"], e["id"]):
                    return e
        raise AssertionError(f"no {name} on the screen: {[e['text'] or e['id'] for e in self('look')]}")

    def wait(self, name, field, value, seconds=5):
        end = time.time() + seconds
        while (e := self.find(name))[field] != value:
            assert time.time() < end, f"{name} has {field} {e[field]!r}, not {value!r}"

    def tap(self, name, **params):
        e = self.find(name)
        self("tap", x=e["x"], y=e["y"], **params)

    def fill(self, name, text):
        """Taps again if the tap came while the page was still moving."""
        self.tap(name)
        if "error" in self.ask("clear"):
            self.tap(name)
            self("clear")
        self("type", text=text)

    def close(self):
        self.process.stdin.close()
        assert self.process.wait(10) == 0


def step(name):
    print(f"  {time.time() - began:5.1f} s  {name}", flush=True)


def build_app(folder):
    app = pathlib.Path(folder) / "FlashTest.app"
    app.mkdir()
    (app / "Info.plist").write_bytes((HERE / "Info.plist").read_bytes())
    arch = os.uname().machine
    subprocess.run(
        ["xcrun", "--sdk", "iphonesimulator", "swiftc", "-parse-as-library", "-target",
         f"{arch}-apple-ios17.0-simulator", str(HERE / "app.swift"), "-o", str(app / "FlashTest")], check=True)
    subprocess.run(["codesign", "-f", "-s", "-", str(app)], check=True, capture_output=True)
    return app


def test_app(d, app, device):
    simctl("uninstall", device, APP)  # Forgets the permission from an earlier run.
    step("fields, Unicode, passwords")
    d("install", path=str(app))
    d("open", app=APP)
    assert d("info")["app"] == APP
    for text in ("abc", "teh héllo 日本 👩‍👩‍👧 ẞ", 'quote " \\ $(id) `id`'):
        d.fill("name", text)
        d.wait("name", "value", text)
    assert d.find("name")["focused"]
    d.fill("password", "hunter2")
    d.wait("echo", "text", f"name={text} length=7")
    assert "hunter2" not in json.dumps(d("look")), "a password is visible"
    d("clear")
    d.wait("echo", "text", f"name={text} length=0")
    end = time.time() + 5
    while d("info")["width"] < 500 and any(e["id"] == "status" for e in d("look")):  # An iPad has room for both.
        assert time.time() < end, "the keyboard should cover the status"
    d("stop", app=APP)
    d("stop", app=APP)  # Not running is fine.
    d("open", app=APP)

    step("buttons, switches, dialogs")
    assert "no field" in d.error("type", text="x")
    d.tap("coffee")
    d.wait("coffee", "checked", True)
    assert not d.find("Not now")["enabled"]
    d.tap("hold", seconds=1)
    d.wait("status", "text", "held")
    for answer in ("Yes", "No", "Yes"):
        d.tap("Ask")
        d.tap(answer)
        d.wait("status", "text", answer.lower())
    d.tap("Allow notifications")
    d.tap("Allow")
    d.wait("status", "text", "allowed")
    d("open", url="flashtest://a?b=1&c=$(id)")
    d.wait("status", "text", "flashtest://a?b=1&c=$(id)")

    step("long list, landscape, back")
    d.tap("Long list")
    d.find("Row 5")
    d("swipe", x=200, y=600, to_x=200, to_y=200, seconds=0.2)
    time.sleep(0.8)
    assert not any(e["text"] == "Row 1" for e in d("look"))
    d("rotate", to="landscape")
    time.sleep(1.2)
    size = d("info")
    assert size["width"] > size["height"], size
    assert all(0 <= e["x"] <= size["width"] and 0 <= e["y"] <= size["height"] for e in d("look"))
    d("key", name="back")
    d.tap("coffee")
    d.wait("coffee", "checked", False)
    with tempfile.TemporaryDirectory() as folder:
        path = pathlib.Path(folder) / "a picture's ü.png"
        d("shot", path=str(path))
        data = path.read_bytes()
        wide, high = int.from_bytes(data[16:20], "big"), int.from_bytes(data[20:24], "big")
        assert data.startswith(b"\x89PNG") and wide > high, (wide, high)
    d("rotate", to="portrait")
    time.sleep(1.2)


def test_safari(d):
    step("Safari")

    class Page(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(PAGE)

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    d("open", url=f"http://127.0.0.1:{server.server_port}/")
    d.find("Send", 30)
    d.fill("Email", "me@example.com")
    d.fill("Password", "hunter2")
    assert "hunter2" not in json.dumps(d("look")), "a password is visible"
    d("key", name="enter")
    d.find("sent me@example.com 7")
    server.shutdown()


def test_errors(d):
    step("home, errors")
    d("key", name="home")
    assert d("info")["app"] == "com.apple.springboard"
    d.find("Safari")
    assert "not installed" in d.error("open", app="no.such.app")
    assert "nosuch" in d.error("open", url="nosuch://x")
    assert "outside" in d.error("tap", x=5000, y=1)
    assert "must be numbers" in d.error("tap", x="1", y=1)
    assert "absolute" in d.error("shot", path="here.png")
    assert "cannot write" in d.error("shot", path="/no/such/folder/a.png")
    assert "no app" in d.error("install", path="/no/such/thing.app")
    assert "bundle id" in d.error("stop", app="-all")
    assert "unknown method" in d.error("dance")
    assert "unknown key" in d.error("key", name="escape")


def measure(d, device):
    step("latencies: median and slowest of 20, in ms")
    d("open", app=APP)
    times = {}

    def time_of(name, method, **params):
        d(method, **params)
        times.setdefault(name, []).append(d.ms)

    counter = d.find("counter")
    with tempfile.TemporaryDirectory() as folder:
        for _ in range(20):
            time_of("look", "look")
            time_of("tap", "tap", x=counter["x"], y=counter["y"])
            time_of("shot", "shot", path=folder + "/a.png")
    d.tap("name")
    for _ in range(20):
        time_of("type", "type", text="hello")
        time_of("clear", "clear")
    d.close()
    for _ in range(20):
        fresh = Driver(device)
        fresh("info")
        times.setdefault("start", []).append((time.time() - fresh.start) * 1000)
        fresh.close()
    for name, all_of_it in times.items():
        slowest = max(all_of_it)
        print(f"           {name:6} {statistics.median(all_of_it):5.0f} {slowest:5.0f} (number {all_of_it.index(slowest) + 1})")


def test_lost(device):
    step("simulator shut down")
    d = Driver(device)
    d("info")
    simctl("shutdown", device)
    assert "was shut down" in d.error("look")
    d.close()


def main():
    global began
    device = os.environ.get("FLASH_IOS_TEST_DEVICE")
    own = not device
    if own:
        runtimes = json.loads(simctl("list", "-j", "runtimes"))["runtimes"]
        wanted = sys.argv[2] if len(sys.argv) > 2 else ""
        found = [r for r in runtimes if r["isAvailable"] and r["platform"] == "iOS" and r["version"].startswith(wanted)]
        runtime = max(found, key=lambda r: [int(n) for n in r["version"].split(".")])
        phone = next(t for t in runtime["supportedDeviceTypes"] if t["productFamily"] == "iPhone")
        device = simctl("create", f"flash_test_{os.getpid()}", phone["identifier"], runtime["identifier"])
        print(f"{phone['name']}, iOS {runtime['version']}")
    try:
        began = time.time()
        with tempfile.TemporaryDirectory() as folder:
            app = build_app(folder)
            step("start")
            d = Driver(device)
            d("info")
            step(f"first answer after {time.time() - d.start:.1f} s")
            test_app(d, app, device)
            test_safari(d)
            test_errors(d)
            measure(d, device)
            if own:
                test_lost(device)
        step("passed")
    finally:
        if own:
            subprocess.run(["xcrun", "simctl", "shutdown", device], capture_output=True)
            simctl("delete", device)


main()
