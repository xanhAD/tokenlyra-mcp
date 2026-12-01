use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Fast, subword-aware token estimator tuned for source code, JSON, and natural language.
///
/// Splits identifiers on camelCase/snake_case boundaries and counts punctuation clusters,
/// indentation runs, and multi-byte UTF-8 characters without bundling megabyte BPE tables.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }

    let mut tokens: usize = 0;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\n' {
            tokens += 1;
            let mut indent = 0usize;
            while let Some(&next) = chars.peek() {
                if next == ' ' {
                    indent += 1;
                    chars.next();
                } else if next == '\t' {
                    indent += 2;
                    chars.next();
                } else {
                    break;
                }
            }
            if indent > 0 {
                tokens += indent.div_ceil(4);
            }
        } else if ch.is_ascii_whitespace() {
            let mut run = 1usize;
            while let Some(&next) = chars.peek() {
                if next.is_ascii_whitespace() && next != '\n' {
                    run += 1;
                    chars.next();
                } else {
                    break;
                }
            }
            if run > 2 {
                tokens += (run - 1).div_ceil(4);
            }
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            let mut len = 1usize;
            let mut subwords = 1usize;
            let mut prev_lower = ch.is_ascii_lowercase();
            let mut prev_digit = ch.is_ascii_digit();

            while let Some(&next) = chars.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    chars.next();
                    len += 1;
                    if next == '_' || (next.is_ascii_uppercase() && prev_lower) {
                        subwords += 1;
                        prev_lower = false;
                        prev_digit = false;
                    } else if next.is_ascii_digit() != prev_digit {
                        subwords += 1;
                        prev_digit = next.is_ascii_digit();
                        prev_lower = false;
                    } else {
                        prev_lower = next.is_ascii_lowercase();
                    }
                } else {
                    break;
                }
            }
            tokens += subwords.max(len.div_ceil(5));
        } else if ch.is_ascii_punctuation() {
            let mut run = 1usize;
            while let Some(&next) = chars.peek() {
                if next.is_ascii_punctuation() && run < 3 {
                    run += 1;
                    chars.next();
                } else {
                    break;
                }
            }
            tokens += 1;
        } else {
            let mut non_ascii = 1usize;
            while let Some(&next) = chars.peek() {
                if !next.is_ascii() && !next.is_whitespace() && non_ascii < 4 {
                    non_ascii += 1;
                    chars.next();
                } else {
                    break;
                }
            }
            tokens += (non_ascii * 3).div_ceil(2);
        }
    }

    tokens.max(1)
}

/// Per-tool token savings metrics.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolMetrics {
    pub calls: usize,
    pub raw_tokens: usize,
    pub delivered_tokens: usize,
}

impl ToolMetrics {
    pub fn saved_tokens(&self) -> usize {
        self.raw_tokens.saturating_sub(self.delivered_tokens)
    }

    pub fn savings_percent(&self) -> f64 {
        if self.raw_tokens == 0 {
            0.0
        } else {
            (self.saved_tokens() as f64 / self.raw_tokens as f64) * 100.0
        }
    }
}

/// Aggregate savings summary across all tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavingsSummary {
    pub total_calls: usize,
    pub total_raw_tokens: usize,
    pub total_delivered_tokens: usize,
    pub total_saved_tokens: usize,
    pub savings_percent: f64,
    pub by_tool: BTreeMap<String, ToolMetrics>,
}

/// Tracks token savings across a session and optionally persists lifetime metrics on disk.
#[derive(Debug, Default, Clone)]
pub struct SavingsTracker {
    by_tool: BTreeMap<String, ToolMetrics>,
    persist_path: Option<PathBuf>,
}

impl SavingsTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a tracker backed by a JSON file on disk, loading existing lifetime totals.
    pub fn with_persistence(path: PathBuf) -> Self {
        let mut tracker = Self {
            by_tool: BTreeMap::new(),
            persist_path: Some(path),
        };
        tracker.load_from_disk();
        tracker
    }

    pub fn persist_path(&self) -> Option<&Path> {
        self.persist_path.as_deref()
    }

    pub fn record(&mut self, tool: &str, raw_tokens: usize, delivered_tokens: usize) {
        let entry = self.by_tool.entry(tool.to_string()).or_default();
        entry.calls += 1;
        entry.raw_tokens += raw_tokens;
        entry.delivered_tokens += delivered_tokens;
        self.save_to_disk();
    }

    pub fn reset(&mut self) {
        self.by_tool.clear();
        if let Some(ref p) = self.persist_path {
            let _ = fs::remove_file(p);
        }
    }

    fn load_from_disk(&mut self) {
        let Some(ref path) = self.persist_path else {
            return;
        };
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(map) = serde_json::from_str::<BTreeMap<String, ToolMetrics>>(&content) {
                self.by_tool = map;
            }
        }
    }

    fn save_to_disk(&self) {
        let Some(ref path) = self.persist_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.by_tool) {
            let _ = fs::write(path, json);
        }
    }

    pub fn summary(&self) -> SavingsSummary {
        let mut total_calls = 0usize;
        let mut total_raw_tokens = 0usize;
        let mut total_delivered_tokens = 0usize;

        for m in self.by_tool.values() {
            total_calls += m.calls;
            total_raw_tokens += m.raw_tokens;
            total_delivered_tokens += m.delivered_tokens;
        }

        let total_saved_tokens = total_raw_tokens.saturating_sub(total_delivered_tokens);
        let savings_percent = if total_raw_tokens == 0 {
            0.0
        } else {
            (total_saved_tokens as f64 / total_raw_tokens as f64) * 100.0
        };

        SavingsSummary {
            total_calls,
            total_raw_tokens,
            total_delivered_tokens,
            total_saved_tokens,
            savings_percent,
            by_tool: self.by_tool.clone(),
        }
    }

    pub fn format_compact(&self) -> String {
        let s = self.summary();
        if s.total_calls == 0 {
            return "TokenLyra stats: 0 calls recorded yet.".to_string();
        }
        // Rough blended reference estimate (~$3 / 1M input tokens)
        let est_usd = (s.total_saved_tokens as f64 / 1_000_000.0) * 3.0;
        let mut out = format!(
            "TokenLyra Savings: {} saved ({:.1}% | raw {} -> delivered {} | {} calls | ~${:.4})\n",
            s.total_saved_tokens,
            s.savings_percent,
            s.total_raw_tokens,
            s.total_delivered_tokens,
            s.total_calls,
            est_usd
        );
        for (tool, m) in &s.by_tool {
            out.push_str(&format!(
                "  {tool}: {} calls | -{} tok ({:.1}%)\n",
                m.calls,
                m.saved_tokens(),
                m.savings_percent()
            ));
        }
        out.trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn estimates_empty_and_code() {
        assert_eq!(estimate_tokens(""), 0);
        let code =
            "pub fn compute_token_budget(max_items: usize) -> usize {\n    max_items * 2\n}\n";
        let est = estimate_tokens(code);
        assert!((12..=28).contains(&est), "unexpected estimate: {est}");
    }

    #[test]
    fn tracker_calculates_savings_and_persists() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let stats_file = std::env::temp_dir().join(format!("tokenlyra_stats_{nanos}.json"));

        {
            let mut tracker = SavingsTracker::with_persistence(stats_file.clone());
            tracker.record("lyra_read", 1000, 200);
            tracker.record("lyra_filter", 500, 100);
        }

        let reloaded = SavingsTracker::with_persistence(stats_file.clone());
        let summary = reloaded.summary();
        assert_eq!(summary.total_calls, 2);
        assert_eq!(summary.total_saved_tokens, 1200);
        assert!((summary.savings_percent - 80.0).abs() < 0.01);

        let _ = fs::remove_file(&stats_file);
    }
}
