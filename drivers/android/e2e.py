#!/usr/bin/env python3
"""Tests the Android driver on a running emulator, in about a minute.

    cargo build --release
    python3 drivers/android/e2e.py emulator-5554           # tests
    python3 drivers/android/e2e.py emulator-5554 --bench   # and measures

It installs a small app (testapp/, built here with the SDK), turns the screen,
opens Settings, and removes the app at the end.
"""

import json
import os
import re
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
FLASH = ROOT / "target/release/flash"
OUT = ROOT / "target/android-e2e"
SDK = Path(os.environ.get("ANDROID_HOME") or Path.home() / "Library/Android/sdk")
APP = "dev.flash.testapp"


class Driver:
    def __init__(self, device, env=None):
        self.process = subprocess.Popen([FLASH, "driver", "android", device], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, env=env)
        self.id = 0

    def ask(self, method, **params):
        """The whole answer. Fails if there is none in 60 s."""
        self.id += 1
        line = json.dumps({"id": self.id, "method": method, "params": params}) + "\n"
        watch = threading.Timer(60, self.process.kill)
        watch.start()
        start = time.time()
        self.process.stdin.write(line.encode())
        self.process.stdin.flush()
        answer = self.process.stdout.readline()
        watch.cancel()
        if time.time() - start > 1.5:
            print(f"      slow: {method} {str(params)[:60]} {time.time() - start:.1f} s", flush=True)
        answer = json.loads(answer)
        assert answer["id"] == self.id, answer
        return answer

    def __call__(self, method, **params):
        answer = self.ask(method, **params)
        if "error" in answer:
            raise AssertionError(f"{method} {params}: {answer['error']['message']}")
        return answer["result"]

    def error(self, method, **params):
        return self.ask(method, **params)["error"]["message"]

    def find(self, seconds=8, **want):
        """Waits for an element with these values."""
        end = time.time() + seconds
        while True:
            all = self("look")
            for e in all:
                if all_match(e, want):
                    return e
            if time.time() > end:
                raise AssertionError(f"no {want} in {[(e['kind'], e['text'], e['id']) for e in all]}")

    def tap(self, **want):
        e = self.find(**want)
        self("tap", x=e["x"], y=e["y"], text=e["text"], id=e["id"])
        return e

    def settle(self):
        """Waits until the screen stops moving."""
        before = None
        while (now := self("look")) != before:
            before = now
            time.sleep(0.1)

    def close(self):
        self.process.stdin.close()
        self.process.wait(10)


def all_match(e, want):
    return all(e[k] == v for k, v in want.items())


def newest(folder, file):
    numbers = lambda p: [int(n) for n in re.findall(r"\d+", p.parent.name if file.count("/") == 0 else str(p))]
    return max((SDK / folder).glob("*[0-9]/" + file), key=numbers)


def build_app():
    """An APK without Gradle."""
    apk = OUT / "testapp.apk"
    source = HERE / "testapp"
    files = [f for f in source.rglob("*") if f.is_file()]
    if apk.exists() and apk.stat().st_mtime > max(f.stat().st_mtime for f in files):
        return apk
    OUT.mkdir(parents=True, exist_ok=True)
    tools = newest("build-tools", "aapt2").parent
    android = newest("platforms", "android.jar")
    run = lambda *a: subprocess.run([str(x) for x in a], check=True, cwd=OUT, stdout=subprocess.DEVNULL)
    run(tools / "aapt2", "compile", "--dir", source / "res", "-o", "res.zip")
    run(tools / "aapt2", "link", "-I", android, "--manifest", source / "AndroidManifest.xml", "--java", "gen",
        "-o", "base.apk", "res.zip")
    run("javac", "--release", "11", "-nowarn", "-cp", android, "-d", "classes", source / "Main.java",
        OUT / "gen/dev/flash/testapp/R.java")
    run("java", "-cp", tools / "lib/d8.jar", "com.android.tools.r8.D8", "--min-api", "26", "--lib", android,
        "--output", OUT, *sorted((OUT / "classes").rglob("*.class")))
    run("zip", "-q", "base.apk", "classes.dex")
    run(tools / "zipalign", "-f", "4", "base.apk", "aligned.apk")
    if not (OUT / "key").exists():
        run("keytool", "-genkeypair", "-keystore", "key", "-storepass", "testing", "-alias", "test", "-keyalg",
            "RSA", "-dname", "CN=test")
    run(tools / "apksigner", "sign", "--ks", "key", "--ks-pass", "pass:testing", "--out", apk, "aligned.apk")
    return apk


def png_size(path):
    data = Path(path).read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n" and data[-8:-4] == b"IEND", path
    return int.from_bytes(data[16:20], "big"), int.from_bytes(data[20:24], "big")


def test(d, adb):
    def start_again():
        d("stop", app=APP)
        d("open", app=APP)

    def basics():
        info = d("info")
        assert info["app"] == APP and info["os"].startswith("Android "), info
        d.find(id="status", text="ready", kind="text")
        assert "outside" in d.error("tap", x=-1, y=0) and "outside" in d.error("tap", x=0, y=99999)
        assert "no app" in d.error("open", app="com.example.missing")
        assert "unknown key" in d.error("key", name="f13")

    def typing():
        assert d.find(id="name")["text"] == "Name"
        start = time.time()
        assert "focus" in d.error("type", text="x")
        assert 1.5 < time.time() - start < 4
        d.tap(id="name")
        for text in ["plain $(reboot) 100%s 'q' \"w\" \\ ;&", "", " é", " 日本語 😀 العربية"]:
            d("type", text=text)
        whole = "plain $(reboot) 100%s 'q' \"w\" \\ ;& é 日本語 😀 العربية"
        e = d.find(id="name", value=whole)
        assert e["text"] == whole and e["kind"] == "field" and e["focused"], e
        d("key", name="delete")
        d("clear")
        d.find(id="name", value="", text="Name")
        d("clear")
        d("type", text="ñandú")
        d.find(id="name", value="ñandú")
        for _ in range(10):  # Nothing gets lost between requests.
            d("clear")
            for text in ["plain text", " é", "!", "?", " 日本 "]:
                d("type", text=text)
            d("key", name="delete")
            d("type", text="x")
            value = d.find(id="name")["value"]
            assert value == "plain text é!? 日本x", value

    def cursor():
        d("clear")
        d("type", text="ab")
        adb("shell", "input keyevent 21")  # Left.
        d("type", text="日")
        d("type", text="c")
        d.find(id="name", value="a日cb")
        for left in ["a日b", "ab", "b", "b"]:
            d("key", name="delete")
            d.find(id="name", value=left)
        d("clear")
        d("type", text="x👨‍👩‍👧")
        d("key", name="delete")
        d.find(id="name", value="x")
        d("clear")

    def passwords():
        d.tap(id="secret")
        d("type", text="hunter2")
        d.tap(text="Show")
        d.find(id="status", text="secret has 7")
        e = d.find(id="secret")
        assert (e["text"], e["value"], e["kind"]) == ("Password", "", "field"), e
        assert "hunter" not in json.dumps(d("look"))
        d.tap(id="secret")
        assert "clear" in d.error("type", text="日")
        d("clear")
        d("type", text="日本")
        d.tap(text="Show")
        d.find(id="status", text="secret has 2")

    def digits():
        d.tap(text="d1")
        d("type", text="1234")
        d.find(id="digit", value="4")
        values = [e["value"] for e in d("look") if e["id"] == "digit"]
        assert values == list("1234"), values

    def dialog():
        d.tap(text="Ask")
        d.find(text="Are you sure?")
        assert not [e for e in d("look") if e["id"] == "status"], "a covered window is visible"
        d.tap(text="Yes", kind="button")
        d.find(id="status", text="yes")

    def presses():
        d.tap(id="agree")
        assert d.find(id="agree", checked=True)["kind"] == "switch"
        e = d.find(text="Protect")
        d("tap", x=e["x"], y=e["y"], seconds=0.8)
        d.find(id="status", text="held")

    def web():
        d.find(text="A link", kind="link")
        d.tap(text="Web name")
        d("type", text="web ")
        d("type", text="日本")
        d.find(value="web 日本")
        d("type", text=" and more")
        d("type", text="!")
        d.find(value="web 日本 and more!")
        d("clear")
        d("type", text="ok")
        d.find(value="ok")
        d.tap(text="Web secret")
        d("type", text="four")
        d("key", name="back")  # Closes the keyboard.
        d.tap(text="Send")
        d.find(text="got ok/4")
        assert "four" not in json.dumps(d("look"))

    def keyboard():
        d.tap(id="name")
        end = time.time() + 5
        while not (shown := "mInputShown=true" in adb("shell", "dumpsys input_method")) and time.time() < end:
            pass
        assert shown, "no keyboard"
        time.sleep(1)
        height = d("info")["height"]
        page = [e for e in d("look") if e["text"] == "Send"]
        assert not page or page[0]["y"] < height * 0.7, page
        assert not [e for e in d("look") if e["text"] == "q"], "the keys are in the way"
        d("key", name="back")

    def turn(wide):
        d("rotate", to="landscape" if wide else "portrait")

    def moved():
        e = d.find(text="Ask")
        for wrong in [{"text": "Asks"}, {"id": "ask"}, {"x": e["x"] + 5}]:
            e2 = {k: e[k] for k in ("x", "y", "text", "id")} | wrong
            assert d.error("tap", **e2).startswith("moved"), wrong
        d.find(id="status", text="ready")  # Nothing was touched.
        # Straight after a tap, the text goes to the new field, not the old one.
        # Not every web view tells the ids of a page, so this goes by place.
        name, web, pin = [d.find(text=t) for t in ("Name", "Web name", "Web secret")]
        for a, b in [(web, pin), (name, web), (web, name)] * 4:
            for e, text in [(a, "one"), (b, "two two")]:
                d("tap", x=e["x"], y=e["y"])
                d("clear")
                d("type", text=text)
            d.find(seconds=3, x=a["x"], y=a["y"], value="one")
            d.find(seconds=3, x=b["x"], y=b["y"], value="" if b is pin else "two two")
        start_again()

    def rotation():
        size = d("info")
        turn(True)
        now = d("info")
        assert (now["width"], now["height"]) == (size["height"], size["width"]), now
        d.settle()
        d("shot", path=str(OUT / "wide.png"))
        assert png_size(OUT / "wide.png") == (now["width"], now["height"])
        d.tap(text="Ask")
        d.tap(text="Yes")
        d.find(id="status", text="yes")

    def moving():
        """Positions are the final ones even while a window opens or turns."""
        start_again()  # Without a keyboard, which can fill a turned screen.
        for turned in [False, True, False]:
            d("open", app="com.android.settings")
            d.settle()
            turn(turned)
            d("open", app=APP)
            places = []
            for _ in range(2):
                places.append([(e["x"], e["y"]) for e in (d.find(text="Ask"), d.find(text="A link"))])
                time.sleep(1.2)
            assert places[0] == places[1], places

    def links():
        d("open", url="flashtest://a?b='$(reboot)'&c=\"x y\";exit")
        d.find(id="status", text="link flashtest://a?b='$(reboot)'&c=\"x y\";exit")
        assert "no app can open" in d.error("open", url="nothing-has-this:x")

    def pictures():
        path = OUT / "it's a $(shot).png"
        d("shot", path=str(path))
        info = d("info")
        assert png_size(path) == (info["width"], info["height"])
        assert "cannot write" in d.error("shot", path="/nothing/here.png")

    def lists():
        d("open", app="com.android.settings")
        info = d("info")
        x, height = info["width"] // 2, info["height"]
        for _ in range(15):
            d.settle()
            last = [e for e in d("look") if e["text"].startswith("About ")]
            if last:
                break
            d("swipe", x=x, y=height * 3 // 4, to_x=x, to_y=height // 4, seconds=0.2)
        last = last[0]
        d("tap", x=last["x"], y=last["y"])
        d.find(text="Android version")
        d("key", name="back")
        d.find(id="homepage_container")
        d("key", name="home")
        end = time.time() + 5
        while d("info")["app"] == "com.android.settings":
            assert time.time() < end

    def shade():
        adb("shell", "cmd statusbar expand-notifications")
        time.sleep(1)
        d("open", app=APP)
        d.find(id="status")

    def helper_dies():
        adb("shell", "pkill -f FlashDriver")
        time.sleep(0.3)
        first = d.ask("look")
        assert "error" not in first or "ended" in first["error"]["message"], first
        assert d("look")

    turn(False)
    start_again()
    failed = 0
    for step in [basics, moved, typing, cursor, passwords, digits, dialog, presses, web, keyboard, rotation, moving, links,
                 pictures, lists, shade, helper_dies]:
        start = time.time()
        try:
            step()
            print(f"ok    {step.__name__:12} {time.time() - start:5.1f} s", flush=True)
        except (AssertionError, KeyError) as e:
            failed += 1
            print(f"FAIL  {step.__name__:12} {str(e)[:1500] or 'assertion'} (line {e.__traceback__.tb_next.tb_lineno})",
                  flush=True)
            start_again()
        if step in (rotation, moving):
            turn(False)
            time.sleep(1)
            d.settle()
    adb("shell", "settings put system accelerometer_rotation 1")
    return failed


def bench(device, adb):
    def measure(name, action, times=20, before=lambda: None):
        took = []
        for _ in range(times):
            before()
            start = time.perf_counter()
            action()
            took.append((time.perf_counter() - start) * 1000)
        took.sort()
        print(f"{name:34} median {statistics.median(took):7.1f} ms   {took[0]:7.1f} to {took[-1]:7.1f}", flush=True)

    def start():
        d = Driver(device)
        d("info")
        d.close()

    measure("start, helper on the device", start)
    measure("start, helper not on the device", start, 5, lambda: adb("shell", "rm -f /data/local/tmp/flash-*.jar"))
    d = Driver(device)
    d("open", app="com.android.settings")
    time.sleep(1)
    print(f"  Settings: {len(d('look'))} elements")
    measure("look", lambda: d("look"))
    measure("shot", lambda: d("shot", path=str(OUT / "bench.png")))
    d("open", app=APP)
    e = d.find(id="name")
    measure("tap", lambda: d("tap", x=e["x"], y=e["y"]))
    measure("tap, checking the element", lambda: d.tap(id="name"))
    measure("clear", lambda: d("clear"), before=lambda: d("type", text="x"))
    measure("type 11 plain characters", lambda: d("type", text="hello world"), before=lambda: d("clear"))
    measure("type 11 other characters", lambda: d("type", text="日本語日本語日本語日本"), before=lambda: d("clear"))
    d("open", app="com.android.settings")
    d.close()
    time.sleep(1)
    measure("uiautomator dump, for comparison", lambda: adb("exec-out", "uiautomator dump /dev/tty"))
    measure("screencap -p, for comparison", lambda: adb("exec-out", "screencap -p"))


def main():
    device = sys.argv[1]
    adb = lambda *a: subprocess.run(["adb", "-s", device, *a], capture_output=True, text=True, errors="replace").stdout
    apk = build_app()
    start = time.time()
    d = Driver(device)
    info = d("info")
    print(f"{info['name']}, {info['os']}, {info['width']} x {info['height']}")
    d("install", path=str(apk))
    failed = test(d, adb)
    d.close()
    print(f"{failed} failed, {time.time() - start:.0f} s")
    if "--bench" in sys.argv:
        bench(device, adb)
    adb("uninstall", APP)
    sys.exit(failed > 0)


main()
