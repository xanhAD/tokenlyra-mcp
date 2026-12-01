# TokenLyra (`tokenlyra-mcp`)

Local-first MCP server (stdio) and Rust library for reducing LLM token consumption in Antigravity, Cursor, Claude, and Windsurf.

## Install

```bash
# From GitHub
cargo install --git https://github.com/xanhAD/tokenlyra-mcp

# Or from crates.io (once published)
cargo install tokenlyra-mcp
```

## Quick Setup (1 Command)

Automatically registers `tokenlyra` in Antigravity (and detected IDEs) plus installs `/tokenlyra` slash command:

```bash
tokenlyra-mcp setup
```

Toggle project rules in any repository:

```bash
tokenlyra-mcp on      # Enable rules in AGENTS.md / CLAUDE.md / .cursorrules / .windsurfrules
tokenlyra-mcp off     # Remove rules cleanly
tokenlyra-mcp status  # Check IDE configs, L2 cache, and savings
tokenlyra-mcp stats   # View lifetime token savings
```

## Use as a Rust Library

```toml
[dependencies]
tokenlyra-mcp = { git = "https://github.com/xanhAD/tokenlyra-mcp" }
```

```rust
use tokenlyra_mcp::TokenLyraEngine;

let mut engine = TokenLyraEngine::new(".", false);
let skel = engine.skeleton("src/lib.rs", 200)?;
println!("{}", skel.content);
```

## MCP Tools

- `lyra_read` — L1/L2 cached reader (slices, lockfile `query` shield, unchanged hits, diffs)
- `lyra_skeleton` — Code signatures & types without bodies
- `lyra_symbol` — Extract a function/class by name (single file or global repo search)
- `lyra_refs` — Find callers, imports, and usages before refactoring
- `lyra_grep` — Compact regex search grouped by file
- `lyra_map` — Centrality-ranked repo symbol map or directory tree
- `lyra_filter` / `lyra_run` — Compress logs, test output, or large JSON
- `lyra_stats` — Session & lifetime token savings report

## License

MIT
