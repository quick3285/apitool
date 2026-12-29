//! 交互式 shell：rustyline 驱动，命令导航 + Tab 补全 + 历史。

use crate::config::{self, Conf};
use crate::executor::Runner;
use crate::output::{LogLevel, Output};
use anyhow::{anyhow, Result};
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{Context as RlContext, Editor, Helper};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const COMMANDS: &[&str] = &[
    "ls", "cd", "back", "pwd", "run", "show", "curl", "env", "help", "exit", "quit",
];

#[derive(Helper)]
struct ShellHelper {
    /// 当前工作目录（虚拟路径，相对项目根的元素栈）
    cwd: Rc<RefCell<Vec<String>>>,
    root: PathBuf,
}

impl Completer for ShellHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &RlContext<'_>,
    ) -> Result<(usize, Vec<Pair>), ReadlineError> {
        let before = &line[..pos];
        let parts: Vec<&str> = before.split_whitespace().collect();
        let mut pairs = Vec::new();

        if parts.is_empty() || (parts.len() == 1 && !before.ends_with(char::is_whitespace)) {
            // 补全命令名
            let prefix = parts.first().copied().unwrap_or("");
            for cmd in COMMANDS {
                if cmd.starts_with(prefix) {
                    pairs.push(Pair {
                        display: (*cmd).to_string(),
                        replacement: (*cmd).to_string(),
                    });
                }
            }
            // 也补全当前目录下的目录 / API 名（直接执行），支持多级路径
            push_entries(&self.root, &self.cwd.borrow(), prefix, &mut pairs, false);
            return Ok((0, pairs));
        }

        let cmd = parts[0];
        if matches!(cmd, "run" | "show" | "curl" | "cd") {
            let prefix = parts.get(1).copied().unwrap_or("");
            push_entries(&self.root, &self.cwd.borrow(), prefix, &mut pairs, cmd == "cd");
            let start = before.rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
            return Ok((start, pairs));
        }
        Ok((pos, pairs))
    }
}

/// 把可能带多级、`..`、`.`、前导 `/` 的路径解析为项目内的实际目录，不越出项目根。
fn resolve_dir(root: &Path, cwd: &[String], path: &str) -> PathBuf {
    let mut current = if path.starts_with('/') {
        root.to_path_buf()
    } else {
        cwd.iter().fold(root.to_path_buf(), |p, s| p.join(s))
    };
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if current != root {
                    current.pop();
                }
            }
            s => current.push(s),
        }
    }
    current
}

/// 按路径逐级补全：base 部分解析成实际目录，只列出该目录下的条目。
fn push_entries(
    root: &Path,
    cwd: &[String],
    prefix: &str,
    pairs: &mut Vec<Pair>,
    dirs_only: bool,
) {
    let (base, frag) = match prefix.rfind('/') {
        Some(i) => (&prefix[..=i], &prefix[i + 1..]),
        None => ("", prefix),
    };
    let dir = if base.is_empty() {
        cwd.iter().fold(root.to_path_buf(), |p, s| p.join(s))
    } else {
        resolve_dir(root, cwd, base)
    };
    let (dirs, apis) = match config::list_entries(&dir) {
        Ok(v) => v,
        Err(_) => return,
    };
    for d in dirs {
        if d.starts_with(frag) {
            pairs.push(Pair {
                display: format!("{}/", d),
                replacement: format!("{}{}/", base, d),
            });
        }
    }
    if !dirs_only {
        for a in apis {
            if a.starts_with(frag) {
                pairs.push(Pair {
                    display: a.clone(),
                    replacement: format!("{}{}", base, a),
                });
            }
        }
    }
    if "..".starts_with(frag) {
        pairs.push(Pair {
            display: "..".into(),
            replacement: format!("{}..", base),
        });
    }
}

impl Hinter for ShellHelper {
    type Hint = String;
    fn hint(&self, _line: &str, _pos: usize, _ctx: &RlContext<'_>) -> Option<String> {
        None
    }
}

impl Highlighter for ShellHelper {}
impl Validator for ShellHelper {}

pub struct Shell {
    root: PathBuf,
    env_name: String,
    cwd: Rc<RefCell<Vec<String>>>,
    runner: Runner,
}

impl Shell {
    pub fn new(root: PathBuf, env_name: String, conf: Conf, env: std::collections::HashMap<String, String>, level: LogLevel) -> Result<Self> {
        let out = Output::new(level);
        let runner = Runner::new(conf, env, out)?;
        Ok(Shell {
            root,
            env_name,
            cwd: Rc::new(RefCell::new(Vec::new())),
            runner,
        })
    }

    fn prompt(&self) -> String {
        let project = self
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let path = self.cwd.borrow().join("/");
        let env = if self.env_name.is_empty() {
            "no-env".to_string()
        } else {
            self.env_name.clone()
        };
        format!("{}[{}] /{} $ ", project, env, path)
    }

    fn current_dir(&self) -> PathBuf {
        self.cwd.borrow().iter().fold(self.root.clone(), |p, s| p.join(s))
    }

    /// 解析 API 名，支持多级路径、.. 与前导 /（相对于项目根）。
    fn resolve_api(&self, name: &str) -> Option<PathBuf> {
        let (parent, file) = match name.rfind('/') {
            Some(i) => (&name[..i], &name[i + 1..]),
            None => ("", name),
        };
        let base = if parent.is_empty() {
            self.current_dir()
        } else {
            resolve_dir(&self.root, &self.cwd.borrow(), parent)
        };
        config::resolve_api_path(&base, file)
    }

    pub fn run(&mut self) -> Result<()> {
        let helper = ShellHelper {
            cwd: self.cwd.clone(),
            root: self.root.clone(),
        };
        let mut rl = Editor::new()?;
        rl.set_helper(Some(helper));

        println!("Type help for commands, exit to quit.");
        loop {
            let prompt = self.prompt();
            match rl.readline(&prompt) {
                Ok(line) => {
                    let trimmed = line.trim().to_string();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let _ = rl.add_history_entry(&trimmed);
                    let quit = self.dispatch(&trimmed);
                    self.runner.out.flush();
                    if quit {
                        break;
                    }
                }
                Err(ReadlineError::Interrupted) => {
                    println!("^C");
                    continue;
                }
                Err(ReadlineError::Eof) => break,
                Err(e) => return Err(anyhow!("Failed to read input: {}", e)),
            }
        }
        Ok(())
    }

    /// 返回 true 表示退出 shell。
    fn dispatch(&mut self, line: &str) -> bool {
        let mut parts = line.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next();
        let result: Result<()> = (|| {
            match cmd {
                "exit" | "quit" => return Ok(()),
                "help" => print_help(),
                "pwd" => println!("/{}", self.cwd.borrow().join("/")),
                "ls" => {
                    let (dirs, apis) = config::list_entries(&self.current_dir())?;
                    for d in dirs {
                        println!("{}/", d);
                    }
                    for a in apis {
                        println!("{}", a);
                    }
                }
                "cd" => {
                    let target = arg.ok_or_else(|| anyhow!("cd requires a directory argument"))?;
                    self.change_dir(target)?;
                }
                "back" => {
                    self.cwd.borrow_mut().pop();
                }
                "env" => {
                    let mut keys: Vec<_> = self.runner.env.iter().collect();
                    keys.sort_by(|a, b| a.0.cmp(b.0));
                    for (k, v) in keys {
                        println!("{}={}", k, v);
                    }
                }
                "run" | "show" | "curl" => {
                    let name = arg.ok_or_else(|| anyhow!("{} requires an API argument", cmd))?;
                    let path = self.resolve_api(name)
                        .ok_or_else(|| anyhow!("API not found: {}", name))?;
                    match cmd {
                        "run" => {
                            match self.runner.execute_api(&path) {
                                Ok(_) => {}
                                Err(e) => self.runner.out.fail_error(&format!("{}", e)),
                            }
                        }
                        "show" => {
                            print!("{}", self.runner.show(&path)?);
                        }
                        "curl" => {
                            println!("{}", self.runner.curl(&path)?);
                        }
                        _ => unreachable!(),
                    }
                }
                other => {
                    // 直接输入文件名等价于 run（若解析得到 API）
                    if let Some(path) = self.resolve_api(other) {
                        match self.runner.execute_api(&path) {
                            Ok(_) => {}
                            Err(e) => self.runner.out.fail_error(&format!("{}", e)),
                        }
                    } else {
                        println!("Unknown command: {} (type help for help)", other);
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.runner.out.fail_error(&format!("{}", e));
        }
        matches!(cmd, "exit" | "quit")
    }

    fn change_dir(&self, target: &str) -> Result<()> {
        let dest = resolve_dir(&self.root, &self.cwd.borrow(), target);
        if !dest.is_dir() {
            return Err(anyhow!("Directory not found: {}", target));
        }
        let rel = dest
            .strip_prefix(&self.root)
            .map_err(|_| anyhow!("Directory is outside project: {}", target))?;
        let segments: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        *self.cwd.borrow_mut() = segments;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/demo")
    }

    #[test]
    fn resolve_dir_handles_nested_and_absolute() {
        let root = demo_root();
        let cwd = vec!["user".to_string()];
        assert_eq!(resolve_dir(&root, &cwd, ".."), root);
        assert_eq!(resolve_dir(&root, &cwd, "../auth"), root.join("auth"));
        assert_eq!(resolve_dir(&root, &[], "/auth"), root.join("auth"));
        assert_eq!(resolve_dir(&root, &[], "user/../auth"), root.join("auth"));
    }

    #[test]
    fn completion_nested_paths() {
        let root = demo_root();
        let mut pairs = Vec::new();
        push_entries(&root, &[], "auth/", &mut pairs, false);
        assert!(pairs.iter().any(|p| p.replacement == "auth/login"));

        pairs.clear();
        push_entries(&root, &[], "a", &mut pairs, true);
        assert!(pairs.iter().any(|p| p.replacement == "auth/"));
        assert!(!pairs.iter().any(|p| p.replacement == "auth/login"));

        pairs.clear();
        push_entries(&root, &["user".into()], "../", &mut pairs, false);
        assert!(pairs.iter().any(|p| p.replacement == "../auth/"));
        assert!(pairs.iter().any(|p| p.replacement == "../health"));
    }

    #[test]
    fn shell_resolve_api_supports_nested_paths() {
        let root = demo_root();
        let shell = Shell::new(
            root.clone(),
            "dev".into(),
            Conf::load(&root).unwrap(),
            std::collections::HashMap::new(),
            LogLevel::Quiet,
        )
        .unwrap();
        assert!(shell.resolve_api("auth/login").is_some());
        *shell.cwd.borrow_mut() = vec!["auth".into()];
        assert!(shell.resolve_api("login").is_some());
        assert!(shell.resolve_api("../health").is_some());
        assert!(shell.resolve_api("/user/list").is_some());
    }
}

fn print_help() {
    println!("Commands:");
    println!("  ls                    List current directory");
    println!("  cd <dir> / back       Enter subdirectory / go up (multi-level, .. and / supported)");
    println!("  pwd                   Show current virtual path");
    println!("  run <api>             Run an API (multi-level path, or type the API name directly)");
    println!("  show <api>            Print expanded request YAML (no send)");
    println!("  curl <api>            Print a copyable curl command (no send)");
    println!("  env                   Show environment variables (unmasked)");
    println!("  help                  Show help");
    println!("  exit / quit           Exit");
}
