use std::fmt;
use std::io;

/// Error type returned by TokenLyra operations.
#[derive(Debug)]
pub enum LyraError {
    Io(io::Error),
    InvalidInput(String),
    PathOutsideRoot(String),
    Regex(regex::Error),
    CommandTimeout(u64),
    Json(serde_json::Error),
}

impl fmt::Display for LyraError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LyraError::Io(e) => write!(f, "I/O error: {e}"),
            LyraError::InvalidInput(msg) => write!(f, "Invalid input: {msg}"),
            LyraError::PathOutsideRoot(p) => write!(f, "Path escapes workspace root: {p}"),
            LyraError::Regex(e) => write!(f, "Invalid regex: {e}"),
            LyraError::CommandTimeout(secs) => write!(f, "Command timed out after {secs}s"),
            LyraError::Json(e) => write!(f, "JSON error: {e}"),
        }
    }
}

impl std::error::Error for LyraError {}

impl From<io::Error> for LyraError {
    fn from(err: io::Error) -> Self {
        LyraError::Io(err)
    }
}

impl From<regex::Error> for LyraError {
    fn from(err: regex::Error) -> Self {
        LyraError::Regex(err)
    }
}

impl From<serde_json::Error> for LyraError {
    fn from(err: serde_json::Error) -> Self {
        LyraError::Json(err)
    }
}

pub type Result<T> = std::result::Result<T, LyraError>;
