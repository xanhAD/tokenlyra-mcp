use std::env;
use std::path::PathBuf;
use std::process;
use tokenlyra_mcp::cache::SmartReader;
use tokenlyra_mcp::mcp::serve_stdio;
use tokenlyra_mcp::setup::{
    activate_project_rules, deactivate_project_rules, default_cache_dir, default_stats_path,
    format_status, install_all, uninstall_all,
};
use tokenlyra_mcp::tokenizer::SavingsTracker;
use tokenlyra_mcp::TokenLyraEngine;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some(first) = args.first().map(|s| s.as_str()) {
        match first {
            "--version" | "-V" | "version" => {
                println!("tokenlyra-mcp {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" | "help" => {
                print_help();
                return;
            }
            "setup" | "install" => {
                let all_ides = args.iter().any(|a| a == "--all");
                match install_all(all_ides) {
                    Ok(lines) => {
                        for line in lines {
                            println!("{line}");
                        }
                        println!("Done! Restart or reload MCP servers in your IDE.");
                    }
                    Err(e) => exit_err("Setup error", e),
                }
                return;
            }
            "uninstall" => {
                match uninstall_all() {
                    Ok(lines) => {
                        if lines.is_empty() {
                            println!("Nothing to uninstall.");
                        } else {
                            for line in lines {
                                println!("{line}");
                            }
                        }
                    }
                    Err(e) => exit_err("Uninstall error", e),
                }
                return;
            }
            "on" | "init" => {
                let clean = args.iter().any(|a| a == "--clean");
                let all_files = args.iter().any(|a| a == "--all");
                let dir = first_positional(&args[1..]).unwrap_or_else(|| PathBuf::from("."));
                if clean {
                    run_off(&dir);
                } else {
                    match activate_project_rules(&dir, all_files) {
                        Ok(paths) => {
                            for p in paths {
                                println!("TokenLyra ON -> {}", p.display());
                            }
                        }
                        Err(e) => exit_err("Init error", e),
                    }
                }
                return;
            }
            "off" => {
                let dir = first_positional(&args[1..]).unwrap_or_else(|| PathBuf::from("."));
                run_off(&dir);
                return;
            }
            "status" => {
                let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                println!("{}", format_status(&cwd));
                return;
            }
            "stats" => {
                let reset = args.iter().any(|a| a == "--reset");
                let mut tracker = default_stats_path()
                    .map(SavingsTracker::with_persistence)
                    .unwrap_or_default();
                if reset {
                    tracker.reset();
                    println!("TokenLyra lifetime stats reset.");
                } else {
                    println!("{}", tracker.format_compact());
                }
                return;
            }
            "clean" => {
                let reset_stats = args.iter().any(|a| a == "--stats");
                if let Some(cache_dir) = default_cache_dir() {
                    SmartReader::with_disk_cache(cache_dir).clear();
                    println!("Cleared L2 file cache.");
                }
                if reset_stats {
                    if let Some(stats_path) = default_stats_path() {
                        SavingsTracker::with_persistence(stats_path).reset();
                        println!("Cleared lifetime stats.");
                    }
                }
                return;
            }
            _ => {}
        }
    }

    let mut root: Option<PathBuf> = None;
    let mut allow_external: Option<bool> = None;
    let mut bench_target: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--allow-external" => allow_external = Some(true),
            "--strict-root" => allow_external = Some(false),
            "--root" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --root requires a path argument");
                    process::exit(2);
                }
                root = Some(PathBuf::from(&args[i]));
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

    let eff_allow_external = allow_external.unwrap_or_else(|| root.is_none());
    let workspace =
        root.unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut engine = TokenLyraEngine::new_persistent(workspace, eff_allow_external);

    if let Some(target) = bench_target {
        run_bench(&mut engine, &target);
        return;
    }

    if let Err(err) = serve_stdio(&mut engine) {
        eprintln!("tokenlyra-mcp fatal error: {err}");
        process::exit(1);
    }
}

fn run_off(dir: &std::path::Path) {
    match deactivate_project_rules(dir) {
        Ok(paths) if paths.is_empty() => println!("No TokenLyra rules found in {}", dir.display()),
        Ok(paths) => {
            for p in paths {
                println!("TokenLyra OFF -> {}", p.display());
            }
        }
        Err(e) => exit_err("Deactivate error", e),
    }
}

fn first_positional(args: &[String]) -> Option<PathBuf> {
    args.iter().find(|a| !a.starts_with('-')).map(PathBuf::from)
}

fn exit_err(prefix: &str, err: impl std::fmt::Display) -> ! {
    eprintln!("{prefix}: {err}");
    process::exit(1);
}

fn run_bench(engine: &mut TokenLyraEngine, target: &str) {
    let target_path = engine.root().join(target);
    if target_path.is_file() {
        match engine.skeleton(target, 250) {
            Ok(skel) => {
                let saved = skel.raw_tokens.saturating_sub(skel.delivered_tokens);
                let pct = percent(saved, skel.raw_tokens);
                println!(
                    "Skeleton benchmark for {target}: raw={} tokens -> skeleton={} tokens (-{saved}, {pct:.1}% saved)",
                    skel.raw_tokens, skel.delivered_tokens
                );
            }
            Err(e) => exit_err("Benchmark error", e),
        }
    } else {
        match engine.repo_map(Some(target), 1000) {
            Ok(map) => {
                let saved = map.raw_tokens.saturating_sub(map.delivered_tokens);
                let pct = percent(saved, map.raw_tokens);
                println!(
                    "Repo map benchmark for {target}: raw={} tokens -> map={} tokens (-{saved}, {pct:.1}% saved)",
                    map.raw_tokens, map.delivered_tokens
                );
            }
            Err(e) => exit_err("Benchmark error", e),
        }
    }
}

fn percent(saved: usize, raw: usize) -> f64 {
    if raw == 0 {
        0.0
    } else {
        (saved as f64 / raw as f64) * 100.0
    }
}

fn print_help() {
    println!(
        "tokenlyra-mcp {} - Local-first MCP server for LLM token reduction

USAGE:
  tokenlyra-mcp [OPTIONS]           Start stdio MCP server
  tokenlyra-mcp setup [--all]       Auto-register MCP in detected IDEs + /tokenlyra skill
  tokenlyra-mcp on [PATH] [--all]   Enable TokenLyra rules in a project (alias: init)
  tokenlyra-mcp off [PATH]          Remove TokenLyra rules from a project
  tokenlyra-mcp status              Show IDE config, cache, and savings status
  tokenlyra-mcp stats [--reset]     Show or reset lifetime token savings
  tokenlyra-mcp clean [--stats]     Clear L2 disk cache (and optionally stats)
  tokenlyra-mcp bench [PATH]        Measure token savings on a file or repo
  tokenlyra-mcp uninstall           Remove IDE configs, skill, and ~/.tokenlyra data

OPTIONS:
  --root <PATH>       Workspace root directory (default: current directory)
  --allow-external    Allow reading paths outside the workspace root
  --strict-root       Restrict file access strictly inside --root
  -h, --help          Show this help message
  -V, --version       Show version",
        env!("CARGO_PKG_VERSION")
    );
}
