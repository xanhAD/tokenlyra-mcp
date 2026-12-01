use crate::tokenizer::estimate_tokens;
use serde::Serialize;
use std::path::Path;

/// Supported source language families for structural skeletonization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    TypeScript,
    Python,
    Go,
    CLike,
    Lua,
    Unknown,
}

impl Language {
    pub fn from_path(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Language::Rust,
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Language::TypeScript,
            "py" | "pyi" => Language::Python,
            "go" => Language::Go,
            "c" | "h" | "cc" | "cpp" | "hpp" | "java" | "cs" => Language::CLike,
            "lua" | "luau" => Language::Lua,
            _ => Language::Unknown,
        }
    }
}

/// Extracted code symbol metadata.
#[derive(Debug, Clone, Serialize)]
pub struct SymbolInfo {
    pub name: String,
    pub kind: &'static str,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
}

/// Result of extracting a file skeleton.
#[derive(Debug, Clone)]
pub struct SkeletonResult {
    pub content: String,
    pub raw_tokens: usize,
    pub delivered_tokens: usize,
    pub symbols: Vec<SymbolInfo>,
}

/// Extracts a compact structural skeleton (signatures, types, doc comments) from source code.
pub fn extract_skeleton(path: &Path, text: &str, max_lines: usize) -> SkeletonResult {
    let lang = Language::from_path(path);
    let raw_tokens = estimate_tokens(text);
    let symbols = list_symbols(path, text);

    let body = match lang {
        Language::Python => skeleton_python(text),
        Language::Lua => skeleton_lua(text),
        Language::Rust | Language::TypeScript | Language::Go | Language::CLike => {
            skeleton_braced(text, lang)
        }
        Language::Unknown => skeleton_fallback(text, max_lines),
    };

    let mut lines: Vec<&str> = body.lines().collect();
    let total = lines.len();
    let clamped = if total > max_lines {
        lines.truncate(max_lines);
        format!(
            "{}\n[... skeleton truncated at {max_lines}/{total} lines]",
            lines.join("\n")
        )
    } else {
        body
    };

    let delivered_tokens = estimate_tokens(&clamped);
    SkeletonResult {
        content: clamped,
        raw_tokens,
        delivered_tokens,
        symbols,
    }
}

/// Lists top-level and type-level symbols with start/end line ranges.
pub fn list_symbols(path: &Path, text: &str) -> Vec<SymbolInfo> {
    let lang = Language::from_path(path);
    let lines: Vec<&str> = text.lines().collect();
    match lang {
        Language::Python => list_symbols_python(&lines),
        Language::Lua => list_symbols_lua(&lines),
        Language::Rust | Language::TypeScript | Language::Go | Language::CLike => {
            list_symbols_braced(&lines, lang)
        }
        Language::Unknown => Vec::new(),
    }
}

/// Extracts matching symbol bodies with line numbers (`line|code`).
pub fn extract_symbol(path: &Path, text: &str, query: &str) -> Option<String> {
    let symbols = list_symbols(path, text);
    let lines: Vec<&str> = text.lines().collect();
    let q_lower = query.to_ascii_lowercase();

    let mut exact: Vec<&SymbolInfo> = symbols.iter().filter(|s| s.name == query).collect();
    if exact.is_empty() {
        exact = symbols
            .iter()
            .filter(|s| s.name.to_ascii_lowercase().contains(&q_lower))
            .collect();
    }
    if exact.is_empty() {
        return None;
    }

    let mut out = Vec::new();
    for sym in exact.into_iter().take(5) {
        out.push(format!(
            "[{kind} {name} L{start}-{end}]",
            kind = sym.kind,
            name = sym.name,
            start = sym.start_line,
            end = sym.end_line
        ));
        let s_idx = sym.start_line.saturating_sub(1);
        let e_idx = sym.end_line.min(lines.len());
        for (offset, line) in lines[s_idx..e_idx].iter().enumerate() {
            out.push(format!("{}|{line}", s_idx + offset + 1));
        }
    }
    Some(out.join("\n"))
}

fn skeleton_braced(text: &str, lang: Language) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let brace_deltas = compute_brace_deltas(&lines);

    let mut out: Vec<String> = Vec::new();
    let mut depth: i32 = 0;
    let mut i = 0usize;
    let mut import_run = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        let (opens, closes) = brace_deltas[i];
        let next_depth = (depth + opens - closes).max(0);

        // Collapse long consecutive import/use headers at depth 0
        if depth == 0 && is_import_line(trimmed, lang) {
            import_run += 1;
            if import_run <= 4 {
                out.push(format!("{}|{line}", i + 1));
            } else if import_run == 5 {
                out.push("  // ... (+more imports)".to_string());
            }
            depth = next_depth;
            i += 1;
            continue;
        }
        import_run = 0;

        // Detect function/method body start when brace depth rises
        if opens > closes && is_collapsible_fn(trimmed, lang) && next_depth > 0 {
            let start_idx = i;
            let entry_depth = depth;
            let mut scan_depth = next_depth;
            let mut j = i + 1;
            while j < lines.len() && scan_depth > entry_depth {
                let (o, c) = brace_deltas[j];
                scan_depth = (scan_depth + o - c).max(0);
                j += 1;
            }
            let body_lines = j.saturating_sub(start_idx + 2);
            if body_lines > 2 {
                let sig = line.trim_end();
                if sig.ends_with('{') {
                    out.push(format!(
                        "{}|{} /* {body_lines} lines */ }}",
                        start_idx + 1,
                        sig
                    ));
                } else {
                    out.push(format!(
                        "{}|{line} {{ /* {body_lines} lines */ }}",
                        start_idx + 1
                    ));
                }
                depth = scan_depth;
                i = j;
                continue;
            }
        }

        // Keep lines at top-level or direct container members (depth <= 1), skip deep test/impl noise
        if depth <= 1 || closes > opens && next_depth <= 1 {
            out.push(format!("{}|{line}", i + 1));
        }

        depth = next_depth;
        i += 1;
    }

    out.join("\n")
}

fn skeleton_python(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut import_run = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        let indent = leading_indent(line);

        if indent == 0 && (trimmed.starts_with("import ") || trimmed.starts_with("from ")) {
            import_run += 1;
            if import_run <= 4 {
                out.push(format!("{}|{line}", i + 1));
            } else if import_run == 5 {
                out.push("  # ... (+more imports)".to_string());
            }
            i += 1;
            continue;
        }
        import_run = 0;

        if trimmed.starts_with("def ") || trimmed.starts_with("async def ") {
            // Handle multi-line signature until ':'
            let sig_start = i;
            let mut sig_end = i;
            while sig_end + 1 < lines.len() && !lines[sig_end].trim_end().ends_with(':') {
                sig_end += 1;
            }
            for (k, sig_line) in lines.iter().enumerate().take(sig_end + 1).skip(sig_start) {
                out.push(format!("{}|{sig_line}", k + 1));
            }
            let mut j = sig_end + 1;
            // Include single-line docstring if present
            if j < lines.len() {
                let next_t = lines[j].trim();
                if (next_t.starts_with("\"\"\"") && next_t.ends_with("\"\"\"") && next_t.len() >= 6)
                    || (next_t.starts_with("'''") && next_t.ends_with("'''") && next_t.len() >= 6)
                {
                    out.push(format!("{}|{}", j + 1, lines[j]));
                    j += 1;
                }
            }
            let body_start = j;
            while j < lines.len() {
                let t = lines[j].trim();
                if t.is_empty() || leading_indent(lines[j]) > indent {
                    j += 1;
                } else {
                    break;
                }
            }
            let skipped = j.saturating_sub(body_start);
            if skipped > 0 {
                let pad = " ".repeat(indent + 4);
                out.push(format!("{pad}# ... ({skipped} lines)"));
            }
            i = j;
            continue;
        }

        if indent <= 4 || trimmed.starts_with("class ") || trimmed.starts_with('@') {
            out.push(format!("{}|{line}", i + 1));
        }
        i += 1;
    }

    out.join("\n")
}

fn skeleton_lua(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.starts_with("function ") || trimmed.starts_with("local function ") {
            let start = i;
            let mut depth = 1i32;
            let mut j = i + 1;
            while j < lines.len() && depth > 0 {
                let t = lines[j].trim();
                if t.starts_with("function ")
                    || t.starts_with("local function ")
                    || t.starts_with("if ")
                    || t.starts_with("for ")
                    || t.starts_with("while ")
                {
                    if !t.ends_with("end") {
                        depth += 1;
                    }
                } else if t == "end" || t.starts_with("end ") || t.starts_with("end)") {
                    depth -= 1;
                }
                j += 1;
            }
            let skipped = j.saturating_sub(start + 2);
            if skipped > 1 {
                out.push(format!("{}|{line} --[[ {skipped} lines ]] end", start + 1));
                i = j;
                continue;
            }
        }
        out.push(format!("{}|{line}", i + 1));
        i += 1;
    }
    out.join("\n")
}

fn skeleton_fallback(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (idx, line) in lines.iter().take(max_lines).enumerate() {
        if !line.trim().is_empty() {
            out.push(format!("{}|{line}", idx + 1));
        }
    }
    out.join("\n")
}

fn list_symbols_braced(lines: &[&str], lang: Language) -> Vec<SymbolInfo> {
    let deltas = compute_brace_deltas(lines);
    let mut symbols = Vec::new();
    let mut depth: i32 = 0;

    for (i, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let (opens, closes) = deltas[i];
        if depth <= 1 {
            if let Some((kind, name)) = parse_braced_decl(trimmed, lang) {
                let end_line = if opens > closes {
                    find_matching_brace_line(&deltas, i, depth) + 1
                } else {
                    i + 1
                };
                symbols.push(SymbolInfo {
                    name,
                    kind,
                    start_line: i + 1,
                    end_line,
                    signature: trimmed.trim_end_matches('{').trim().to_string(),
                });
            }
        }
        depth = (depth + opens - closes).max(0);
    }
    symbols
}

fn list_symbols_python(lines: &[&str]) -> Vec<SymbolInfo> {
    let mut symbols = Vec::new();
    for (i, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let indent = leading_indent(line);
        let (kind, rest) = if let Some(r) = trimmed.strip_prefix("class ") {
            ("class", r)
        } else if let Some(r) = trimmed.strip_prefix("async def ") {
            ("fn", r)
        } else if let Some(r) = trimmed.strip_prefix("def ") {
            ("fn", r)
        } else {
            continue;
        };

        let name = extract_ident(rest);
        if name.is_empty() {
            continue;
        }
        let mut j = i + 1;
        while j < lines.len() {
            let t = lines[j].trim();
            if t.is_empty() || leading_indent(lines[j]) > indent {
                j += 1;
            } else {
                break;
            }
        }
        symbols.push(SymbolInfo {
            name,
            kind,
            start_line: i + 1,
            end_line: j,
            signature: trimmed.trim_end_matches(':').to_string(),
        });
    }
    symbols
}

fn list_symbols_lua(lines: &[&str]) -> Vec<SymbolInfo> {
    let mut symbols = Vec::new();
    for (i, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let rest = if let Some(r) = trimmed.strip_prefix("local function ") {
            r
        } else if let Some(r) = trimmed.strip_prefix("function ") {
            r
        } else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.' || *c == ':')
            .collect();
        if name.is_empty() {
            continue;
        }
        let mut depth = 1i32;
        let mut j = i + 1;
        while j < lines.len() && depth > 0 {
            let t = lines[j].trim();
            if t.starts_with("function ")
                || t.starts_with("local function ")
                || t.starts_with("if ")
                || t.starts_with("for ")
                || t.starts_with("while ")
            {
                if !t.ends_with("end") {
                    depth += 1;
                }
            } else if t == "end" || t.starts_with("end ") || t.starts_with("end)") {
                depth -= 1;
            }
            j += 1;
        }
        symbols.push(SymbolInfo {
            name,
            kind: "fn",
            start_line: i + 1,
            end_line: j,
            signature: trimmed.to_string(),
        });
    }
    symbols
}

fn find_matching_brace_line(deltas: &[(i32, i32)], start_idx: usize, base_depth: i32) -> usize {
    let mut d = base_depth;
    for (idx, &(opens, closes)) in deltas.iter().enumerate().skip(start_idx) {
        d = (d + opens - closes).max(0);
        if idx > start_idx && d <= base_depth {
            return idx;
        }
    }
    deltas.len().saturating_sub(1)
}

fn compute_brace_deltas(lines: &[&str]) -> Vec<(i32, i32)> {
    let mut deltas = Vec::with_capacity(lines.len());
    let mut in_block_comment = false;

    for &line in lines {
        let bytes = line.as_bytes();
        let mut i = 0usize;
        let mut opens = 0i32;
        let mut closes = 0i32;
        let mut in_string: Option<u8> = None;

        while i < bytes.len() {
            let b = bytes[i];
            if in_block_comment {
                if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    in_block_comment = false;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if let Some(q) = in_string {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == q {
                    in_string = None;
                }
                i += 1;
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() {
                if bytes[i + 1] == b'/' {
                    break;
                }
                if bytes[i + 1] == b'*' {
                    in_block_comment = true;
                    i += 2;
                    continue;
                }
            }
            if b == b'"' || b == b'\'' || b == b'`' {
                in_string = Some(b);
            } else if b == b'{' {
                opens += 1;
            } else if b == b'}' {
                closes += 1;
            }
            i += 1;
        }
        deltas.push((opens, closes));
    }
    deltas
}

fn is_import_line(trimmed: &str, lang: Language) -> bool {
    match lang {
        Language::Rust => trimmed.starts_with("use "),
        Language::TypeScript => {
            trimmed.starts_with("import ") || trimmed.starts_with("export type ")
        }
        Language::Go => trimmed.starts_with("import "),
        Language::CLike => {
            trimmed.starts_with("#include ")
                || trimmed.starts_with("import ")
                || trimmed.starts_with("using ")
        }
        _ => false,
    }
}

fn is_collapsible_fn(trimmed: &str, lang: Language) -> bool {
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
        return false;
    }
    let container_kw = [
        "struct ",
        "enum ",
        "trait ",
        "interface ",
        "class ",
        "impl ",
        "impl<",
        "mod ",
        "namespace ",
        "type ",
    ];
    let stripped = strip_visibility_prefixes(trimmed);
    if container_kw.iter().any(|kw| stripped.starts_with(kw)) {
        return false;
    }

    match lang {
        Language::Rust => stripped.starts_with("fn ") || stripped.starts_with("async fn "),
        Language::TypeScript => {
            stripped.starts_with("function ")
                || stripped.starts_with("async function ")
                || trimmed.contains("=> {")
                || (trimmed.contains('(')
                    && trimmed.ends_with('{')
                    && !trimmed.starts_with("if ")
                    && !trimmed.starts_with("for ")
                    && !trimmed.starts_with("while ")
                    && !trimmed.starts_with("switch "))
        }
        Language::Go => stripped.starts_with("func "),
        Language::CLike => {
            trimmed.contains('(')
                && !trimmed.starts_with("if ")
                && !trimmed.starts_with("for ")
                && !trimmed.starts_with("while ")
                && !trimmed.starts_with("switch ")
        }
        _ => false,
    }
}

fn parse_braced_decl(trimmed: &str, lang: Language) -> Option<(&'static str, String)> {
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
        return None;
    }
    let s = strip_visibility_prefixes(trimmed);

    let pairs: &[(&str, &str)] = match lang {
        Language::Rust => &[
            ("async fn ", "fn"),
            ("fn ", "fn"),
            ("struct ", "struct"),
            ("enum ", "enum"),
            ("trait ", "trait"),
            ("impl ", "impl"),
            ("mod ", "mod"),
            ("type ", "type"),
        ],
        Language::TypeScript => &[
            ("async function ", "fn"),
            ("function ", "fn"),
            ("class ", "class"),
            ("interface ", "interface"),
            ("type ", "type"),
            ("enum ", "enum"),
        ],
        Language::Go => &[("func ", "fn"), ("type ", "type")],
        Language::CLike => &[
            ("class ", "class"),
            ("struct ", "struct"),
            ("interface ", "interface"),
            ("enum ", "enum"),
        ],
        _ => &[],
    };

    for &(prefix, kind) in pairs {
        if let Some(rest) = s.strip_prefix(prefix) {
            let name = extract_ident(rest);
            if !name.is_empty() {
                return Some((kind, name));
            }
        }
    }

    // Go receiver methods: func (r *Receiver) Name(...)
    if lang == Language::Go && s.starts_with("func (") {
        if let Some(after_paren) = s.split(')').nth(1) {
            let name = extract_ident(after_paren.trim_start());
            if !name.is_empty() {
                return Some(("method", name));
            }
        }
    }

    None
}

fn strip_visibility_prefixes(mut s: &str) -> &str {
    loop {
        let before = s;
        for kw in [
            "pub(crate) ",
            "pub(super) ",
            "pub ",
            "export default ",
            "export ",
            "public ",
            "private ",
            "protected ",
            "static ",
            "unsafe ",
            "const ",
            "default ",
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
            }
        }
        if s == before {
            return s;
        }
    }
}

fn extract_ident(s: &str) -> String {
    s.trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

fn leading_indent(line: &str) -> usize {
    line.bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_rust_function_bodies_and_keeps_signatures() {
        let src = r#"
use std::io;
use std::fs;

/// Computes something useful.
pub fn alpha(x: i32) -> i32 {
    let a = x + 1;
    let b = a * 2;
    let c = b - 3;
    c
}

pub struct Config {
    pub port: u16,
}
"#;
        let res = extract_skeleton(Path::new("demo.rs"), src, 200);
        assert!(res
            .content
            .contains("pub fn alpha(x: i32) -> i32 { /* 4 lines */ }"));
        assert!(res.content.contains("pub struct Config"));
        assert!(res.content.contains("pub port: u16"));
        assert!(!res.content.contains("let b = a * 2;"));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "alpha" && s.kind == "fn"));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "Config" && s.kind == "struct"));
    }

    #[test]
    fn extracts_single_python_symbol() {
        let src = "class Box:\n    def area(self, w, h):\n        return w * h\n\ndef helper():\n    x = 1\n    return x\n";
        let out = extract_symbol(Path::new("calc.py"), src, "helper").unwrap();
        assert!(out.contains("5|def helper():"));
        assert!(out.contains("7|    return x"));
        assert!(!out.contains("class Box"));
    }
}
