use crate::error::Result;
use crate::path_util::{display_rel_path, is_probably_binary};
use crate::tokenizer::estimate_tokens;
use serde::{Deserialize, Serialize};
use similar::TextDiff;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_MAX_LINES: usize = 250;
const MAX_LINE_CHARS: usize = 320;
const MAX_CACHEABLE_BYTES: usize = 2 * 1024 * 1024;
const MAX_DISK_CACHE_FILES: usize = 250;

/// Options controlling `SmartReader::read`.
#[derive(Debug, Clone)]
pub struct ReadOptions {
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub max_lines: usize,
    pub query: Option<String>,
    pub force: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            start_line: None,
            end_line: None,
            max_lines: DEFAULT_MAX_LINES,
            query: None,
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
    session_seen: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct DiskCacheEntry {
    path: String,
    text: String,
    total_lines: usize,
}

impl CachedFile {
    fn covers(&self, start: usize, end: usize) -> bool {
        self.session_seen && self.ranges.iter().any(|&(s, e)| s <= start && e >= end)
    }

    fn record_range(&mut self, start: usize, end: usize) {
        self.session_seen = true;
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

/// Two-tier (L1 memory + optional L2 disk) file cache with lockfile shielding and diffs.
#[derive(Debug, Default)]
pub struct SmartReader {
    entries: HashMap<PathBuf, CachedFile>,
    disk_cache_dir: Option<PathBuf>,
}

impl SmartReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a `SmartReader` backed by an L2 persistent cache directory on disk.
    pub fn with_disk_cache(cache_dir: PathBuf) -> Self {
        Self {
            entries: HashMap::new(),
            disk_cache_dir: Some(cache_dir),
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        if let Some(ref dir) = self.disk_cache_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }

    pub fn invalidate(&mut self, path: &Path) {
        self.entries.remove(path);
        if let Some(ref dir) = self.disk_cache_dir {
            let _ = fs::remove_file(disk_cache_path(dir, path));
        }
    }

    /// Returns `(file_count, total_bytes)` stored in the L2 disk cache.
    pub fn disk_cache_usage(&self) -> (usize, u64) {
        let Some(ref dir) = self.disk_cache_dir else {
            return (0, 0);
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return (0, 0);
        };
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    count += 1;
                    bytes += meta.len();
                }
            }
        }
        (count, bytes)
    }

    /// Reads `path` relative to `root`, applying lockfile shielding, cache deduplication, or diffs.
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

        // Targeted substring query on any file (including lockfiles)
        if let Some(q) = opts.query.as_deref().filter(|s| !s.trim().is_empty()) {
            let content = query_shielded_lines(&rel, &lines, q);
            let delivered_tokens = estimate_tokens(&content);
            return Ok(ReadResult {
                content,
                raw_tokens,
                delivered_tokens,
                cache_hit: false,
                diff_returned: false,
            });
        }

        // Lockfile & minified asset shield
        if !opts.force && opts.start_line.is_none() && opts.end_line.is_none() {
            if let Some(kind) = detect_shield_kind(path, &lines) {
                let content = format!(
                    "[{kind}: {rel} ({total_lines} lines, ~{raw_tokens} tok). Pass query=\"<pkg>\", start_line/end_line, or force=true.]"
                );
                let delivered_tokens = estimate_tokens(&content);
                return Ok(ReadResult {
                    content,
                    raw_tokens,
                    delivered_tokens,
                    cache_hit: false,
                    diff_returned: false,
                });
            }
        }

        let max_lines = opts.max_lines.max(1);
        let eff_start = opts.start_line.unwrap_or(1).clamp(1, total_lines);
        let req_end = opts
            .end_line
            .unwrap_or(total_lines)
            .clamp(eff_start, total_lines);
        let eff_end = req_end.min(eff_start + max_lines - 1);

        // Hydrate from L2 disk cache if not yet in L1
        if !self.entries.contains_key(path) {
            if let Some(disk_entry) = self.load_from_disk(path) {
                self.entries.insert(
                    path.to_path_buf(),
                    CachedFile {
                        text: disk_entry.text,
                        total_lines: disk_entry.total_lines,
                        ranges: Vec::new(),
                        session_seen: false,
                    },
                );
            }
        }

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

                if cached.session_seen
                    && cached.text != text
                    && opts.start_line.is_none()
                    && opts.end_line.is_none()
                {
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
                                session_seen: true,
                            };
                            updated.record_range(1, total_lines);
                            self.entries.insert(path.to_path_buf(), updated);
                            self.save_to_disk(path, &text, total_lines);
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

        self.save_to_disk(path, &text, total_lines);

        let entry = self
            .entries
            .entry(path.to_path_buf())
            .or_insert_with(|| CachedFile {
                text: String::new(),
                total_lines,
                ranges: Vec::new(),
                session_seen: false,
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

    fn load_from_disk(&self, path: &Path) -> Option<DiskCacheEntry> {
        let dir = self.disk_cache_dir.as_ref()?;
        let cache_file = disk_cache_path(dir, path);
        let raw = fs::read_to_string(cache_file).ok()?;
        serde_json::from_str::<DiskCacheEntry>(&raw).ok()
    }

    fn save_to_disk(&self, path: &Path, text: &str, total_lines: usize) {
        let Some(ref dir) = self.disk_cache_dir else {
            return;
        };
        if text.len() > MAX_CACHEABLE_BYTES {
            return;
        }
        let _ = fs::create_dir_all(dir);
        prune_disk_cache_if_needed(dir);
        let cache_file = disk_cache_path(dir, path);
        let entry = DiskCacheEntry {
            path: path.to_string_lossy().into_owned(),
            text: text.to_string(),
            total_lines,
        };
        if let Ok(json) = serde_json::to_string(&entry) {
            let _ = fs::write(cache_file, json);
        }
    }
}

fn detect_shield_kind(path: &Path, lines: &[&str]) -> Option<&'static str> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    const LOCKFILES: &[&str] = &[
        "cargo.lock",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "poetry.lock",
        "gemfile.lock",
        "composer.lock",
        "go.sum",
        "bun.lock",
    ];
    if LOCKFILES.contains(&name.as_str()) && lines.len() > 40 {
        return Some("LOCKFILE SHIELD");
    }

    if name.ends_with(".min.js") || name.ends_with(".min.css") || name.ends_with(".bundle.js") {
        return Some("MINIFIED ASSET SHIELD");
    }

    if lines.len() >= 3 {
        let total_chars: usize = lines.iter().take(20).map(|l| l.len()).sum();
        let avg = total_chars / lines.len().min(20);
        if avg > 500 {
            return Some("GIANT LINE SHIELD");
        }
    }

    None
}

fn query_shielded_lines(rel: &str, lines: &[&str], query: &str) -> String {
    let q_lower = query.to_ascii_lowercase();
    let mut hits: Vec<usize> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        if line.to_ascii_lowercase().contains(&q_lower) {
            hits.push(idx);
            if hits.len() >= 15 {
                break;
            }
        }
    }

    if hits.is_empty() {
        return format!("[0 matches for '{query}' in {rel}]");
    }

    let mut include = vec![false; lines.len()];
    for hit in hits {
        let lo = hit.saturating_sub(1);
        let hi = (hit + 2).min(lines.len() - 1);
        for flag in &mut include[lo..=hi] {
            *flag = true;
        }
    }

    let mut out = format!("[{rel} query='{query}']\n");
    let mut prev_included = true;
    for (idx, line) in lines.iter().enumerate() {
        if include[idx] {
            if !prev_included && idx > 0 {
                out.push_str("---\n");
            }
            let snippet = if line.chars().count() > MAX_LINE_CHARS {
                let s: String = line.chars().take(MAX_LINE_CHARS).collect();
                format!("{s}...")
            } else {
                (*line).to_string()
            };
            out.push_str(&format!("{}|{snippet}\n", idx + 1));
            prev_included = true;
        } else {
            prev_included = false;
        }
    }
    out.trim_end().to_string()
}

fn disk_cache_path(dir: &Path, target: &Path) -> PathBuf {
    let key = fnv1a_64(&target.to_string_lossy());
    dir.join(format!("{key:016x}.json"))
}

fn fnv1a_64(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn prune_disk_cache_if_needed(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    if files.len() > MAX_DISK_CACHE_FILES {
        for old in files.into_iter().take(50) {
            let _ = fs::remove_file(old);
        }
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

        let edited = initial.replace("let x15 = 15;", "let x15 = 999;");
        fs::write(&file, &edited).unwrap();
        let third = reader.read(&dir, &file, ReadOptions::default()).unwrap();
        assert!(third.cache_hit);
        assert!(third.diff_returned);
        assert!(third.content.contains("-let x15 = 15;"));
        assert!(third.content.contains("+let x15 = 999;"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shields_lockfiles_and_supports_surgical_query() {
        let dir = temp_test_dir("lockshield");
        let lock = dir.join("Cargo.lock");
        let mut content = String::new();
        for i in 0..80 {
            content.push_str(&format!(
                "[[package]]\nname = \"crate_{i}\"\nversion = \"0.1.{i}\"\n\n"
            ));
        }
        content.push_str("[[package]]\nname = \"serde_json\"\nversion = \"1.0.154\"\n");
        fs::write(&lock, &content).unwrap();

        let mut reader = SmartReader::new();
        let shielded = reader.read(&dir, &lock, ReadOptions::default()).unwrap();
        assert!(shielded.content.contains("LOCKFILE SHIELD"));
        assert!(shielded.delivered_tokens < shielded.raw_tokens / 10);

        let queried = reader
            .read(
                &dir,
                &lock,
                ReadOptions {
                    query: Some("serde_json".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(queried.content.contains("1.0.154"));
        assert!(!queried.content.contains("crate_0"));

        let _ = fs::remove_dir_all(&dir);
    }
}
