# MCP

```text
let m = mcp.open(["npx", "-y", "some-mcp-server"])!    # none if it does not start
for t in m.tools()! => print(t.name, t.description, t.inputSchema)
print(m.call("tool", ["key": "value"])!.text())        # none on failure: error()
m.close()
```

A server. Types: `string number integer boolean array object`; a name like
`"note?"` is optional. None is a failure that `set_error(why)` explains; the answer
`["png": base64]` is a picture.

```text
fn handle(tool, a): str? =>
    if tool == "add" => ret some(str(a.a + a.b))
    none
mcp.serve("calc", [tool("add", "Add numbers", ["a": "number", "b": "number"])], handle)
```
