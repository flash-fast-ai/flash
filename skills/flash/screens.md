# Web pages, Android and iOS

```text
let p = web.open("https://example.com")!       # or a file; web.show(...) is visible
let p = android.open("com.android.settings")!  # package or address; "" = as it is
let p = ios.open("com.apple.Preferences", "iPhone 17")!    # the device is optional

p.fill("Email", "ann@example.com")   # by label, placeholder or id
p.tap("Sign in")                     # by text, label or id; or p.tap(x, y)
print(p.see("Welcome")!.text)        # waits; none if absent. p.see("Hi", 0.5)
for e in p.look() => print(e)        # text id kind x y w h enabled focused checked value
p.shot("page.png")
p.press("enter")                     # enter back home delete tab
p.swipe("up")                        # shows what is further down
p.go("https://example.com/next")
p.install("build/My.app")            # phones only; also p.rotate("landscape")
p.close()
```

Everything waits up to 5 seconds for what it needs: do not sleep. A failure stops
the program with the reason; `try_tap`, `try_fill` ... return false instead.

Web only: CSS as in `p.tap("#save")`, `p.eval("document.title")!`, `p.errors()`
(page errors, failed requests), `p.size(390, 844)` for a phone. Dialogs are accepted.
