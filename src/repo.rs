use crate::error::Result;
use crate::path_util::{display_rel_path, is_probably_binary};
use crate::skeleton::list_symbols;
use crate::tokenizer::estimate_tokens;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_GREP_LINE_CHARS: usize = 180;

/// Result of repo map / tree / grep operations with token estimates.
#[derive(Debug, Clone)]
pub struct RepoQueryResult {
    pub content: String,
    pub raw_tokens: usize,
    pub delivered_tokens: usize,
}

/// Builds a compact gitignore-aware directory tree within an entry budget.
pub fn dir_tree(
    root: &Path,
    target: &Path,
    max_depth: usize,
    max_entries: usize,
) -> RepoQueryResult {
    let mut entries: Vec<(String, bool, u64)> = Vec::new();
    let walker = WalkBuilder::new(target)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .max_depth(Some(max_depth.max(1)))
        .sort_by_file_name(|a, b| a.cmp(b))
        .build();

    let mut total_seen = 0usize;
    for dent in walker.flatten() {
        let p = dent.path();
        if p == target {
            continue;
        }
        total_seen += 1;
        if entries.len() < max_entries {
            let rel = display_rel_path(target, p);
            let is_dir = dent.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            let size = if is_dir {
                0
            } else {
                dent.metadata().map(|m| m.len()).unwrap_or(0)
            };
            entries.push((rel, is_dir, size));
        }
    }

    let root_label = display_rel_path(root, target);
    let header = if root_label.is_empty() {
        ".".to_string()
    } else {
        root_label
    };
    let mut out = format!("{header}/\n");
    for (rel, is_dir, size) in &entries {
        let depth = rel.matches('/').count();
        let indent = "  ".repeat(depth + 1);
        let name = rel.rsplit('/').next().unwrap_or(rel);
        if *is_dir {
            out.push_str(&format!("{indent}{name}/\n"));
        } else {
            out.push_str(&format!("{indent}{name} ({})\n", format_bytes(*size)));
        }
    }
    if total_seen > entries.len() {
        out.push_str(&format!(
            "  ... (+{} more entries)",
            total_seen - entries.len()
        ));
    }

    let content = out.trim_end().to_string();
    let delivered_tokens = estimate_tokens(&content);
    let raw_tokens = delivered_tokens.max(total_seen * 4);
    RepoQueryResult {
        content,
        raw_tokens,
        delivered_tokens,
    }
}

/// Generates a token-budgeted repository map listing files and top symbols.
pub fn repo_map(root: &Path, target: &Path, max_tokens: usize) -> RepoQueryResult {
    let budget = max_tokens.max(150);
    let files = collect_source_files(target, 300);

    let mut total_raw_tokens = 0usize;
    let mut lines = Vec::new();
    let mut used_tokens = 0usize;
    let mut mapped_files = 0usize;

    for file in &files {
        let Ok(bytes) = fs::read(file) else {
            continue;
        };
        if is_probably_binary(&bytes) || bytes.len() > 256 * 1024 {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        total_raw_tokens += estimate_tokens(&text);

        let syms = list_symbols(file, &text);
        let rel = display_rel_path(root, file);
        let entry = if syms.is_empty() {
            rel
        } else {
            let sym_names: Vec<String> = syms.into_iter().take(12).map(|s| s.name).collect();
            format!("{rel}: {}", sym_names.join(", "))
        };

        let cost = estimate_tokens(&entry) + 1;
        if used_tokens + cost > budget {
            break;
        }
        used_tokens += cost;
        mapped_files += 1;
        lines.push(entry);
    }

    if mapped_files < files.len() {
        lines.push(format!(
            "[... {mapped_files}/{} files shown within {budget}-token budget]",
            files.len()
        ));
    }

    let content = if lines.is_empty() {
        "[no source files found]".to_string()
    } else {
        lines.join("\n")
    };
    let delivered_tokens = estimate_tokens(&content);

    RepoQueryResult {
        content,
        raw_tokens: total_raw_tokens.max(delivered_tokens),
        delivered_tokens,
    }
}

/// Searches workspace files with regex and groups matches by file for minimal token overhead.
pub fn grep_compact(
    root: &Path,
    target: &Path,
    pattern: &str,
    case_insensitive: bool,
    max_matches: usize,
) -> Result<RepoQueryResult> {
    let re = RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .build()?;

    let files = collect_source_files(target, 1000);
    let mut grouped: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut match_count = 0usize;
    let mut raw_match_tokens = 0usize;
    let limit = max_matches.max(1);

    'outer: for file in files {
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        if is_probably_binary(&bytes) || bytes.len() > 512 * 1024 {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let rel = display_rel_path(root, &file);

        for (idx, line) in text.lines().enumerate() {
            if re.is_match(line) {
                raw_match_tokens += estimate_tokens(&format!("{rel}:{}:{line}", idx + 1));
                let compact_line = clamp_line(line.trim());
                grouped
                    .entry(rel.clone())
                    .or_default()
                    .push((idx + 1, compact_line));
                match_count += 1;
                if match_count >= limit {
                    break 'outer;
                }
            }
        }
    }

    if grouped.is_empty() {
        let msg = format!("[0 matches for /{pattern}/]");
        let tok = estimate_tokens(&msg);
        return Ok(RepoQueryResult {
            content: msg,
            raw_tokens: tok,
            delivered_tokens: tok,
        });
    }

    let mut out = format!("[{match_count} matches across {} files]\n", grouped.len());
    for (file, hits) in grouped {
        out.push_str(&format!("{file}:\n"));
        for (line_no, snippet) in hits {
            out.push_str(&format!("  {line_no}|{snippet}\n"));
        }
    }
    if match_count >= limit {
        out.push_str(&format!("[capped at {limit} matches]"));
    }

    let content = out.trim_end().to_string();
    let delivered_tokens = estimate_tokens(&content);
    Ok(RepoQueryResult {
        content,
        raw_tokens: raw_match_tokens.max(delivered_tokens),
        delivered_tokens,
    })
}

fn collect_source_files(target: &Path, limit: usize) -> Vec<PathBuf> {
    if target.is_file() {
        return vec![target.to_path_buf()];
    }
    let mut files = Vec::new();
    let walker = WalkBuilder::new(target)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .sort_by_file_name(|a, b| a.cmp(b))
        .build();

    for dent in walker.flatten() {
        if dent.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            files.push(dent.into_path());
            if files.len() >= limit {
                break;
            }
        }
    }
    files
}

fn clamp_line(line: &str) -> String {
    if line.chars().count() <= MAX_GREP_LINE_CHARS {
        line.to_string()
    } else {
        let head: String = line.chars().take(MAX_GREP_LINE_CHARS).collect();
        format!("{head}...")
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{}KB", bytes / 1024)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn groups_grep_matches_by_file() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tokenlyra_repo_{nanos}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("src/a.rs"),
            "pub fn alpha() {}\npub fn beta() {}\n",
        )
        .unwrap();
        fs::write(dir.join("src/b.rs"), "fn alpha_helper() {}\n").unwrap();

        let res = grep_compact(&dir, &dir, "alpha", false, 20).unwrap();
        assert!(res.content.contains("src/a.rs:"));
        assert!(res.content.contains("1|pub fn alpha() {}"));
        assert!(res.content.contains("src/b.rs:"));

        let map = repo_map(&dir, &dir, 500);
        assert!(map.content.contains("src/a.rs: alpha, beta"));

        let _ = fs::remove_dir_all(&dir);
    }
}
