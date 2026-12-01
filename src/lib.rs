//! # TokenLyra (`tokenlyra-mcp`)
//!
//! Local-first MCP server and Rust library for cutting LLM context and token usage.
//!
//! ## Library Usage
//!
//! ```rust
//! use tokenlyra_mcp::{filter::FilterOptions, TokenLyraEngine};
//!
//! let mut engine = TokenLyraEngine::new(".", false);
//! let res = engine.filter_text("test a ... ok\ntest b ... ok\n", FilterOptions::default());
//! assert!(res.content.contains("2 passing tests collapsed"));
//! ```

pub mod cache;
pub mod error;
pub mod filter;
pub mod mcp;
pub mod path_util;
pub mod repo;
pub mod skeleton;
pub mod tokenizer;

use crate::cache::{ReadOptions, ReadResult, SmartReader};
use crate::error::{LyraError, Result};
use crate::filter::{
    compress_output, run_command_smart, CommandRunResult, FilterOptions, FilterResult,
};
use crate::path_util::{display_rel_path, is_probably_binary, resolve_path};
use crate::repo::{dir_tree, grep_compact, repo_map, RepoQueryResult};
use crate::skeleton::{extract_skeleton, extract_symbol, SkeletonResult};
use crate::tokenizer::{estimate_tokens, SavingsSummary, SavingsTracker};
use std::fs;
use std::path::{Path, PathBuf};

/// High-level facade combining TokenLyra's file cache, skeletonizer, compressor, and stats tracker.
#[derive(Debug)]
pub struct TokenLyraEngine {
    root: PathBuf,
    allow_external: bool,
    reader: SmartReader,
    tracker: SavingsTracker,
}

impl TokenLyraEngine {
    /// Creates a new engine anchored at `root`.
    pub fn new(root: impl Into<PathBuf>, allow_external: bool) -> Self {
        let root_path = root.into();
        let canon = fs::canonicalize(&root_path).unwrap_or(root_path);
        Self {
            root: canon,
            allow_external,
            reader: SmartReader::new(),
            tracker: SavingsTracker::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn stats(&self) -> SavingsSummary {
        self.tracker.summary()
    }

    pub fn format_stats(&self) -> String {
        self.tracker.format_compact()
    }

    pub fn reset_stats(&mut self) {
        self.tracker.reset();
        self.reader.clear();
    }

    pub fn read_file(&mut self, path: &str, opts: ReadOptions) -> Result<ReadResult> {
        let resolved = resolve_path(&self.root, Some(path), self.allow_external)?;
        let res = self.reader.read(&self.root, &resolved, opts)?;
        self.tracker
            .record("lyra_read", res.raw_tokens, res.delivered_tokens);
        Ok(res)
    }

    pub fn skeleton(&mut self, path: &str, max_lines: usize) -> Result<SkeletonResult> {
        let resolved = resolve_path(&self.root, Some(path), self.allow_external)?;
        let bytes = fs::read(&resolved)?;
        if is_probably_binary(&bytes) {
            return Err(LyraError::InvalidInput(format!(
                "{} is binary",
                display_rel_path(&self.root, &resolved)
            )));
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut res = extract_skeleton(&resolved, &text, max_lines.max(1));
        let rel = display_rel_path(&self.root, &resolved);
        res.content = format!("[SKELETON: {rel}]\n{}", res.content);
        res.delivered_tokens = estimate_tokens(&res.content);
        self.tracker
            .record("lyra_skeleton", res.raw_tokens, res.delivered_tokens);
        Ok(res)
    }

    pub fn find_symbol(&mut self, path: &str, symbol: &str) -> Result<String> {
        let resolved = resolve_path(&self.root, Some(path), self.allow_external)?;
        let bytes = fs::read(&resolved)?;
        if is_probably_binary(&bytes) {
            return Err(LyraError::InvalidInput(
                "cannot inspect binary file".to_string(),
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        let raw_tokens = estimate_tokens(&text);
        let rel = display_rel_path(&self.root, &resolved);
        let content = match extract_symbol(&resolved, &text, symbol) {
            Some(found) => format!("[{rel}]\n{found}"),
            None => format!("[symbol '{symbol}' not found in {rel}]"),
        };
        let delivered_tokens = estimate_tokens(&content);
        self.tracker
            .record("lyra_symbol", raw_tokens, delivered_tokens);
        Ok(content)
    }

    pub fn grep(
        &mut self,
        pattern: &str,
        path: Option<&str>,
        case_insensitive: bool,
        max_matches: usize,
    ) -> Result<RepoQueryResult> {
        let target = resolve_path(&self.root, path, self.allow_external)?;
        let res = grep_compact(&self.root, &target, pattern, case_insensitive, max_matches)?;
        self.tracker
            .record("lyra_grep", res.raw_tokens, res.delivered_tokens);
        Ok(res)
    }

    pub fn repo_map(&mut self, path: Option<&str>, max_tokens: usize) -> Result<RepoQueryResult> {
        let target = resolve_path(&self.root, path, self.allow_external)?;
        let res = repo_map(&self.root, &target, max_tokens);
        self.tracker
            .record("lyra_map", res.raw_tokens, res.delivered_tokens);
        Ok(res)
    }

    pub fn dir_tree(
        &mut self,
        path: Option<&str>,
        max_depth: usize,
        max_entries: usize,
    ) -> Result<RepoQueryResult> {
        let target = resolve_path(&self.root, path, self.allow_external)?;
        let res = dir_tree(&self.root, &target, max_depth, max_entries);
        self.tracker
            .record("lyra_map", res.raw_tokens, res.delivered_tokens);
        Ok(res)
    }

    pub fn filter_text(&mut self, text: &str, opts: FilterOptions) -> FilterResult {
        let res = compress_output(text, opts);
        self.tracker
            .record("lyra_filter", res.raw_tokens, res.delivered_tokens);
        res
    }

    pub fn run_command(
        &mut self,
        command: &str,
        timeout_secs: u64,
        opts: FilterOptions,
    ) -> Result<CommandRunResult> {
        let res = run_command_smart(&self.root, command, timeout_secs, opts)?;
        self.tracker
            .record("lyra_run", res.raw_tokens, res.delivered_tokens);
        Ok(res)
    }
}

const RULES_START: &str = "<!-- tokenlyra-rules:start -->";
const RULES_END: &str = "<!-- tokenlyra-rules:end -->";

const TOKENLYRA_AGENTS_BLOCK: &str = r#"<!-- tokenlyra-rules:start -->
## TokenLyra Token-Saving Rules
Prefer TokenLyra MCP tools to minimize context and token consumption:
- Use `lyra_map` to explore architecture before reading individual files.
- Use `lyra_skeleton` to inspect file structure/signatures and `lyra_symbol` to read only the target function/type.
- Use `lyra_read` with `start_line`/`end_line` for targeted slices; rely on its built-in cache & diff on re-reads.
- Use `lyra_grep` for regex searches and `lyra_run` / `lyra_filter` to compress verbose test or build logs.
<!-- tokenlyra-rules:end -->"#;

/// Initializes `AGENTS.md` in `dir` with idempotent TokenLyra instructions.
pub fn init_workspace(dir: &Path) -> Result<PathBuf> {
    let agents_path = dir.join("AGENTS.md");
    let existing = if agents_path.exists() {
        fs::read_to_string(&agents_path)?
    } else {
        String::new()
    };

    let updated = if let (Some(s), Some(e)) = (existing.find(RULES_START), existing.find(RULES_END))
    {
        let end_idx = e + RULES_END.len();
        format!(
            "{}{}{}",
            &existing[..s],
            TOKENLYRA_AGENTS_BLOCK,
            &existing[end_idx..]
        )
    } else if existing.trim().is_empty() {
        format!("{TOKENLYRA_AGENTS_BLOCK}\n")
    } else {
        format!("{}\n\n{TOKENLYRA_AGENTS_BLOCK}\n", existing.trim_end())
    };

    fs::write(&agents_path, updated)?;
    Ok(agents_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn init_workspace_is_idempotent_and_preserves_existing_rules() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tokenlyra_init_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let agents = dir.join("AGENTS.md");
        fs::write(&agents, "# Custom Rules\nKeep it clean.\n").unwrap();

        init_workspace(&dir).unwrap();
        init_workspace(&dir).unwrap();

        let content = fs::read_to_string(&agents).unwrap();
        assert!(content.contains("# Custom Rules"));
        assert_eq!(content.matches(RULES_START).count(), 1);
        assert_eq!(content.matches(RULES_END).count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
