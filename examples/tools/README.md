# FLASH drives other tools

Six short programs. Each one starts with a comment that says what it needs. All arguments are
optional; a missing tool or project stops the program with a message that says what to install.

The output below is from real runs on macOS (Apple silicon) with Blender 5.3.0, Remotion 4.0.552,
HyperFrames 0.10.81 and Node 20.20.2, with long paths shortened to `…`. Times vary from run to run.

| Program | What it does |
|---|---|
| `blender.fl` | renders a still from a Python scene inside the program |
| `remotion.fl` | renders a 2 second video from a React component inside the program |
| `hyperframes.fl` | renders a 2 second video from a web page inside the program |
| `mcp_client.fl` | lists the tools of any MCP server and calls some |
| `mcp_server.fl` | an MCP server with three tools |
| `pipeline.fl` | Blender still, then a Remotion video over it, then a JSON summary |

## Blender

```text
$ flash run examples/tools/blender.fl -- still.png
…/still.png: 5 objects, Blender 5.3.0, 1.4 s

$ BLENDER=/nope flash run examples/tools/blender.fl
panic: Blender was not found: install it, or set BLENDER to its path
```

## Remotion

The first render downloads a browser into the project's `node_modules`.

```text
$ mkdir rem && (cd rem && npm install @remotion/cli remotion react react-dom)
$ flash run examples/tools/remotion.fl -- rem title.mp4 "Made with FLASH"
…/title.mp4: 8.4 s
```

It writes `flash-title.jsx` into the project.

## HyperFrames

The first render downloads a browser into `~/.cache/hyperframes`.

```text
$ mkdir hyp && (cd hyp && npm install hyperframes node@22)
$ flash run examples/tools/hyperframes.fl -- hyp hyper.mp4 "Made with FLASH"
…/hyper.mp4: 3.5 s
```

It writes `flash-title/index.html` into the project.

## Pipeline

```text
$ flash run examples/tools/pipeline.fl -- rem pipe.mp4
Blender ...
Remotion ...
{"still":{"path":"…/rem/public/flash-still.png","seconds":1.8},"video":{"path":"…/pipe.mp4","frames":60,"seconds":9.2}}
```

The two progress lines go to standard error, so the output is only JSON. It writes
`flash-show.jsx` and `public/flash-still.png` into the project.

## MCP client

With a server that speaks the 2026-07-28 protocol:

```text
$ flash run examples/tools/mcp_client.fl -- npx -y @modelcontextprotocol/server-everything@2.5.1 stdio
protocol 2026-07-28, connected in 1.82 s
23 tools: echo, get-annotated-message, get-env, …
echo: Echo: hello from FLASH
get-sum: The sum of 2 and 40 is 42.
echo failed: echo: Input validation error: Invalid arguments for tool echo: message: Invalid input: expected string, received undefined
server ended with code 0
```

With one that only knows the older handshake:

```text
$ flash run examples/tools/mcp_client.fl -- npx -y @modelcontextprotocol/server-everything@2025.12.18 stdio
protocol 2025-11-25, connected in 1.37 s
11 tools: echo, add, longRunningOperation, …
echo: Echo: hello from FLASH
add: The sum of 2 and 40 is 42.
echo failed: tools/call: [ … "message": "Required" … ]
server ended with code 143
```

Code 143 means that this old server did not end by itself and was stopped. Without arguments the
program runs `npx -y @modelcontextprotocol/server-everything stdio`; on Node 20, npm then picks an
older release than on Node 24, which the latest one asks for.

## MCP server

```text
$ flash run examples/tools/mcp_client.fl -- flash run examples/tools/mcp_server.fl
protocol 2026-07-28, connected in 0.03 s
3 tools: add, count_words, count_primes
add: 42.0
server ended with code 0
```

With the official inspector (2.21.0):

```text
$ npx -y @modelcontextprotocol/inspector --cli flash run examples/tools/mcp_server.fl \
    --method tools/call --tool-name count_primes --tool-arg limit=1000000
{
  "content": [
    {
      "type": "text",
      "text": "78498"
    }
  ],
  "isError": false
}
```
