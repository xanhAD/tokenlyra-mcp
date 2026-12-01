use crate::error::{LyraError, Result};
use crate::tokenizer::estimate_tokens;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// Output compression strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    Auto,
    Test,
    Build,
    Json,
    ErrorsOnly,
    Tail,
}

impl FilterMode {
    pub fn from_str_opt(s: Option<&str>) -> Self {
        match s.unwrap_or("auto").to_ascii_lowercase().as_str() {
            "test" => FilterMode::Test,
            "build" => FilterMode::Build,
            "json" => FilterMode::Json,
            "errors" | "errors_only" => FilterMode::ErrorsOnly,
            "tail" => FilterMode::Tail,
            _ => FilterMode::Auto,
        }
    }
}

/// Parameters for `compress_output`.
#[derive(Debug, Clone)]
pub struct FilterOptions {
    pub mode: FilterMode,
    pub max_lines: usize,
    pub max_chars: usize,
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self {
            mode: FilterMode::Auto,
            max_lines: 80,
            max_chars: 6000,
        }
    }
}

/// Compressed output plus token savings metadata.
#[derive(Debug, Clone)]
pub struct FilterResult {
    pub content: String,
    pub mode_used: FilterMode,
    pub raw_tokens: usize,
    pub delivered_tokens: usize,
}

/// Output from `run_command_smart`.
#[derive(Debug, Clone)]
pub struct CommandRunResult {
    pub exit_code: i32,
    pub content: String,
    pub raw_tokens: usize,
    pub delivered_tokens: usize,
}

/// Compresses verbose terminal, test, build, or JSON output for minimal LLM context usage.
pub fn compress_output(raw: &str, opts: FilterOptions) -> FilterResult {
    let raw_tokens = estimate_tokens(raw);
    let cleaned = normalize_terminal_text(raw);

    let mode = match opts.mode {
        FilterMode::Auto => detect_mode(&cleaned),
        other => other,
    };

    let processed = match mode {
        FilterMode::Json => compress_json(&cleaned, opts.max_chars),
        FilterMode::Test => compress_test_logs(&cleaned),
        FilterMode::Build => compress_build_logs(&cleaned),
        FilterMode::ErrorsOnly => extract_errors_only(&cleaned),
        FilterMode::Tail => tail_lines(&cleaned, opts.max_lines),
        FilterMode::Auto => collapse_repeats(&cleaned),
    };

    let budgeted = enforce_budget(&processed, opts.max_lines, opts.max_chars);
    let delivered_tokens = estimate_tokens(&budgeted);

    FilterResult {
        content: budgeted,
        mode_used: mode,
        raw_tokens,
        delivered_tokens,
    }
}

/// Executes a shell command in `root`, enforces a timeout, and compresses stdout/stderr.
pub fn run_command_smart(
    root: &Path,
    command: &str,
    timeout_secs: u64,
    opts: FilterOptions,
) -> Result<CommandRunResult> {
    let cmd_trimmed = command.trim();
    if cmd_trimmed.is_empty() {
        return Err(LyraError::InvalidInput(
            "command cannot be empty".to_string(),
        ));
    }

    let mut child = build_shell_command(cmd_trimmed)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let err_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LyraError::CommandTimeout(timeout_secs));
        }
        thread::sleep(Duration::from_millis(25));
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();

    let stdout_str = String::from_utf8_lossy(&stdout_bytes);
    let stderr_str = String::from_utf8_lossy(&stderr_bytes);

    let combined = match (stdout_str.trim().is_empty(), stderr_str.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout_str.into_owned(),
        (true, false) => stderr_str.into_owned(),
        (false, false) => format!(
            "{}\n[stderr]\n{}",
            stdout_str.trim_end(),
            stderr_str.trim_end()
        ),
    };

    let exit_code = status.code().unwrap_or(-1);
    if combined.is_empty() {
        let msg = format!("[exit {exit_code}] (no output)");
        let tok = estimate_tokens(&msg);
        return Ok(CommandRunResult {
            exit_code,
            content: msg,
            raw_tokens: tok,
            delivered_tokens: tok,
        });
    }

    let filtered = compress_output(&combined, opts);
    let content = format!("[exit {exit_code}]\n{}", filtered.content);
    let delivered_tokens = estimate_tokens(&content);

    Ok(CommandRunResult {
        exit_code,
        content,
        raw_tokens: filtered.raw_tokens,
        delivered_tokens,
    })
}

fn build_shell_command(command: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    }
}

fn ansi_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap()
    })
}

fn normalize_terminal_text(raw: &str) -> String {
    let no_ansi = ansi_regex().replace_all(raw, "");
    let mut out = Vec::new();
    for raw_line in no_ansi.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        // Keep only the final overwrite if '\r' was used for progress bars
        let resolved = line.rsplit('\r').next().unwrap_or(line);
        out.push(resolved.trim_end());
    }
    out.join("\n")
}

fn detect_mode(text: &str) -> FilterMode {
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<Value>(trimmed).is_ok()
    {
        return FilterMode::Json;
    }

    let sample = &text[..text.len().min(6000)];
    if sample.contains("test result:")
        || sample.contains("Running unittests")
        || sample.contains("pytest")
        || sample.contains("Test Suites:")
        || sample.contains("--- FAIL:")
        || sample.contains(" ... ok\n")
    {
        return FilterMode::Test;
    }

    if sample.contains("Compiling ")
        || sample.contains("Downloading ")
        || sample.contains("error[E")
        || sample.contains("npm WARN")
        || sample.contains("warning:")
    {
        return FilterMode::Build;
    }

    FilterMode::Auto
}

fn compress_json(text: &str, max_chars: usize) -> String {
    match serde_json::from_str::<Value>(text.trim()) {
        Ok(val) => {
            if let Ok(compact) = serde_json::to_string(&val) {
                if compact.len() <= max_chars {
                    return compact;
                }
            }
            let summarized = summarize_json_value(&val, 0);
            serde_json::to_string_pretty(&summarized).unwrap_or_else(|_| text.to_string())
        }
        Err(_) => text.to_string(),
    }
}

fn summarize_json_value(val: &Value, depth: usize) -> Value {
    match val {
        Value::String(s) if s.chars().count() > 160 => {
            let head: String = s.chars().take(160).collect();
            Value::String(format!("{head}...[+{} chars]", s.chars().count() - 160))
        }
        Value::Array(items) => {
            let keep = if depth == 0 { 5 } else { 3 };
            if items.len() <= keep {
                Value::Array(
                    items
                        .iter()
                        .map(|v| summarize_json_value(v, depth + 1))
                        .collect(),
                )
            } else {
                let mut out: Vec<Value> = items
                    .iter()
                    .take(keep)
                    .map(|v| summarize_json_value(v, depth + 1))
                    .collect();
                out.push(Value::String(format!(
                    "... (+{} more items)",
                    items.len() - keep
                )));
                Value::Array(out)
            }
        }
        Value::Object(map) => {
            let mut new_map = serde_json::Map::new();
            for (k, v) in map {
                new_map.insert(k.clone(), summarize_json_value(v, depth + 1));
            }
            Value::Object(new_map)
        }
        other => other.clone(),
    }
}

fn compress_test_logs(text: &str) -> String {
    let mut out = Vec::new();
    let mut passed_count = 0usize;
    let mut in_failure_block = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if in_failure_block {
                out.push(String::new());
            }
            continue;
        }

        if is_passing_test_line(trimmed) {
            passed_count += 1;
            in_failure_block = false;
            continue;
        }

        if trimmed.starts_with("failures:")
            || trimmed.contains("FAILED")
            || trimmed.starts_with("--- FAIL")
            || trimmed.starts_with("FAIL ")
            || trimmed.starts_with("panicked at")
            || trimmed.contains("AssertionError")
        {
            in_failure_block = true;
        } else if trimmed.starts_with("test result:") || trimmed.starts_with("Test Suites:") {
            in_failure_block = false;
        }

        if passed_count > 0 && !is_noise_separator(trimmed) {
            out.push(format!("[{passed_count} passing tests collapsed]"));
            passed_count = 0;
        }

        if in_failure_block || is_important_test_line(trimmed) {
            out.push(line.to_string());
        }
    }

    if passed_count > 0 {
        out.push(format!("[{passed_count} passing tests collapsed]"));
    }

    collapse_repeats(&out.join("\n"))
}

fn compress_build_logs(text: &str) -> String {
    let mut out = Vec::new();
    let mut skipped_progress = 0usize;
    let mut seen_warnings = HashSet::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_build_progress_noise(trimmed) {
            skipped_progress += 1;
            continue;
        }
        if trimmed.starts_with("warning:") && !seen_warnings.insert(trimmed.to_string()) {
            continue;
        }
        if skipped_progress > 0 {
            out.push(format!(
                "[{skipped_progress} build progress lines collapsed]"
            ));
            skipped_progress = 0;
        }
        out.push(line.to_string());
    }
    if skipped_progress > 0 {
        out.push(format!(
            "[{skipped_progress} build progress lines collapsed]"
        ));
    }

    collapse_repeats(&out.join("\n"))
}

fn extract_errors_only(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut keep_next = 0usize;

    for line in lines {
        if is_error_or_warning_line(line) {
            out.push(line.to_string());
            keep_next = 2;
        } else if keep_next > 0 && !line.trim().is_empty() {
            out.push(line.to_string());
            keep_next -= 1;
        }
    }
    if out.is_empty() {
        return "[no errors or warnings detected]".to_string();
    }
    collapse_repeats(&out.join("\n"))
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn collapse_repeats(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut prev: Option<&str> = None;
    let mut count = 0usize;

    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if Some(line) == prev {
            count += 1;
        } else {
            if count > 1 {
                out.push(format!("... (repeated {} more times)", count - 1));
            }
            out.push(line.to_string());
            prev = Some(line);
            count = 1;
        }
    }
    if count > 1 {
        out.push(format!("... (repeated {} more times)", count - 1));
    }
    out.join("\n")
}

fn enforce_budget(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let max_lines = max_lines.max(6);

    let line_bounded = if lines.len() <= max_lines {
        text.to_string()
    } else {
        let head_n = max_lines / 3;
        let tail_n = max_lines - head_n - 1;
        let head = &lines[..head_n];
        let tail = &lines[lines.len() - tail_n..];
        let skipped = lines.len() - head_n - tail_n;
        format!(
            "{}\n[... {skipped} lines omitted ...]\n{}",
            head.join("\n"),
            tail.join("\n")
        )
    };

    if line_bounded.chars().count() <= max_chars {
        return line_bounded;
    }

    let chars: Vec<char> = line_bounded.chars().collect();
    let head_c = max_chars / 3;
    let tail_c = max_chars.saturating_sub(head_c + 40);
    let head_str: String = chars[..head_c].iter().collect();
    let tail_str: String = chars[chars.len().saturating_sub(tail_c)..].iter().collect();
    format!("{head_str}\n[... truncated ...]\n{tail_str}")
}

fn is_passing_test_line(t: &str) -> bool {
    (t.starts_with("test ") && t.ends_with(" ... ok"))
        || t.starts_with("✓ ")
        || t.starts_with("PASS ")
        || t.ends_with(" PASSED")
        || t.starts_with("--- PASS:")
}

fn is_important_test_line(t: &str) -> bool {
    t.starts_with("running ")
        || t.starts_with("test result:")
        || t.contains("FAILED")
        || t.contains("ERROR")
        || t.contains("error")
        || t.starts_with("Test Suites:")
        || t.starts_with("Tests:")
        || t.starts_with("FAIL")
        || t.contains("passed")
        || t.contains("failed")
}

fn is_noise_separator(t: &str) -> bool {
    t.chars().all(|c| c == '-' || c == '=' || c == '*')
}

fn is_build_progress_noise(t: &str) -> bool {
    t.starts_with("Compiling ")
        || t.starts_with("Downloading ")
        || t.starts_with("Downloaded ")
        || t.starts_with("Fresh ")
        || t.starts_with("Checking ")
        || t.starts_with("Updating ")
        || t.starts_with("Locking ")
}

fn is_error_or_warning_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("error")
        || lower.contains("failed")
        || lower.contains("panic")
        || lower.contains("exception")
        || lower.contains("traceback")
        || lower.contains("warning:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_passing_cargo_test_output() {
        let mut raw = String::from("running 50 tests\n");
        for i in 0..49 {
            raw.push_str(&format!("test module::case_{i} ... ok\n"));
        }
        raw.push_str("test module::case_fail ... FAILED\n\nfailures:\n---- module::case_fail stdout ----\nthread 'module::case_fail' panicked at src/lib.rs:10:5:\nassertion `left == right` failed\n\ntest result: FAILED. 49 passed; 1 failed; 0 ignored\n");

        let res = compress_output(&raw, FilterOptions::default());
        assert_eq!(res.mode_used, FilterMode::Test);
        assert!(res.content.contains("49 passing tests collapsed"));
        assert!(res.content.contains("case_fail"));
        assert!(res.content.contains("panicked at src/lib.rs:10:5"));
        assert!(res.delivered_tokens < res.raw_tokens / 2);
    }

    #[test]
    fn compresses_huge_json_array() {
        let items: Vec<serde_json::Value> = (0..50)
            .map(|i| serde_json::json!({"id": i, "name": format!("item_{i}")}))
            .collect();
        let raw = serde_json::to_string_pretty(&items).unwrap();
        let res = compress_output(
            &raw,
            FilterOptions {
                mode: FilterMode::Auto,
                max_lines: 40,
                max_chars: 300,
            },
        );
        assert_eq!(res.mode_used, FilterMode::Json);
        assert!(res.content.contains("+45 more items"));
        assert!(res.delivered_tokens < res.raw_tokens);
    }
}
