mod config;
mod executor;
mod expr;
mod extract;
mod model;
mod output;
mod shell;
#[cfg(test)]
mod tests;

use anyhow::{anyhow, Result};
use clap::Parser;
use config::{scan_env_files, Conf};
use output::{LogLevel, Output};
use shell::Shell;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "apitool", version = "0.1.0", about = "A declarative YAML-driven terminal API testing tool")]
struct Cli {
    /// Project directory (required)
    #[arg(value_name = "PROJECT_DIR")]
    project_dir: Option<PathBuf>,

    /// Skip environment selection and use the specified environment
    #[arg(long, value_name = "NAME")]
    env: Option<String>,

    /// Log level: quiet | normal | debug
    #[arg(long, value_name = "LEVEL")]
    loglevel: Option<String>,

    /// Run an API directly (non-interactive)
    #[arg(long, value_name = "API")]
    run: Option<String>,
}

fn main() {
    let code = match real_main() {
        Ok(c) => c,
        Err(e) => {
            let mut out = Output::new(LogLevel::Normal);
            out.fail_error(&format!("{}", e));
            out.flush();
            1
        }
    };
    std::process::exit(code);
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();

    let root = match cli.project_dir {
        Some(p) => p,
        None => return Err(anyhow!("Api path is required")),
    };
    if !root.is_dir() {
        return Err(anyhow!("Api path does not exist or is not a directory: {}", root.display()));
    }
    let root = root.canonicalize()?;

    let conf = Conf::load(&root)?;
    let level = match &cli.loglevel {
        Some(s) => LogLevel::parse(s)
            .ok_or_else(|| anyhow!("Invalid loglevel: {} (choose from quiet/normal/debug)", s))?,
        None => LogLevel::parse(&conf.log_level).unwrap_or(LogLevel::Normal),
    };

    let env_files = scan_env_files(&root)?;
    let (env_name, env_map) = select_environment(&root, &env_files, cli.env.as_deref())?;

    if let Some(api) = &cli.run {
        // 非交互：直接执行一个 API
        let path = config::resolve_api_path(&root, api)
            .ok_or_else(|| anyhow!("API not found: {}", api))?;
        let mut runner = executor::Runner::new(conf, env_map, Output::new(level))?;
        let result = runner.execute_api(&path);
        match result {
            Ok(_) => {}
            Err(e) => runner.out.fail_error(&format!("{}", e)),
        }
        runner.out.flush();
        return Ok(if runner.out.has_failed() { 1 } else { 0 });
    }

    let mut shell = Shell::new(root, env_name, conf, env_map, level)?;
    shell.run()?;
    Ok(0)
}

fn select_environment(
    root: &PathBuf,
    env_files: &[(String, PathBuf)],
    specified: Option<&str>,
) -> Result<(String, std::collections::HashMap<String, String>)> {
    if env_files.is_empty() {
        return Ok((String::new(), std::collections::HashMap::new()));
    }

    let chosen = if let Some(name) = specified {
        let found = env_files.iter().find(|(n, _)| n == name);
        match found {
            Some((n, p)) => (n.clone(), p.clone()),
            None => {
                let names: Vec<&str> = env_files.iter().map(|(n, _)| n.as_str()).collect();
                return Err(anyhow!(
                    "Environment not found: {} (available: {})",
                    name,
                    names.join(", ")
                ));
            }
        }
    } else {
        let use_tty = io::stdin().is_terminal() && io::stdout().is_terminal();
        if !use_tty {
            // 非交互且未指定：默认选第一个（按名称排序）
            env_files[0].clone()
        } else {
            println!("Select environment:");
            for (i, (name, _)) in env_files.iter().enumerate() {
                println!("  {}) {}", i + 1, name);
            }
            loop {
                print!("> ");
                io::stdout().flush()?;
                let mut input = String::new();
                io::stdin().read_line(&mut input)?;
                let input = input.trim();
                if let Ok(idx) = input.parse::<usize>() {
                    if idx >= 1 && idx <= env_files.len() {
                        break env_files[idx - 1].clone();
                    }
                }
                // 也允许直接输入环境名
                if let Some(found) = env_files.iter().find(|(n, _)| n == input) {
                    break found.clone();
                }
                println!("Invalid choice. Enter a number or environment name");
            }
        }
    };

    let _ = root;
    let map = config::load_env_file(&chosen.1)?;
    Ok((chosen.0, map))
}
