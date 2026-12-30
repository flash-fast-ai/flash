from mcp.server.fastmcp import FastMCP

mcp = FastMCP("calc")

@mcp.tool()
def add(a: float, b: float) -> str:
    """Add two numbers"""
    return str(a + b)

mcp.run()
