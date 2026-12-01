# TokenLyra (`tokenlyra-mcp`)

Local-first **MCP server (stdio)** and **Rust library crate** built to drastically cut LLM context and token usage for **Antigravity** and other AI coding assistants — zero external servers, zero telemetry, single native binary.

## Why TokenLyra?

- **Local-only stdio transport:** Communicates over `stdin`/`stdout` with near-zero latency; source code and logs never leave your machine.
- **Lean tool schemas:** Concise MCP tool descriptions avoid bloating the system prompt on every turn.
- **Smart file caching & diffs (`lyra_read`):** Deduplicates unchanged reads (`[CACHED UNCHANGED]`) and sends compact unified diffs when a previously read file changes.
- **Multi-language skeletons (`lyra_skeleton`, `lyra_symbol`):** Strips function bodies to signatures/types across Rust, TypeScript/JS, Python, Go, C/C++/Java/C#, and Lua, or fetches a single symbol's exact lines.
- **Log & JSON compression (`lyra_filter`, `lyra_run`):** Strips ANSI codes, collapses passing test lines and build progress noise, deduplicates repeated lines, and summarizes oversized JSON arrays while keeping all errors and summaries intact.
- **Token-budgeted exploration (`lyra_map`, `lyra_grep`):** Respects `.gitignore`, groups grep hits by file, and clamps minified long lines.
- **Dual Library + Binary crate:** Embed `tokenlyra_mcp::TokenLyraEngine` in your own Rust tools or run `tokenlyra-mcp` directly as an MCP server.

## MCP Tools

| Tool | Purpose |
| :--- | :--- |
| `lyra_read` | Cached file reader with line slicing, unchanged hit markers, and auto-diff |
| `lyra_skeleton` | Structural file skeleton (signatures, structs/classes, doc comments) |
| `lyra_symbol` | Extract exact lines for a specific function, struct, or class |
| `lyra_grep` | Regex search grouped by file, ignoring `.gitignore` & binaries |
| `lyra_map` | Token-budgeted symbol map or compact directory tree |
| `lyra_filter` | Compress raw test, build, or JSON output |
| `lyra_run` | Run a command with timeout and return compressed output |
| `lyra_stats` | Report or reset session token savings |

## Installation & Build

```bash
cargo build --release
```

Binary output:
- Windows: `target/release/tokenlyra-mcp.exe`
- macOS / Linux: `target/release/tokenlyra-mcp`

Or install directly into Cargo bin:

```bash
cargo install --path .
```

## Antigravity MCP Configuration

Add to `~/.gemini/config/mcp_config.json` (after running `cargo install --path .`):

```json
{
  "mcpServers": {
    "tokenlyra": {
      "command": "C:\\Users\\<you>\\.cargo\\bin\\tokenlyra-mcp.exe",
      "args": []
    }
  }
}
```

Then inside any project folder, run once to add TokenLyra rules to `AGENTS.md`:

```bash
tokenlyra-mcp init
```

## CLI Benchmark

Test token savings directly from the terminal:

```bash
tokenlyra-mcp bench .
tokenlyra-mcp bench src/skeleton.rs
```

## Use as a Rust Library

Add `tokenlyra-mcp` to `Cargo.toml`, then call `TokenLyraEngine`:

```rust
use tokenlyra_mcp::{cache::ReadOptions, TokenLyraEngine};

let mut engine = TokenLyraEngine::new(".", false);
let skel = engine.skeleton("src/lib.rs", 200)?;
println!("{}", skel.content);

let read = engine.read_file("src/lib.rs", ReadOptions::default())?;
println!("Tokens delivered: {}", read.delivered_tokens);
```

## License

MIT — Copyright (c) 2026 [xanhAD](https://github.com/xanhAD)
