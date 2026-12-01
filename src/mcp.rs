use crate::cache::ReadOptions;
use crate::error::Result;
use crate::filter::{FilterMode, FilterOptions};
use crate::TokenLyraEngine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "tokenlyra-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i64,
    message: String,
}

/// Runs the local stdio MCP server loop until EOF.
pub fn serve_stdio(engine: &mut TokenLyraEngine) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = JsonRpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32700,
                        message: format!("Parse error: {e}"),
                    }),
                };
                write_json_line(&mut out, &err_resp)?;
                continue;
            }
        };

        let Some(id) = req.id else {
            continue;
        };

        let resp = handle_request(engine, id, &req.method, &req.params);
        write_json_line(&mut out, &resp)?;
    }

    Ok(())
}

fn write_json_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Dispatches a single JSON-RPC request; public for unit/integration testing.
pub fn handle_json_line(engine: &mut TokenLyraEngine, raw_line: &str) -> Option<String> {
    let req: JsonRpcRequest = serde_json::from_str(raw_line).ok()?;
    let id = req.id?;
    let resp = handle_request(engine, id, &req.method, &req.params);
    serde_json::to_string(&resp).ok()
}

fn handle_request(
    engine: &mut TokenLyraEngine,
    id: Value,
    method: &str,
    params: &Value,
) -> JsonRpcResponse {
    match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(PROTOCOL_VERSION);
            ok_resp(
                id,
                json!({
                    "protocolVersion": client_ver,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "version": SERVER_VERSION
                    }
                }),
            )
        }
        "ping" => ok_resp(id, json!({})),
        "tools/list" => ok_resp(id, json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(engine, name, &args) {
                Ok(text) => ok_resp(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }),
                ),
                Err(err) => ok_resp(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": err.to_string() }],
                        "isError": true
                    }),
                ),
            }
        }
        _ => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code: -32601,
                message: format!("Method not found: {method}"),
            }),
        },
    }
}

fn ok_resp(id: Value, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(result),
        error: None,
    }
}

fn call_tool(engine: &mut TokenLyraEngine, name: &str, args: &Value) -> Result<String> {
    match name {
        "lyra_read" => {
            let path = req_str(args, "path")?;
            let opts = ReadOptions {
                start_line: opt_usize(args, "start_line"),
                end_line: opt_usize(args, "end_line"),
                max_lines: opt_usize(args, "max_lines").unwrap_or(250),
                query: opt_str(args, "query"),
                force: opt_bool(args, "force").unwrap_or(false),
            };
            Ok(engine.read_file(&path, opts)?.content)
        }
        "lyra_skeleton" => {
            let path = req_str(args, "path")?;
            let max_lines = opt_usize(args, "max_lines").unwrap_or(200);
            Ok(engine.skeleton(&path, max_lines)?.content)
        }
        "lyra_symbol" => {
            let symbol = req_str(args, "symbol")?;
            let path = opt_str(args, "path");
            let exact = opt_bool(args, "exact").unwrap_or(false);
            engine.find_symbol(path.as_deref(), &symbol, exact)
        }
        "lyra_refs" => {
            let symbol = req_str(args, "symbol")?;
            let path = opt_str(args, "path");
            let max_results = opt_usize(args, "max_results").unwrap_or(30);
            Ok(engine
                .find_refs(&symbol, path.as_deref(), max_results)?
                .content)
        }
        "lyra_grep" => {
            let pattern = req_str(args, "pattern")?;
            let path = opt_str(args, "path");
            let case_insensitive = opt_bool(args, "case_insensitive").unwrap_or(false);
            let max_matches = opt_usize(args, "max_matches").unwrap_or(40);
            Ok(engine
                .grep(&pattern, path.as_deref(), case_insensitive, max_matches)?
                .content)
        }
        "lyra_map" => {
            let path = opt_str(args, "path");
            let mode = opt_str(args, "mode").unwrap_or_else(|| "map".to_string());
            if mode == "tree" {
                let max_depth = opt_usize(args, "max_depth").unwrap_or(4);
                let max_entries = opt_usize(args, "max_entries").unwrap_or(150);
                Ok(engine
                    .dir_tree(path.as_deref(), max_depth, max_entries)?
                    .content)
            } else {
                let max_tokens = opt_usize(args, "max_tokens").unwrap_or(1000);
                Ok(engine.repo_map(path.as_deref(), max_tokens)?.content)
            }
        }
        "lyra_filter" => {
            let text = req_str(args, "text")?;
            let opts = FilterOptions {
                mode: FilterMode::from_str_opt(opt_str(args, "mode").as_deref()),
                max_lines: opt_usize(args, "max_lines").unwrap_or(80),
                max_chars: opt_usize(args, "max_chars").unwrap_or(6000),
            };
            Ok(engine.filter_text(&text, opts).content)
        }
        "lyra_run" => {
            let command = req_str(args, "command")?;
            let timeout_secs = opt_usize(args, "timeout_secs").unwrap_or(60) as u64;
            let opts = FilterOptions {
                mode: FilterMode::from_str_opt(opt_str(args, "mode").as_deref()),
                max_lines: opt_usize(args, "max_lines").unwrap_or(80),
                max_chars: opt_usize(args, "max_chars").unwrap_or(6000),
            };
            Ok(engine.run_command(&command, timeout_secs, opts)?.content)
        }
        "lyra_stats" => {
            if opt_bool(args, "reset").unwrap_or(false) {
                engine.reset_stats();
                Ok("TokenLyra stats and L1/L2 cache reset.".to_string())
            } else {
                Ok(engine.format_stats())
            }
        }
        other => Err(crate::error::LyraError::InvalidInput(format!(
            "Unknown tool: {other}"
        ))),
    }
}

fn req_str(args: &Value, key: &str) -> Result<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| crate::error::LyraError::InvalidInput(format!("missing string '{key}'")))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn opt_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(|v| v.as_u64()).map(|n| n as usize)
}

fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| v.as_bool())
}

/// Concise tool schemas designed to minimize system-prompt token overhead.
fn tool_definitions() -> Value {
    json!([
        {
            "name": "lyra_read",
            "description": "Cached file reader with line slicing, lockfile query shield, unchanged marker, and auto-diff.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "max_lines": { "type": "integer", "minimum": 1 },
                    "query": { "type": "string" },
                    "force": { "type": "boolean" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "lyra_skeleton",
            "description": "Extract signatures, types, and structure without function bodies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "max_lines": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"]
            }
        },
        {
            "name": "lyra_symbol",
            "description": "Find and extract a function, struct, or class by name (in a file, or globally if path omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "path": { "type": "string" },
                    "exact": { "type": "boolean" }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "lyra_refs",
            "description": "Find callers, imports, and usages of a symbol before refactoring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "path": { "type": "string" },
                    "max_results": { "type": "integer", "minimum": 1 }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "lyra_grep",
            "description": "Regex search grouped by file, respecting .gitignore.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "case_insensitive": { "type": "boolean" },
                    "max_matches": { "type": "integer", "minimum": 1 }
                },
                "required": ["pattern"]
            }
        },
        {
            "name": "lyra_map",
            "description": "Centrality-ranked symbol map or compact directory tree.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "mode": { "type": "string", "enum": ["map", "tree"] },
                    "max_tokens": { "type": "integer", "minimum": 100 },
                    "max_depth": { "type": "integer", "minimum": 1 }
                }
            }
        },
        {
            "name": "lyra_filter",
            "description": "Compress verbose build logs, test output, or large JSON.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "mode": { "type": "string", "enum": ["auto", "test", "build", "json", "errors_only", "tail"] },
                    "max_lines": { "type": "integer", "minimum": 6 },
                    "max_chars": { "type": "integer", "minimum": 200 }
                },
                "required": ["text"]
            }
        },
        {
            "name": "lyra_run",
            "description": "Run shell command and return compressed stdout/stderr.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "mode": { "type": "string", "enum": ["auto", "test", "build", "json", "errors_only", "tail"] },
                    "timeout_secs": { "type": "integer", "minimum": 1 },
                    "max_lines": { "type": "integer", "minimum": 6 }
                },
                "required": ["command"]
            }
        },
        {
            "name": "lyra_stats",
            "description": "Report or reset TokenLyra token savings and cache.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reset": { "type": "boolean" }
                }
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_initialize_and_tools_list() {
        let mut engine = TokenLyraEngine::new(std::env::current_dir().unwrap(), false);
        let init_req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#;
        let init_resp = handle_json_line(&mut engine, init_req).unwrap();
        assert!(init_resp.contains("tokenlyra-mcp"));

        let list_req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let list_resp = handle_json_line(&mut engine, list_req).unwrap();
        assert!(list_resp.contains("lyra_read"));
        assert!(list_resp.contains("lyra_refs"));
        assert!(list_resp.contains("lyra_stats"));
    }
}
