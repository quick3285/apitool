//! 分级彩色输出：quiet / normal / debug。

use owo_colors::OwoColorize;
use std::io::{self, IsTerminal, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Quiet = 0,
    Normal = 1,
    Debug = 2,
}

impl LogLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "quiet" => Some(LogLevel::Quiet),
            "normal" => Some(LogLevel::Normal),
            "debug" => Some(LogLevel::Debug),
            _ => None,
        }
    }
}

pub struct Output {
    pub level: LogLevel,
    pub color: bool,
    failed: bool,
}

impl Output {
    pub fn new(level: LogLevel) -> Self {
        let color = io::stdout().is_terminal() && std::env::var("NO_COLOR").is_err();
        Output {
            level,
            color,
            failed: false,
        }
    }

    pub fn has_failed(&self) -> bool {
        self.failed
    }

    #[allow(dead_code)] // 预留：非交互模式等场景显式标记失败
    pub fn mark_failed(&mut self) {
        self.failed = true;
    }

    fn tag<'a>(&self, s: &'a str, kind: TagKind) -> String {
        if !self.color {
            return s.to_string();
        }
        match kind {
            TagKind::Fail => format!("{}", s.red().bold()),
            TagKind::Warn => format!("{}", s.yellow().bold()),
            TagKind::Debug => format!("{}", s.bright_black()),
        }
    }

    /// 展示前置调用过程（DEBUG）
    pub fn debug(&self, msg: &str) {
        if self.level >= LogLevel::Debug {
            println!("{} {}", self.tag("DEBUG", TagKind::Debug), msg);
        }
    }

    #[allow(dead_code)] // 预留：设计文档 §10.2 中 WARN 场景暂未启用
    pub fn warn(&self, msg: &str) {
        if self.level >= LogLevel::Normal {
            println!("{} {}", self.tag("WARN", TagKind::Warn), msg);
        }
    }

    /// 单条断言失败：quiet 下结果已内联在请求行，不再单列明细；其余级别始终输出。
    pub fn fail_line(&mut self, expr: &str, actual: &str) {
        self.failed = true;
        if self.level == LogLevel::Quiet {
            return;
        }
        println!(
            "{}: {}   actual = {}",
            self.tag("FAIL", TagKind::Fail),
            expr,
            actual
        );
    }

    /// 执行错误（所有级别都输出）
    pub fn fail_error(&mut self, msg: &str) {
        self.failed = true;
        eprintln!("{} {}", self.tag("FAIL", TagKind::Fail), msg);
    }

    pub fn flush(&self) {
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
    }
}

/// 浅色：仅用于段标题（含 `response.time`）。关闭颜色时原样返回。
fn light(text: &str, color: bool) -> String {
    if !color {
        text.to_string()
    } else {
        format!("{}", text.bright_black())
    }
}

/// 橘色：请求行。
fn orange(text: &str, color: bool) -> String {
    if !color {
        text.to_string()
    } else {
        format!("{}", text.truecolor(255, 165, 0))
    }
}

/// 白色：列表标记 `-` 与请求/响应的内容，请求与响应保持一致。
fn white(text: &str, color: bool) -> String {
    if !color {
        text.to_string()
    } else {
        format!("{}", text.white())
    }
}

/// 统一列表段：标题浅色，每条 `- 内容` 整行白色。请求与响应共用同一格式。
fn format_section(title: &str, items: &[String], color: bool) -> String {
    let mut out = String::new();
    out.push_str(&light(&format!("{}:", title), color));
    out.push('\n');
    for item in items {
        out.push_str(&white(&format!(" - {}", item), color));
        out.push('\n');
    }
    out
}

/// 请求行：橘色。normal/debug 请求段的第一行。
fn format_request_line(method: &str, url: &str, color: bool) -> String {
    format!("{}\n", orange(&format!("{} {}", method, url), color))
}

/// quiet 结果行：`METHOD url` 橘色，结果 PASS 绿 / FAIL 红，同一行展示。
pub fn format_quiet_result(method: &str, url: &str, passed: bool, color: bool) -> String {
    let result = if passed { "PASS" } else { "FAIL" };
    let result_colored = if !color {
        result.to_string()
    } else if passed {
        format!("{}", result.green())
    } else {
        format!("{}", result.red().bold())
    };
    format!(
        "{} {}\n",
        orange(&format!("{} {}", method, url), color),
        result_colored
    )
}

/// 请求段：请求行(橘) + 标题(浅) + `- 请求参数`(白)。与响应段同一格式。
pub fn format_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    color: bool,
) -> String {
    let mut out = format_request_line(method, url, color);
    let header_items: Vec<String> = headers
        .iter()
        .map(|(k, v)| format!("{}: {}", k, v))
        .collect();
    out.push_str(&format_section(
        &format!("headers({})", headers.len()),
        &header_items,
        color,
    ));
    if let Some(body) = body {
        // 字面块（|）会带尾部换行，去掉它，保证请求段固定以单个 \n 结尾。
        let body = body.trim_end_matches('\n');
        if !body.is_empty() {
            out.push_str(&format_section(
                &format!("body({})", body.len()),
                &[body.to_string()],
                color,
            ));
        }
    }
    out
}

/// 响应段：标题(浅) + `- 内容`(白)，与请求段共用 format_section。
pub fn format_response(headers: &[(String, String)], body: &str, color: bool) -> String {
    let header_items: Vec<String> = headers
        .iter()
        .map(|(k, v)| format!("{}: {}", k, v))
        .collect();
    let mut out = format_section(
        &format!("response.headers({})", headers.len()),
        &header_items,
        color,
    );
    let body = body.trim_end_matches('\n');
    out.push_str(&format_section(
        &format!("response.body({})", body.len()),
        &[body.to_string()],
        color,
    ));
    out
}

/// capture 段：标题(浅) + `- 内容`(白)，与请求/响应同一格式。
pub fn format_capture(captures: &[(String, String)], color: bool) -> String {
    if captures.is_empty() {
        return String::new();
    }
    let items: Vec<String> = captures
        .iter()
        .map(|(k, v)| format!("{}: {}", k, v))
        .collect();
    format_section(&format!("response.capture({})", captures.len()), &items, color)
}

/// response.time 标题着色（浅色），供 executor 在 debug 级别输出。
pub fn format_time(ms: u128, color: bool) -> String {
    light(&format!("response.time: {}ms", ms), color)
}

enum TagKind {
    Fail,
    #[allow(dead_code)] // 预留
    Warn,
    Debug,
}
