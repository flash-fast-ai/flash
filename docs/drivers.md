# Drivers

A driver controls one screen. FLASH programs start it with `flash driver <android|ios> [device]`; the
library functions in `stdlib/screen.fl` are the intended way to use it.

Messages are JSON, one per line, on standard input and output. Nothing else goes to standard output;
problems and progress go to standard error. Requests are answered in order.

```text
→ {"id":1,"method":"tap","params":{"x":120,"y":300}}
← {"id":1,"result":true}
← {"id":1,"error":{"message":"what went wrong and what to do about it"}}
```

The driver is ready when it answers its first request. It ends when standard input ends, and leaves
the device running.

| Method | Params | Result |
|---|---|---|
| `info` | | `{"device","name","os","width","height","app"}`; `app` is the one in front |
| `look` | | every visible element, in reading order, as a list of elements |
| `tap` | `x`, `y`, optional `seconds` (a long press), optional `text` and `id` | `true`; with `text` and `id`, an error that starts with `moved` if that element is not there any more |
| `swipe` | `x`, `y`, `to_x`, `to_y`, `seconds` | `true` |
| `type` | `text`: any Unicode text, into the focused field | `true` |
| `clear` | | `true`; empties the focused field. Like `type`, it waits up to 2 seconds for the focus |
| `key` | `name`: `enter`, `back`, `home`, `delete`, `tab` | `true` |
| `shot` | `path`: absolute path of the PNG file to write | `true` |
| `open` | `app`: package name or bundle id; or `url` | `true` when it is in front |
| `stop` | `app` | `true` |
| `rotate` | `to`: `portrait` or `landscape` | `true` |
| `install` | `path`: `.apk` or `.app` | `true` |

An element is `{"text","id","kind","x","y","w","h","enabled","focused","checked","value"}`:

- `text`: what a person reads there (its text, or else its accessibility label or placeholder).
- `id`: the developer's identifier (Android resource id without the package; iOS accessibility
  identifier), or `""`.
- `kind`: `button`, `field`, `text`, `image`, `switch`, `link`, `list`, `cell` or `other`.
- `x`, `y`: the middle of its visible part; `w`, `h`: its size. All positions in this protocol are in
  the units that `info` gives for `width` and `height`.
- `value`: the content of a field, or `""`. Never the content of a password field.

Elements that have neither text nor an id and cannot be used are left out.
