use crate::error::{LyraError, Result};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Resolves a requested file or directory path against `root`.
///
/// Rejects paths that resolve outside `root` unless `allow_external` is enabled.
pub fn resolve_path(root: &Path, input: Option<&str>, allow_external: bool) -> Result<PathBuf> {
    let raw = match input {
        Some(s) if !s.trim().is_empty() => PathBuf::from(s.trim()),
        _ => return Ok(root.to_path_buf()),
    };

    let joined = if raw.is_absolute() {
        raw
    } else {
        root.join(raw)
    };

    let normalized = normalize_lexical(&joined);
    if !allow_external {
        let norm_root = normalize_lexical(root);
        let canon_root = fs::canonicalize(&norm_root).unwrap_or(norm_root);
        let canon_target = fs::canonicalize(&normalized).unwrap_or_else(|_| normalized.clone());

        if !canon_target.starts_with(&canon_root) {
            return Err(LyraError::PathOutsideRoot(
                joined.to_string_lossy().into_owned(),
            ));
        }
        return Ok(canon_target);
    }

    Ok(fs::canonicalize(&normalized).unwrap_or(normalized))
}

/// Formats `target` relative to `root` with forward slashes for compact display.
pub fn display_rel_path(root: &Path, target: &Path) -> String {
    let rel = target.strip_prefix(root).unwrap_or(target);
    rel.to_string_lossy().replace('\\', "/")
}

/// Returns true if bytes look like binary content (NUL bytes or high control ratio).
pub fn is_probably_binary(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(8192);
    let sample = &bytes[..sample_len];
    if sample.contains(&0) {
        return true;
    }
    if sample.is_empty() {
        return false;
    }
    let ctrl_count = sample
        .iter()
        .filter(|&&b| b < 0x09 || (b > 0x0D && b < 0x20))
        .count();
    ctrl_count * 20 > sample_len // > 5% non-whitespace control chars
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_detection_works() {
        assert!(!is_probably_binary(b"fn main() { println!(\"hi\"); }\n"));
        assert!(is_probably_binary(b"ELF\x00\x01\x02\x00"));
    }

    #[test]
    fn rejects_traversal_outside_root() {
        let root = std::env::temp_dir();
        let res = resolve_path(&root, Some("../../etc/passwd"), false);
        assert!(res.is_err());
    }
}
