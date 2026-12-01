use crate::error::Result;
use crate::path_util::{display_rel_path, is_probably_binary};
use crate::tokenizer::estimate_tokens;
use similar::TextDiff;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_MAX_LINES: usize = 250;
const MAX_LINE_CHARS: usize = 320;

/// Options controlling `SmartReader::read`.
#[derive(Debug, Clone)]
pub struct ReadOptions {
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub max_lines: usize,
    pub force: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            start_line: None,
            end_line: None,
            max_lines: DEFAULT_MAX_LINES,
            force: false,
        }
    }
}

/// Output produced by `SmartReader::read`.
#[derive(Debug, Clone)]
pub struct ReadResult {
    pub content: String,
    pub raw_tokens: usize,
    pub delivered_tokens: usize,
    pub cache_hit: bool,
    pub diff_returned: bool,
}

#[derive(Debug, Clone)]
struct CachedFile {
    text: String,
    total_lines: usize,
    ranges: Vec<(usize, usize)>,
}

impl CachedFile {
    fn covers(&self, start: usize, end: usize) -> bool {
        self.ranges.iter().any(|&(s, e)| s <= start && e >= end)
    }

    fn record_range(&mut self, start: usize, end: usize) {
        self.ranges.push((start, end));
        self.ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(self.ranges.len());
        for (s, e) in self.ranges.drain(..) {
            if let Some(last) = merged.last_mut() {
                if s <= last.1.saturating_add(1) {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        self.ranges = merged;
    }
}

/// Session-scoped file cache that deduplicates unchanged reads and returns diffs on edits.
#[derive(Debug, Default)]
pub struct SmartReader {
    entries: HashMap<PathBuf, CachedFile>,
}

impl SmartReader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn invalidate(&mut self, path: &Path) {
        self.entries.remove(path);
    }

    /// Reads `path` relative to `root`, returning either a compact slice, a cached marker, or a diff.
    pub fn read(&mut self, root: &Path, path: &Path, opts: ReadOptions) -> Result<ReadResult> {
        let bytes = fs::read(path)?;
        let rel = display_rel_path(root, path);

        if is_probably_binary(&bytes) {
            let msg = format!("[BINARY: {rel} ({} bytes)]", bytes.len());
            let delivered_tokens = estimate_tokens(&msg);
            return Ok(ReadResult {
                content: msg,
                raw_tokens: delivered_tokens,
                delivered_tokens,
                cache_hit: false,
                diff_returned: false,
            });
        }

        let text = String::from_utf8_lossy(&bytes).into_owned();
        let raw_tokens = estimate_tokens(&text);
        let lines: Vec<&str> = text.lines().collect();
        let total_lines = lines.len().max(1);

        let max_lines = opts.max_lines.max(1);
        let eff_start = opts.start_line.unwrap_or(1).clamp(1, total_lines);
        let req_end = opts
            .end_line
            .unwrap_or(total_lines)
            .clamp(eff_start, total_lines);
        let eff_end = req_end.min(eff_start + max_lines - 1);

        if !opts.force {
            if let Some(cached) = self.entries.get(path) {
                if cached.text == text && cached.covers(eff_start, eff_end) {
                    let msg = format!(
                        "[CACHED UNCHANGED: {rel} L{eff_start}-{eff_end}/{total_lines}] Reuse context or pass force=true."
                    );
                    let delivered_tokens = estimate_tokens(&msg);
                    return Ok(ReadResult {
                        content: msg,
                        raw_tokens,
                        delivered_tokens,
                        cache_hit: true,
                        diff_returned: false,
                    });
                }

                if cached.text != text && opts.start_line.is_none() && opts.end_line.is_none() {
                    if let Some(diff_msg) =
                        build_compact_diff(&rel, &cached.text, &text, total_lines)
                    {
                        let slice_preview =
                            format_slice(&rel, &lines, eff_start, eff_end, total_lines, false);
                        let diff_tokens = estimate_tokens(&diff_msg);
                        let slice_tokens = estimate_tokens(&slice_preview);
                        if diff_tokens * 4 < slice_tokens * 3 {
                            let mut updated = CachedFile {
                                text: text.clone(),
                                total_lines,
                                ranges: Vec::new(),
                            };
                            updated.record_range(1, total_lines);
                            self.entries.insert(path.to_path_buf(), updated);
                            return Ok(ReadResult {
                                content: diff_msg,
                                raw_tokens,
                                delivered_tokens: diff_tokens,
                                cache_hit: true,
                                diff_returned: true,
                            });
                        }
                    }
                }
            }
        }

        let content = format_slice(&rel, &lines, eff_start, eff_end, total_lines, opts.force);
        let delivered_tokens = estimate_tokens(&content);

        let entry = self
            .entries
            .entry(path.to_path_buf())
            .or_insert_with(|| CachedFile {
                text: String::new(),
                total_lines,
                ranges: Vec::new(),
            });

        if entry.text != text {
            entry.text = text;
            entry.total_lines = total_lines;
            entry.ranges.clear();
        }
        entry.record_range(eff_start, eff_end);

        Ok(ReadResult {
            content,
            raw_tokens,
            delivered_tokens,
            cache_hit: false,
            diff_returned: false,
        })
    }
}

fn format_slice(
    rel: &str,
    lines: &[&str],
    start: usize,
    end: usize,
    total_lines: usize,
    force: bool,
) -> String {
    if lines.is_empty() {
        return format!("[EMPTY: {rel}]");
    }

    let mut out = format!("[{rel} L{start}-{end}/{total_lines}]\n");
    for (idx, line) in lines
        .iter()
        .enumerate()
        .take(end.min(lines.len()))
        .skip(start - 1)
    {
        let line_no = idx + 1;
        if !force && line.chars().count() > MAX_LINE_CHARS {
            let truncated: String = line.chars().take(MAX_LINE_CHARS).collect();
            out.push_str(&format!(
                "{line_no}|{truncated}...[+{} chars]\n",
                line.chars().count() - MAX_LINE_CHARS
            ));
        } else {
            out.push_str(&format!("{line_no}|{line}\n"));
        }
    }
    if end < total_lines {
        out.push_str(&format!(
            "[... truncated at L{end}/{total_lines}; next: start_line={}]",
            end + 1
        ));
    }
    out.trim_end().to_string()
}

fn build_compact_diff(rel: &str, old: &str, new: &str, total_lines: usize) -> Option<String> {
    let diff = TextDiff::from_lines(old, new);
    let unified = diff
        .unified_diff()
        .context_radius(2)
        .header(&format!("a/{rel}"), &format!("b/{rel}"))
        .to_string();

    if unified.trim().is_empty() {
        return None;
    }
    Some(format!(
        "[DIFF since last read: {rel} ({total_lines} lines)]\n{}",
        unified.trim_end()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_test_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tokenlyra_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn caches_unchanged_and_returns_diff_on_edit() {
        let dir = temp_test_dir("cache");
        let file = dir.join("sample.rs");
        let initial: String = (1..=30).map(|i| format!("let x{i} = {i};\n")).collect();
        fs::write(&file, &initial).unwrap();

        let mut reader = SmartReader::new();
        let first = reader.read(&dir, &file, ReadOptions::default()).unwrap();
        assert!(!first.cache_hit);
        assert!(first.content.contains("1|let x1 = 1;"));

        let second = reader.read(&dir, &file, ReadOptions::default()).unwrap();
        assert!(second.cache_hit);
        assert!(!second.diff_returned);
        assert!(second.content.contains("CACHED UNCHANGED"));
        assert!(second.delivered_tokens < first.delivered_tokens / 3);

        let edited = initial.replace("let x15 = 15;", "let x15 = 999;");
        fs::write(&file, &edited).unwrap();
        let third = reader.read(&dir, &file, ReadOptions::default()).unwrap();
        assert!(third.cache_hit);
        assert!(third.diff_returned);
        assert!(third.content.contains("-let x15 = 15;"));
        assert!(third.content.contains("+let x15 = 999;"));

        let _ = fs::remove_dir_all(&dir);
    }
}
