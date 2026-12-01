# TokenLyra (`tokenlyra-mcp`)

Local-first **MCP server (stdio)** and **Rust library crate** built to drastically cut LLM context and token usage for **Antigravity** and other AI coding assistants — zero external servers, zero telemetry, single native binary.

## Features

- **Local-only stdio transport:** Communicates directly via `stdin`/`stdout` with near-zero latency; source code and logs never leave your machine.
- **Lean tool schemas:** Concise MCP tool descriptions minimize system-prompt token overhead on every turn.
- **Smart file caching & diffs (`lyra_read`):** Deduplicates unchanged reads (`[CACHED UNCHANGED]`) and sends compact unified diffs when a previously read file is modified.
- **Multi-language skeletons (`lyra_skeleton`, `lyra_symbol`):** Strips function bodies to signatures/types across Rust, TypeScript/JS, Python, Go, C/C++/Java/C#, and Lua, or extracts a single symbol's exact lines.
- **Log & JSON compression (`lyra_filter`, `lyra_run`):** Strips ANSI codes, collapses passing test lines and build progress noise, deduplicates repeated lines, and summarizes oversized JSON arrays while preserving errors and summaries.
- **Token-budgeted exploration (`lyra_map`, `lyra_grep`):** Respects `.gitignore`, groups grep hits by file, and clamps minified long lines.
- **Dual Library + Binary crate:** Embed `tokenlyra_mcp::TokenLyraEngine` in Rust apps or run `tokenlyra-mcp` directly as a local MCP server.

## MCP Tools

| Tool | Purpose |
| :--- | :--- |
| `lyra_read` | Cached file reader with line slicing, unchanged hit markers, and auto-diff |
| `lyra_skeleton` | Structural file skeleton (signatures, structs/classes, doc comments) |
| `lyra_symbol` | Extract exact lines for a specific function, struct, or class |
| `lyra_grep` | Regex search grouped by file, respecting `.gitignore` & binaries |
| `lyra_map` | Token-budgeted symbol map or compact directory tree |
| `lyra_filter` | Compress raw test, build, or JSON output |
| `lyra_run` | Run a command with timeout and return compressed output |
| `lyra_stats` | Report or reset session token savings |

## Install via Rust (Cargo)

### Option 1: Install from GitHub (always latest)

```bash
cargo install --git https://github.com/xanhAD/tokenlyra-mcp
```

### Option 2: Install from crates.io (once published)

```bash
cargo install tokenlyra-mcp
```

### Option 3: Build from local source

```bash
git clone https://github.com/xanhAD/tokenlyra-mcp.git
cd tokenlyra-mcp
cargo install --path .
```

This installs `tokenlyra-mcp` into `~/.cargo/bin/` (on Windows: `C:\Users\<you>\.cargo\bin\tokenlyra-mcp.exe`).

## Antigravity MCP Configuration

Add `tokenlyra` to `~/.gemini/config/mcp_config.json`:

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

*(On macOS/Linux, set `"command": "tokenlyra-mcp"` or `~/.cargo/bin/tokenlyra-mcp`.)*

Then inside any project folder, run once to add TokenLyra rules to `AGENTS.md`:

```bash
tokenlyra-mcp init
```

## Use as a Rust Library

Add to your `Cargo.toml`:

```bash
cargo add tokenlyra-mcp
```

Or pull directly from GitHub in `Cargo.toml`:

```toml
[dependencies]
tokenlyra-mcp = { git = "https://github.com/xanhAD/tokenlyra-mcp" }
```

Example usage:

```rust
use tokenlyra_mcp::{cache::ReadOptions, filter::FilterOptions, TokenLyraEngine};

fn main() -> tokenlyra_mcp::error::Result<()> {
    let mut engine = TokenLyraEngine::new(".", false);

    // 1. Structural skeleton (saves ~70-85% tokens)
    let skel = engine.skeleton("src/lib.rs", 200)?;
    println!("{}", skel.content);

    // 2. Cached smart read (returns diff or unchanged marker on subsequent reads)
    let read = engine.read_file("src/lib.rs", ReadOptions::default())?;
    println!("Delivered tokens: {}", read.delivered_tokens);

    // 3. Compress noisy logs
    let filtered = engine.filter_text("test a ... ok\ntest b ... ok\n", FilterOptions::default());
    println!("{}", filtered.content);

    Ok(())
}
```

## CLI Benchmark

Test token savings directly from the terminal:

```bash
tokenlyra-mcp bench .
tokenlyra-mcp bench src/skeleton.rs
```

## Publishing to crates.io (Maintainer)

```bash
cargo login <your-crates-io-api-token>
cargo publish --dry-run
cargo publish
```

## License

MIT — Copyright (c) 2026 [xanhAD](https://github.com/xanhAD)
