from pathlib import Path
from playwright.sync_api import sync_playwright

with sync_playwright() as p:
    browser = p.chromium.launch(channel="chrome")
    page = browser.new_page()
    page.goto(Path("data/login.html").resolve().as_uri())
    page.get_by_label("Email").fill("ann@example.com")
    page.get_by_label("Password").fill("secret")
    page.get_by_role("button", name="Sign in").click()
    heading = page.get_by_text("Welcome")
    heading.wait_for()
    print(heading.inner_text())
    page.screenshot(path="out/web.png")
    browser.close()
