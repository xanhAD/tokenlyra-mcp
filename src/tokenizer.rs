use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fast, subword-aware token estimator tuned for source code, JSON, and natural language.
///
/// Avoids shipping multi-megabyte BPE tables while staying close to cl100k/o200k counts
/// by splitting identifiers on camelCase/snake_case boundaries, counting punctuation
/// clusters, indentation runs, and multi-byte UTF-8 characters.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }

    let mut tokens: usize = 0;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\n' {
            tokens += 1;
            // Collapse leading indentation spaces/tabs into ~1 token per 4 spaces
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
            // Single space usually merges with the following token in BPE; count runs > 1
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
                    if next == '_' {
                        subwords += 1;
                        prev_lower = false;
                        prev_digit = false;
                    } else if next.is_ascii_uppercase() && prev_lower {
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
            // Common paired operators (::, ->, =>, ==, !=, <=, >=, &&, ||, //, /*) are 1 token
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
            // Non-ASCII characters (Vietnamese diacritics, CJK, emoji) average ~1.5 tokens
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

/// Tracks token savings across a session or workspace.
#[derive(Debug, Default, Clone)]
pub struct SavingsTracker {
    by_tool: BTreeMap<String, ToolMetrics>,
}

impl SavingsTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, tool: &str, raw_tokens: usize, delivered_tokens: usize) {
        let entry = self.by_tool.entry(tool.to_string()).or_default();
        entry.calls += 1;
        entry.raw_tokens += raw_tokens;
        entry.delivered_tokens += delivered_tokens;
    }

    pub fn reset(&mut self) {
        self.by_tool.clear();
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
        let mut out = format!(
            "TokenLyra Savings: {} saved ({:.1}% | raw {} -> delivered {} across {} calls)\n",
            s.total_saved_tokens,
            s.savings_percent,
            s.total_raw_tokens,
            s.total_delivered_tokens,
            s.total_calls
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

    #[test]
    fn estimates_empty_and_code() {
        assert_eq!(estimate_tokens(""), 0);
        let code = "pub fn compute_token_budget(max_items: usize) -> usize {\n    max_items * 2\n}\n";
        let est = estimate_tokens(code);
        assert!(est >= 12 && est <= 28, "unexpected estimate: {est}");
    }

    #[test]
    fn tracker_calculates_savings() {
        let mut tracker = SavingsTracker::new();
        tracker.record("lyra_read", 1000, 200);
        tracker.record("lyra_filter", 500, 100);
        let summary = tracker.summary();
        assert_eq!(summary.total_calls, 2);
        assert_eq!(summary.total_saved_tokens, 1200);
        assert!((summary.savings_percent - 80.0).abs() < 0.01);
    }
}
