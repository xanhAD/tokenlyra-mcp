use crate::error::Result;
use crate::path_util::{display_rel_path, is_probably_binary};
use crate::skeleton::{extract_symbol, list_symbols, SymbolInfo};
use crate::tokenizer::estimate_tokens;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_GREP_LINE_CHARS: usize = 180;

/// Result of repo map / tree / grep / symbol search operations with token estimates.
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

/// Generates a token-budgeted repository map prioritized by cross-file import centrality.
pub fn repo_map(root: &Path, target: &Path, max_tokens: usize) -> RepoQueryResult {
    let budget = max_tokens.max(150);
    let files = collect_source_files(target, 400);

    struct FileEntry {
        rel: String,
        syms: Vec<SymbolInfo>,
        raw_tokens: usize,
        centrality: usize,
    }

    let mut parsed: Vec<FileEntry> = Vec::new();
    let mut import_mentions: HashMap<String, usize> = HashMap::new();
    let mut total_raw_tokens = 0usize;

    for file in &files {
        let Ok(bytes) = fs::read(file) else {
            continue;
        };
        if is_probably_binary(&bytes) || bytes.len() > 256 * 1024 {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let tok = estimate_tokens(&text);
        total_raw_tokens += tok;

        for line in text.lines().take(80) {
            let t = line.trim();
            if is_import_or_use(t) {
                for word in t
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .filter(|w| w.len() >= 3)
                {
                    *import_mentions
                        .entry(word.to_ascii_lowercase())
                        .or_insert(0) += 1;
                }
            }
        }

        let syms = list_symbols(file, &text);
        let rel = display_rel_path(root, file);
        parsed.push(FileEntry {
            rel,
            syms,
            raw_tokens: tok,
            centrality: 0,
        });
    }

    for entry in &mut parsed {
        let stem = Path::new(&entry.rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut score = import_mentions.get(&stem).copied().unwrap_or(0) * 10;
        if matches!(
            stem.as_str(),
            "lib" | "main" | "mod" | "index" | "app" | "__init__"
        ) {
            score += 25;
        }
        score += entry.syms.len().min(12);
        entry.centrality = score;
    }

    // Most central files first, alphabetical tie-breaker
    parsed.sort_by(|a, b| {
        b.centrality
            .cmp(&a.centrality)
            .then_with(|| a.rel.cmp(&b.rel))
    });

    let mut lines = Vec::new();
    let mut used_tokens = 0usize;
    let mut mapped_files = 0usize;
    let total_files = parsed.len();

    for entry in parsed {
        let _ = entry.raw_tokens;
        let line = if entry.syms.is_empty() {
            entry.rel
        } else {
            let sym_names: Vec<String> = entry.syms.into_iter().take(12).map(|s| s.name).collect();
            format!("{}: {}", entry.rel, sym_names.join(", "))
        };

        let cost = estimate_tokens(&line) + 1;
        if used_tokens + cost > budget {
            break;
        }
        used_tokens += cost;
        mapped_files += 1;
        lines.push(line);
    }

    if mapped_files < total_files {
        lines.push(format!(
            "[... {mapped_files}/{total_files} files shown within {budget}-token budget]"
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

/// Searches all source files in `target` for symbols matching `query` (exact or fuzzy).
pub fn find_symbol_global(root: &Path, target: &Path, query: &str, exact: bool) -> RepoQueryResult {
    let files = collect_source_files(target, 600);
    let q_lower = query.to_ascii_lowercase();

    struct Hit {
        score: usize,
        rel: String,
        path: PathBuf,
        sym: SymbolInfo,
    }

    let mut hits: Vec<Hit> = Vec::new();
    let mut raw_tokens = 0usize;

    for file in files {
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        if is_probably_binary(&bytes) || bytes.len() > 256 * 1024 {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        raw_tokens += estimate_tokens(&text);
        let rel = display_rel_path(root, &file);

        for sym in list_symbols(&file, &text) {
            let name_lower = sym.name.to_ascii_lowercase();
            let score = if sym.name == query {
                1000
            } else if exact {
                continue;
            } else if name_lower == q_lower {
                800
            } else if name_lower.starts_with(&q_lower) {
                600
            } else if name_lower.contains(&q_lower) {
                400
            } else if is_subsequence(&q_lower, &name_lower) {
                200
            } else {
                continue;
            };

            hits.push(Hit {
                score,
                rel: rel.clone(),
                path: file.clone(),
                sym,
            });
        }
    }

    if hits.is_empty() {
        let msg = format!("[no symbol matching '{query}']");
        let tok = estimate_tokens(&msg);
        return RepoQueryResult {
            content: msg,
            raw_tokens: tok,
            delivered_tokens: tok,
        };
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.sym.name.len().cmp(&b.sym.name.len()))
            .then_with(|| a.rel.cmp(&b.rel))
    });

    // If 1-2 strong exact hits, inline their body immediately to save a round-trip!
    let top_exact: Vec<&Hit> = hits.iter().filter(|h| h.score >= 800).take(2).collect();
    if !top_exact.is_empty()
        && top_exact.len() <= 2
        && hits.iter().filter(|h| h.score >= 800).count() <= 2
    {
        let mut sections = Vec::new();
        for hit in top_exact {
            if let Ok(text) = fs::read_to_string(&hit.path) {
                if let Some(body) = extract_symbol(&hit.path, &text, &hit.sym.name) {
                    sections.push(format!("[{}]\n{body}", hit.rel));
                }
            }
        }
        if !sections.is_empty() {
            let content = sections.join("\n\n");
            let delivered_tokens = estimate_tokens(&content);
            return RepoQueryResult {
                content,
                raw_tokens: raw_tokens.max(delivered_tokens),
                delivered_tokens,
            };
        }
    }

    let mut out = format!("[{} symbol matches for '{query}']\n", hits.len());
    for hit in hits.into_iter().take(20) {
        out.push_str(&format!(
            "{}:L{}-{} [{}] {}\n",
            hit.rel, hit.sym.start_line, hit.sym.end_line, hit.sym.kind, hit.sym.signature
        ));
    }
    let content = out.trim_end().to_string();
    let delivered_tokens = estimate_tokens(&content);

    RepoQueryResult {
        content,
        raw_tokens: raw_tokens.max(delivered_tokens),
        delivered_tokens,
    }
}

/// Finds all word-boundary references to `symbol` across workspace files, grouped by file.
pub fn find_references(
    root: &Path,
    target: &Path,
    symbol: &str,
    max_results: usize,
) -> Result<RepoQueryResult> {
    let escaped = regex::escape(symbol.trim());
    let pattern = format!(r"\b{escaped}\b");
    grep_compact(root, target, &pattern, false, max_results)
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

fn is_import_or_use(trimmed: &str) -> bool {
    trimmed.starts_with("use ")
        || trimmed.starts_with("mod ")
        || trimmed.starts_with("import ")
        || trimmed.starts_with("from ")
        || trimmed.starts_with("#include ")
        || trimmed.contains("require(")
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut n_chars = needle.chars();
    let mut current = n_chars.next();
    for h in haystack.chars() {
        if let Some(c) = current {
            if h == c {
                current = n_chars.next();
            }
        } else {
            return true;
        }
    }
    current.is_none()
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
    fn groups_grep_matches_by_file_and_finds_global_symbols() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tokenlyra_repo_{nanos}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("src/core.rs"),
            "pub fn unique_engine_boot() {\n    let x = 1;\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/a.rs"),
            "use crate::core;\npub fn alpha() { unique_engine_boot(); }\npub fn beta() {}\n",
        )
        .unwrap();
        fs::write(dir.join("src/b.rs"), "fn alpha_helper() {}\n").unwrap();

        let res = grep_compact(&dir, &dir, "alpha", false, 20).unwrap();
        assert!(res.content.contains("src/a.rs:"));
        assert!(res.content.contains("src/b.rs:"));

        let map = repo_map(&dir, &dir, 500);
        // core.rs is imported by a.rs, so it ranks before b.rs!
        let core_pos = map.content.find("src/core.rs").unwrap();
        let b_pos = map.content.find("src/b.rs").unwrap();
        assert!(core_pos < b_pos);

        let sym = find_symbol_global(&dir, &dir, "unique_engine_boot", false);
        assert!(sym.content.contains("src/core.rs"));
        assert!(sym.content.contains("let x = 1;"));

        let refs = find_references(&dir, &dir, "unique_engine_boot", 20).unwrap();
        assert!(refs.content.contains("src/a.rs:"));
        assert!(refs.content.contains("src/core.rs:"));

        let _ = fs::remove_dir_all(&dir);
    }
}
