use std::env;
use std::path::PathBuf;
use std::process;
use tokenlyra_mcp::mcp::serve_stdio;
use tokenlyra_mcp::{init_workspace, TokenLyraEngine};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut root: Option<PathBuf> = None;
    let mut allow_external: Option<bool> = None;
    let mut bench_target: Option<String> = None;
    let mut init_target: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("tokenlyra-mcp {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                print_help();
                return;
            }
            "--allow-external" => {
                allow_external = Some(true);
            }
            "--strict-root" => {
                allow_external = Some(false);
            }
            "--root" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --root requires a path argument");
                    process::exit(2);
                }
                root = Some(PathBuf::from(&args[i]));
            }
            "init" => {
                i += 1;
                init_target = Some(args.get(i).cloned().unwrap_or_else(|| ".".to_string()));
            }
            "bench" => {
                i += 1;
                bench_target = Some(args.get(i).cloned().unwrap_or_else(|| ".".to_string()));
            }
            other => {
                eprintln!("Unknown argument: {other}");
                print_help();
                process::exit(2);
            }
        }
        i += 1;
    }

    if let Some(target) = init_target {
        let dir = PathBuf::from(&target);
        match init_workspace(&dir) {
            Ok(path) => {
                println!("Initialized TokenLyra rules in {}", path.display());
                return;
            }
            Err(e) => {
                eprintln!("Init error: {e}");
                process::exit(1);
            }
        }
    }

    // When --root is omitted (e.g. args: [] in mcp_config.json), allow absolute workspace paths.
    let eff_allow_external = allow_external.unwrap_or_else(|| root.is_none());
    let workspace = root.unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut engine = TokenLyraEngine::new(workspace, eff_allow_external);

    if let Some(target) = bench_target {
        run_bench(&mut engine, &target);
        return;
    }

    if let Err(err) = serve_stdio(&mut engine) {
        eprintln!("tokenlyra-mcp fatal error: {err}");
        process::exit(1);
    }
}

fn run_bench(engine: &mut TokenLyraEngine, target: &str) {
    let target_path = engine.root().join(target);
    if target_path.is_file() {
        match engine.skeleton(target, 250) {
            Ok(skel) => {
                let saved = skel.raw_tokens.saturating_sub(skel.delivered_tokens);
                let pct = if skel.raw_tokens == 0 {
                    0.0
                } else {
                    (saved as f64 / skel.raw_tokens as f64) * 100.0
                };
                println!(
                    "Skeleton benchmark for {target}: raw={} tokens -> skeleton={} tokens (-{saved}, {pct:.1}% saved)",
                    skel.raw_tokens, skel.delivered_tokens
                );
            }
            Err(e) => {
                eprintln!("Benchmark error: {e}");
                process::exit(1);
            }
        }
    } else {
        match engine.repo_map(Some(target), 1000) {
            Ok(map) => {
                let saved = map.raw_tokens.saturating_sub(map.delivered_tokens);
                let pct = if map.raw_tokens == 0 {
                    0.0
                } else {
                    (saved as f64 / map.raw_tokens as f64) * 100.0
                };
                println!(
                    "Repo map benchmark for {target}: raw={} tokens -> map={} tokens (-{saved}, {pct:.1}% saved)",
                    map.raw_tokens, map.delivered_tokens
                );
            }
            Err(e) => {
                eprintln!("Benchmark error: {e}");
                process::exit(1);
            }
        }
    }
}

fn print_help() {
    println!(
        "tokenlyra-mcp {} - Local-first MCP server for LLM token reduction

USAGE:
  tokenlyra-mcp [OPTIONS]
  tokenlyra-mcp init [PATH]
  tokenlyra-mcp bench [PATH]

OPTIONS:
  --root <PATH>       Workspace root directory (default: current directory)
  --allow-external    Allow reading paths outside the workspace root
  --strict-root       Restrict file access strictly inside --root
  -h, --help          Show this help message
  -V, --version       Show version"
        ,
        env!("CARGO_PKG_VERSION")
    );
}
