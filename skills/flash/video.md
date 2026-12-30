# Videos: 3D, titles, voice, captions

Needs a Chrome-family browser and `ffmpeg`; nothing else. Speaks with the
computer's own voice. Each scene lasts as long as its narration.

```text
mut v = video.new(1280, 720)            # v.fps = 30, v.voice = "Samantha",
v.scene("First sentence. Second one.", """
  background("#26335c", "#0b0f1e"); floor3d({color: "#1c2747"});
  camera([sin(t * 0.3) * 7, 2.5, 7], [0, 1, 0]);
  text3d("FLASH", {at: [0, pop(t, 0, 0.8, -2, 1), 0], size: 1.4, color: "#ffc93c", side: "#b06a00"});
  ball({at: [2, 0.5, 2], color: "tomato"});
  title("Hello", {y: 0.15, alpha: ease(t, 0.5, 1)});
""")
v.scene("", "title('No voice', {y: 0.5})", 2.0)    # at least 2 seconds
print(v.sheet("look.png") ?? json(error()))        # 12 moments in one picture; length and said[] of scenes
print(v.save("out.mp4") ?? json(error()))          # {"path", "seconds", "frames", "took"}
print(v.frame(1, 1.5, "look.png"), error())        # only scene 1 at 1.5 s, full size
```

Every step sends the whole conversation again, pictures too. So: write all scenes at once, run `sheet` and
`save` in the same program, look at the sheet, fix all you saw in one edit.
`v.sheet(path, 24)` shows more moments, for fast flights. `frame` only for what is too small there.

Also `v.music = "calm"` (built in) or `"a.mp3"` (repeats, stays under the voice), `v.captions = false`,
`v.voice = "voice/"` (a folder of recordings, one .wav, .mp3 or .m4a per sentence, in the order of their names: `01.wav`),
`v.picture("logo", "logo.png")` for `picture("logo", {x, y, w, alpha})`.

The code of a scene is JavaScript that runs for every frame. `t`: seconds in the
scene, `d`: its length, `p`: `t / d`, `said[i]`: when sentence i starts. Use only these for
motion, never a clock. Scenes blend for 0.4 s. For code that scenes share, put a text in front: `kit + "..."`.

- 3D, y is up, the camera looks along -z from `camera(at, to, angle = 40)`:
  `box ball tube cone ring({at: [x, y, z], turn: [rx, ry, rz], size: n or [x, y, z],
  color, shine: 0-1, metal: 0-1, glow, alpha})`, `text3d(text, {at, turn, size, depth, color, side})`,
  `floor3d({y, color})`, `sun(x, y, z)` (direction), `background(top, bottom)`, `fog(distance)`.
  Sizes are whole widths: a `ball` of size 1 at y 0.5 stands on the floor. Turns are in radians.
- One camera flight looks better than cuts: put all sentences in one scene and use
  `fly(t, [[0, at, to, angle], [said[1], at, to, angle], ...])`; it sets the camera and passes
  the places smoothly. Places may move with things; add one where the way would lead through a thing.
- `ball({glow: 1, halo: 4, color: "#ff9a3c"})` shines, with light 4 times as wide around it.
- `lamp(x, y, z)` instead of `sun` is a light at a point; balls and flat rings throw shadows
  (the side away from it is dark: put the camera on the bright side; large planets in one plane darken each other; `shadow: false` stops a thing from throwing one).
- Surfaces, sharp from near: `paint("mars", "rock", ["#7a3219", "#d08050"], {calm: 0.5, seed: 2})` once, then
  `ball({paint: "mars"})`. Colors are optional; `calm` (0-1) removes detail. Kinds: `earth` (the real one, with clouds), `land` (invented;
  deep, shallow, green, dry), `bands` (gas planet; a third color adds a storm), `rock` (craters; third: ice caps),
  `clouds` (Venus; not see-through), `fire` (a sun, with `glow: 1`), `marble`, `wood`. `air: "#4a90ff"` puts air around a ball.
  Or draw: `paint("flag", (c, w, h) => { c.fillStyle = "tan"; c.fillRect(0, 0, w, h); })`. A `v.picture` works too.
- Ring of a planet: `paint("r", "dust"); ring({paint: "r", at, turn: [PI / 2, tilt, 0], size: [3, 3, 0.01], thick: 0.23})`
  with `turn: [0, spin, -tilt]` for its ball. `ring` stands upright unless turned.
- `around(r, a, at)` is a place on a flat circle; `orbit(r, {color, lead: a, width: 2.5, at})` draws the circle, bright behind
  angle `a`. `line([[x, y, z], ...], {color, width, alpha})`. `stars()`: stars and the Milky Way.
- `title("Mars", {...project([x, y, z]), size: 0.03})` puts a label at a point in 3D (after `camera`).
- Edges, soft shadows, blur of moving things and bloom come by themselves; `film({vignette: 0.4, grain: 0.1,
  bloom: 1, exposure: 1, blur: 1, aperture: 0.05})` changes them (`aperture`: only what the camera looks at is sharp),
  and adds `fringe: 1` (colors part near the edges) and `rays: [x, y, z], shine: 1` (rays from a light there, cut by what is in front).
- For a hit at second `h`: `wave(at, (t - h) * 8, 1 - (t - h) * 2)` is a shock wave (radius, strength) that bends the picture;
  `shake(k)` after `camera` or `fly` shakes it; add a short jump of `exposure`.
- `sound("boom", h, {volume: 1, pan: 0})`, h in seconds of the scene, may use `said[1]` or `d` but never `t`. Kinds: `boom` `zap`
  `whoosh` (loudest after 0.5 s) `tap` `ding` `rise` (ends after 1.5 s). They stay under the voice.
- Flat, over the 3D, in parts of the picture (0 to 1): `title(text, {x, y, size: 0.1, color,
  align, alpha, weight})`; or draw on `ctx`, a canvas of `W` by `H` pixels.
- Motion: `ease(x, x0, x1, from, to)`, `pop(...)` overshoots, `mix(a, b, k)`,
  `clamp(x, 0, 1)`, `rand(n)`, `noise(x, y, z)` (0 to 1, smooth), and `sin cos abs min max PI`.

Captions cover the lowest 15 %.
