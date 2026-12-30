# Diagnostics

`flash check app.fl --json` prints one JSON object on standard output. Exit code: 0 without errors,
1 with errors, 2 if the check could not run (then there is no JSON).

```json
{"version":1,"file":"app.fl","ok":false,"diagnostics":[{
  "code":"E0201","severity":"error","message":"unknown name `cuont`",
  "span":{"start":63,"end":68,"line":4,"column":11,"end_line":4,"end_column":16},
  "help":"did you mean `count`?",
  "fix":{"span":{"start":63,"end":68,"line":4,"column":11,"end_line":4,"end_column":16},"replacement":"count"},
  "related":[]}]}
```

- `start` and `end` are byte offsets, `end` excluded. Lines and columns start at 1; columns count
  Unicode characters.
- `severity` is `error` or `warning`. `help` and `fix` may be `null`.
- `fix` can be applied without review of its syntax: replace the span with `replacement`.
- `related` lists `{span, message}`, such as the call that caused an error in a generic function.
- `version` changes if a field is removed or changes meaning. New fields may appear at any time.

`flash fix app.fl` applies the fixes of all errors, checks again, and repeats until none are left.

`flash test app.fl --json` prints `{"version":1,"file":…,"ok":…,"passed":…,"failed":…,"tests":[{"name":…,
"ok":…,"ms":…,"output":…}]}`, or the object above if the program has errors.

## Codes

A code keeps its meaning; the wording may change.

| Code | Meaning |
|---|---|
| E0001–E0003 | Invalid character, number, string or character literal |
| E0004, E0005 | Tab in indentation; wrong indentation |
| E0006 | Unbalanced bracket |
| E0007 | Word reserved for later |
| E0008 | File too large |
| E0101 | Unexpected token |
| E0102 | Chained comparison |
| E0103 | Code nested too deeply |
| E0201, E0203, E0209 | Unknown name, type, field |
| E0202 | Name defined twice, or built in |
| E0204 | Struct contains itself |
| E0205 | Nothing to run; `main` wrong, or used with top-level statements |
| E0206 | `break` or `continue` outside a loop |
| E0207, E0208 | Assignment to something read-only; to something that is not a variable |
| E0210 | One variable passed to two `mut` parameters |
| E0211 | `mut` missing or not allowed at an argument |
| E0301 | Types do not match |
| E0302 | Function can end without its result |
| E0303 | Type cannot be inferred |
| E0304 | Literal does not fit its type |
| E0305 | Value needed but there is none |
| E0306 | Wrong arguments |
| E0307 | Operation not available for this type |
| E0308 | Conversion does not exist |
| E0309 | Function value used as an ordinary value |
| E0310 | `?` in a function that does not return an optional |
| E0311 | Function values nested too deeply |
| W0001 | Generic function never called, so not checked |
| W0002 | Code never runs |
| W0003 | Value not used |
| W0004 | The arguments of a `re` function may be in the wrong order |
