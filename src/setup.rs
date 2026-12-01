use crate::cache::SmartReader;
use crate::error::Result;
use crate::tokenizer::SavingsTracker;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const RULES_START: &str = "<!-- tokenlyra-rules:start -->";
const RULES_END: &str = "<!-- tokenlyra-rules:end -->";

const RULE_FILES: &[&str] = &["AGENTS.md", "CLAUDE.md", ".cursorrules", ".windsurfrules"];

const TOKENLYRA_RULES_BLOCK: &str = r#"<!-- tokenlyra-rules:start -->
## TokenLyra Token-Saving Rules
Prefer TokenLyra MCP tools to minimize context and token consumption:
- `lyra_map` to explore architecture before opening files.
- `lyra_skeleton` to inspect signatures/types and `lyra_symbol` (or `lyra_refs`) to read only target definitions/usages.
- `lyra_read` with `start_line`/`end_line` (or `query` on lockfiles) and rely on its cache & diff on re-reads.
- `lyra_grep` for regex search and `lyra_run` / `lyra_filter` to compress test or build logs.
<!-- tokenlyra-rules:end -->"#;

const TOKENLYRA_SKILL_MD: &str = r#"---
name: tokenlyra
description: >-
  Slash command controller for TokenLyra local MCP token optimizer.
  Use immediately when the user types /tokenlyra, /tokenlyra status, /tokenlyra stats,
  /tokenlyra on, /tokenlyra off, /tokenlyra clean, /tokenlyra reset-stats, or /tokenlyra bench.
---

# TokenLyra Controller

Run the matching CLI command and display its concise result:
- `/tokenlyra status`: `tokenlyra-mcp status`
- `/tokenlyra stats`: `tokenlyra-mcp stats`
- `/tokenlyra on`: `tokenlyra-mcp on`
- `/tokenlyra off`: `tokenlyra-mcp off`
- `/tokenlyra clean`: `tokenlyra-mcp clean`
- `/tokenlyra reset-stats`: `tokenlyra-mcp stats --reset`
- `/tokenlyra bench`: `tokenlyra-mcp bench .`
- No argument or `help`: list `/tokenlyra status`, `/tokenlyra stats`, `/tokenlyra on`, `/tokenlyra off`, `/tokenlyra clean`, `/tokenlyra bench`.
"#;

#[derive(Debug, Clone)]
pub struct IdeTarget {
    pub name: &'static str,
    pub config_path: PathBuf,
    pub present_on_machine: bool,
}

/// Returns the user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Returns `~/.tokenlyra`.
pub fn lyra_data_dir() -> Option<PathBuf> {
    home_dir().map(|h| h.join(".tokenlyra"))
}

pub fn default_stats_path() -> Option<PathBuf> {
    lyra_data_dir().map(|d| d.join("stats.json"))
}

pub fn default_cache_dir() -> Option<PathBuf> {
    lyra_data_dir().map(|d| d.join("cache"))
}

/// Resolves the command string to register in IDE `mcp_config.json`.
pub fn preferred_command_path() -> String {
    if let Some(home) = home_dir() {
        let bin_name = if cfg!(windows) {
            "tokenlyra-mcp.exe"
        } else {
            "tokenlyra-mcp"
        };
        let cargo_bin = home.join(".cargo").join("bin").join(bin_name);
        if cargo_bin.exists() {
            return cargo_bin.to_string_lossy().into_owned();
        }
    }
    env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "tokenlyra-mcp".to_string())
}

/// Lists supported AI IDEs and their MCP config paths.
pub fn detect_ide_targets() -> Vec<IdeTarget> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };

    let mut targets = vec![
        IdeTarget {
            name: "Antigravity",
            config_path: home.join(".gemini").join("config").join("mcp_config.json"),
            present_on_machine: home.join(".gemini").exists(),
        },
        IdeTarget {
            name: "Cursor",
            config_path: home.join(".cursor").join("mcp.json"),
            present_on_machine: home.join(".cursor").exists(),
        },
        IdeTarget {
            name: "Windsurf",
            config_path: home
                .join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
            present_on_machine: home.join(".codeium").join("windsurf").exists(),
        },
        IdeTarget {
            name: "Claude Code",
            config_path: home.join(".claude.json"),
            present_on_machine: home.join(".claude.json").exists(),
        },
    ];

    if let Some(claude_cfg) = claude_desktop_config_path(&home) {
        let exists = claude_cfg.parent().map(|p| p.exists()).unwrap_or(false);
        targets.push(IdeTarget {
            name: "Claude Desktop",
            config_path: claude_cfg,
            present_on_machine: exists,
        });
    }

    targets
}

fn claude_desktop_config_path(home: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("Claude").join("claude_desktop_config.json"))
    } else if cfg!(target_os = "macos") {
        Some(
            home.join("Library")
                .join("Application Support")
                .join("Claude")
                .join("claude_desktop_config.json"),
        )
    } else {
        Some(
            home.join(".config")
                .join("Claude")
                .join("claude_desktop_config.json"),
        )
    }
}

/// Registers `tokenlyra` into all detected IDEs and installs the `/tokenlyra` slash command skill.
pub fn install_all(all_ides: bool) -> Result<Vec<String>> {
    let cmd = preferred_command_path();
    let mut actions = Vec::new();

    for target in detect_ide_targets() {
        if all_ides || target.present_on_machine || target.name == "Antigravity" {
            upsert_mcp_entry(&target.config_path, &cmd)?;
            actions.push(format!(
                "[OK] {} -> {}",
                target.name,
                target.config_path.display()
            ));
        }
    }

    if let Some(home) = home_dir() {
        let skill_path = home
            .join(".gemini")
            .join("config")
            .join("skills")
            .join("tokenlyra")
            .join("SKILL.md");
        if let Some(parent) = skill_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&skill_path, TOKENLYRA_SKILL_MD)?;
        actions.push(format!("[OK] /tokenlyra skill -> {}", skill_path.display()));
    }

    Ok(actions)
}

/// Removes `tokenlyra` from IDE configs, slash skill, and `~/.tokenlyra` data directory.
pub fn uninstall_all() -> Result<Vec<String>> {
    let mut actions = Vec::new();
    for target in detect_ide_targets() {
        if target.config_path.exists() && remove_mcp_entry(&target.config_path)? {
            actions.push(format!(
                "[REMOVED] {} -> {}",
                target.name,
                target.config_path.display()
            ));
        }
    }

    if let Some(home) = home_dir() {
        let skill_dir = home
            .join(".gemini")
            .join("config")
            .join("skills")
            .join("tokenlyra");
        if skill_dir.exists() {
            fs::remove_dir_all(&skill_dir)?;
            actions.push(format!("[REMOVED] {}", skill_dir.display()));
        }
    }

    if let Some(data) = lyra_data_dir() {
        if data.exists() {
            fs::remove_dir_all(&data)?;
            actions.push(format!("[REMOVED] {}", data.display()));
        }
    }

    Ok(actions)
}

/// Activates TokenLyra steering rules in `dir`.
///
/// Updates all existing rule files (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `.windsurfrules`),
/// or creates `AGENTS.md` if none exist. Pass `all_files = true` to create all 4.
pub fn activate_project_rules(dir: &Path, all_files: bool) -> Result<Vec<PathBuf>> {
    let mut targets: Vec<PathBuf> = Vec::new();
    for name in RULE_FILES {
        let p = dir.join(name);
        if all_files || p.exists() {
            targets.push(p);
        }
    }
    if targets.is_empty() {
        targets.push(dir.join("AGENTS.md"));
    }

    for path in &targets {
        upsert_rule_file(path)?;
    }
    Ok(targets)
}

/// Removes TokenLyra steering rules from `dir` without deleting unrelated user rules.
pub fn deactivate_project_rules(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut touched = Vec::new();
    for name in RULE_FILES {
        let p = dir.join(name);
        if p.exists() && strip_rule_file(&p)? {
            touched.push(p);
        }
    }
    Ok(touched)
}

/// Formats a concise operational status report for `cwd`.
pub fn format_status(cwd: &Path) -> String {
    let mut out = format!(
        "TokenLyra v{}\nBinary: {}\n",
        env!("CARGO_PKG_VERSION"),
        preferred_command_path()
    );

    let tracker = default_stats_path()
        .map(SavingsTracker::with_persistence)
        .unwrap_or_default();
    out.push_str(&format!("{}\n", tracker.format_compact()));

    if let Some(cache_dir) = default_cache_dir() {
        let reader = SmartReader::with_disk_cache(cache_dir);
        let (count, bytes) = reader.disk_cache_usage();
        out.push_str(&format!(
            "L2 Cache: {count} files ({:.1} KB)\n",
            bytes as f64 / 1024.0
        ));
    }

    let active_rules: Vec<&str> = RULE_FILES
        .iter()
        .copied()
        .filter(|name| {
            fs::read_to_string(cwd.join(name))
                .map(|c| c.contains(RULES_START))
                .unwrap_or(false)
        })
        .collect();
    if active_rules.is_empty() {
        out.push_str("Project rules (.): OFF (run `tokenlyra-mcp on` to enable)\n");
    } else {
        out.push_str(&format!(
            "Project rules (.): ON ({})\n",
            active_rules.join(", ")
        ));
    }

    out.push_str("IDE MCP Configs:\n");
    for target in detect_ide_targets() {
        if !target.present_on_machine && !target.config_path.exists() {
            continue;
        }
        let enabled = is_mcp_enabled(&target.config_path);
        let state = if enabled { "ON " } else { "OFF" };
        out.push_str(&format!(
            "  [{state}] {} ({})\n",
            target.name,
            target.config_path.display()
        ));
    }

    out.trim_end().to_string()
}

pub fn upsert_mcp_entry(config_path: &Path, command: &str) -> Result<()> {
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut root: Value = if config_path.exists() {
        let raw = fs::read_to_string(config_path)?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&raw)?
        }
    } else {
        json!({})
    };

    let obj = root.as_object_mut().ok_or_else(|| {
        crate::error::LyraError::InvalidInput("MCP config root is not a JSON object".into())
    })?;

    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            crate::error::LyraError::InvalidInput("mcpServers is not a JSON object".into())
        })?;

    servers.insert(
        "tokenlyra".to_string(),
        json!({
            "command": command,
            "args": []
        }),
    );

    let pretty = serde_json::to_string_pretty(&root)?;
    fs::write(config_path, format!("{pretty}\n"))?;
    Ok(())
}

pub fn remove_mcp_entry(config_path: &Path) -> Result<bool> {
    if !config_path.exists() {
        return Ok(false);
    }
    let raw = fs::read_to_string(config_path)?;
    let Ok(mut root) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    let removed = root
        .get_mut("mcpServers")
        .and_then(|v| v.as_object_mut())
        .and_then(|map| map.remove("tokenlyra"))
        .is_some();

    if removed {
        let pretty = serde_json::to_string_pretty(&root)?;
        fs::write(config_path, format!("{pretty}\n"))?;
    }
    Ok(removed)
}

fn is_mcp_enabled(config_path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(config_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    val.get("mcpServers")
        .and_then(|s| s.get("tokenlyra"))
        .is_some()
}

fn upsert_rule_file(path: &Path) -> Result<()> {
    let existing = if path.exists() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };

    let updated = if let (Some(s), Some(e)) = (existing.find(RULES_START), existing.find(RULES_END))
    {
        let end_idx = e + RULES_END.len();
        format!(
            "{}{}{}",
            &existing[..s],
            TOKENLYRA_RULES_BLOCK,
            &existing[end_idx..]
        )
    } else if existing.trim().is_empty() {
        format!("{TOKENLYRA_RULES_BLOCK}\n")
    } else {
        format!("{}\n\n{TOKENLYRA_RULES_BLOCK}\n", existing.trim_end())
    };

    fs::write(path, updated)?;
    Ok(())
}

fn strip_rule_file(path: &Path) -> Result<bool> {
    let existing = fs::read_to_string(path)?;
    let Some(s) = existing.find(RULES_START) else {
        return Ok(false);
    };
    let Some(e) = existing.find(RULES_END) else {
        return Ok(false);
    };
    let end_idx = e + RULES_END.len();
    let remaining = format!("{}{}", existing[..s].trim_end(), &existing[end_idx..]);
    let cleaned = remaining.trim();
    if cleaned.is_empty() {
        fs::remove_file(path)?;
    } else {
        fs::write(path, format!("{cleaned}\n"))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("tokenlyra_setup_{tag}_{nanos}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn upserts_and_removes_mcp_preserving_existing_servers() {
        let dir = temp_dir("mcp");
        let cfg = dir.join("mcp_config.json");
        fs::write(
            &cfg,
            r#"{"mcpServers":{"other":{"command":"foo","args":[]}}}"#,
        )
        .unwrap();

        upsert_mcp_entry(&cfg, "tokenlyra-mcp").unwrap();
        assert!(is_mcp_enabled(&cfg));
        let txt = fs::read_to_string(&cfg).unwrap();
        assert!(txt.contains("other"));
        assert!(txt.contains("tokenlyra"));

        assert!(remove_mcp_entry(&cfg).unwrap());
        assert!(!is_mcp_enabled(&cfg));
        assert!(fs::read_to_string(&cfg).unwrap().contains("other"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn activate_and_deactivate_rules_preserves_custom_text() {
        let dir = temp_dir("rules");
        let agents = dir.join("AGENTS.md");
        fs::write(&agents, "# User Custom Rule\nDo X.\n").unwrap();

        activate_project_rules(&dir, false).unwrap();
        let on_txt = fs::read_to_string(&agents).unwrap();
        assert!(on_txt.contains("# User Custom Rule"));
        assert!(on_txt.contains(RULES_START));

        deactivate_project_rules(&dir).unwrap();
        let off_txt = fs::read_to_string(&agents).unwrap();
        assert!(off_txt.contains("# User Custom Rule"));
        assert!(!off_txt.contains(RULES_START));

        let _ = fs::remove_dir_all(&dir);
    }
}
