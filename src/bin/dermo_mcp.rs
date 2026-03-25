//! CLI MCP server (stdio) — same tools as **Plugins → MCP server…** (HTTP), for Cursor/subprocess use.

fn main() -> anyhow::Result<()> {
    dermo::mcp::run_stdio()
}
