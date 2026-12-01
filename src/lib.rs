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
pub mod setup;
pub mod skeleton;
pub mod tokenizer;

use crate::cache::{ReadOptions, ReadResult, SmartReader};
use crate::error::{LyraError, Result};
use crate::filter::{
    compress_output, run_command_smart, CommandRunResult, FilterOptions, FilterResult,
};
use crate::path_util::{display_rel_path, is_probably_binary, resolve_path};
use crate::repo::{
    dir_tree, find_references, find_symbol_global, grep_compact, repo_map, RepoQueryResult,
};
use crate::setup::{default_cache_dir, default_stats_path};
use crate::skeleton::{extract_skeleton, extract_symbol, SkeletonResult};
use crate::tokenizer::{estimate_tokens, SavingsSummary, SavingsTracker};
use std::fs;
use std::path::{Path, PathBuf};

/// High-level facade combining TokenLyra's L1/L2 cache, skeletonizer, compressor, and stats tracker.
#[derive(Debug)]
pub struct TokenLyraEngine {
    root: PathBuf,
    allow_external: bool,
    reader: SmartReader,
    tracker: SavingsTracker,
}

impl TokenLyraEngine {
    /// Creates an isolated in-memory engine anchored at `root` (ideal for tests and library embedding).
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

    /// Creates an engine backed by persistent `~/.tokenlyra/` cache and lifetime stats.
    pub fn new_persistent(root: impl Into<PathBuf>, allow_external: bool) -> Self {
        let root_path = root.into();
        let canon = fs::canonicalize(&root_path).unwrap_or(root_path);
        let reader = default_cache_dir()
            .map(SmartReader::with_disk_cache)
            .unwrap_or_default();
        let tracker = default_stats_path()
            .map(SavingsTracker::with_persistence)
            .unwrap_or_default();
        Self {
            root: canon,
            allow_external,
            reader,
            tracker,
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

    /// Finds a symbol in a specific `path`, or globally across the workspace when `path` is `None`.
    pub fn find_symbol(&mut self, path: Option<&str>, symbol: &str, exact: bool) -> Result<String> {
        if let Some(p) = path.filter(|s| !s.trim().is_empty()) {
            let resolved = resolve_path(&self.root, Some(p), self.allow_external)?;
            if resolved.is_file() {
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
                return Ok(content);
            }
            let res = find_symbol_global(&self.root, &resolved, symbol, exact);
            self.tracker
                .record("lyra_symbol", res.raw_tokens, res.delivered_tokens);
            return Ok(res.content);
        }

        let res = find_symbol_global(&self.root, &self.root, symbol, exact);
        self.tracker
            .record("lyra_symbol", res.raw_tokens, res.delivered_tokens);
        Ok(res.content)
    }

    pub fn find_refs(
        &mut self,
        symbol: &str,
        path: Option<&str>,
        max_results: usize,
    ) -> Result<RepoQueryResult> {
        let target = resolve_path(&self.root, path, self.allow_external)?;
        let res = find_references(&self.root, &target, symbol, max_results)?;
        self.tracker
            .record("lyra_refs", res.raw_tokens, res.delivered_tokens);
        Ok(res)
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

/// Initializes `AGENTS.md` (or existing rule files) in `dir` with idempotent TokenLyra instructions.
pub fn init_workspace(dir: &Path) -> Result<PathBuf> {
    let paths = setup::activate_project_rules(dir, false)?;
    Ok(paths
        .into_iter()
        .next()
        .unwrap_or_else(|| dir.join("AGENTS.md")))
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
        assert_eq!(content.matches("<!-- tokenlyra-rules:start -->").count(), 1);
        assert_eq!(content.matches("<!-- tokenlyra-rules:end -->").count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
