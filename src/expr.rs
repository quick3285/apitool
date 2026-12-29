//! 表达式引擎：`{{ }}` 插值、`$(func, args...)` 公式、变量命名空间、`or` 候选链、路径访问。
//!
//! 两套判定务必分清：
//! - `has_value`：用于 `or` 链与 headers/query 多候选，回答"有没有给值"。null / 缺失 / 空串 / 纯空白算空；
//!   `0` / `false` / `[]` / `{}` 算有值（近似 JS `??`）。
//! - `truthy`：用于 assert 条件，回答"条件成不成立"，与 JS 一致；`0` / `false` 为假，`[]` / `{}` 为真。

use crate::config::{yaml_to_json, Conf};
use crate::model::{StepResponse, Value};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use regex::Regex;
use std::process::{Command, Stdio};
use std::time::Duration;

const MAX_DEPTH: usize = 32;

pub struct EvalContext<'a> {
    pub env: &'a HashMap<String, String>,
    pub vars: &'a HashMap<String, Value>,
    pub conf: &'a Conf,
    pub steps: &'a HashMap<String, StepResponse>,
    pub current: Option<&'a StepResponse>,
    pub debug: bool,
}

/// `or` / 路径缺失时是否有值。
pub fn has_value(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        _ => true,
    }
}

/// assert 条件里的 JS 风格真值判定。
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0 && !f.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// 把任意 Value 转成注入请求时用的文本。
pub fn to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// assert 比较时把值转成可比较的字符串。
pub fn to_compare_string(v: &Value) -> String {
    to_text(v)
}

/// 对一个表达式求值（含 `or` 链与 `+` 拼接）。
pub fn eval_expr(s: &str, ctx: &EvalContext, depth: usize) -> Result<Value> {
    if depth > MAX_DEPTH {
        return Err(anyhow!("Expression too deeply nested or cyclic reference: {}", s));
    }
    let s = s.trim();

    let or_parts = split_top_level_word(s, "or");
    if or_parts.len() > 1 {
        for part in or_parts {
            let v = eval_plus(&part, ctx, depth)?;
            if has_value(&v) {
                return Ok(v);
            }
        }
        if ctx.debug {
            eprintln!("DEBUG: all or candidates are empty: {}", s);
        }
        return Ok(Value::String(String::new()));
    }

    eval_plus(s, ctx, depth)
}

pub fn eval_to_string(s: &str, ctx: &EvalContext, depth: usize) -> Result<String> {
    Ok(to_text(&eval_expr(s, ctx, depth)?))
}

fn eval_plus(s: &str, ctx: &EvalContext, depth: usize) -> Result<Value> {
    let parts = split_top_level_char(s, '+');
    if parts.len() > 1 {
        let mut out = String::new();
        for p in parts {
            out.push_str(&to_text(&eval_atom(&p, ctx, depth)?));
        }
        Ok(Value::String(out))
    } else {
        eval_atom(s, ctx, depth)
    }
}

fn eval_atom(s: &str, ctx: &EvalContext, depth: usize) -> Result<Value> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(Value::String(String::new()));
    }

    // 转义：\$(...) 表示字面量 $(...)
    if s.starts_with("\\$(") {
        return Ok(Value::String(s[1..].to_string()));
    }

    // 公式：$(func, args...)
    if s.starts_with("$(") {
        let close = find_matching_paren(s)?;
        let inner = &s[2..close];
        let after = &s[close + 1..];
        let v = eval_formula(inner, ctx, depth)?;
        return apply_path(v, after);
    }

    // 字符串字面量
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return Ok(Value::String(unescape_string(&s[1..s.len() - 1])));
    }

    resolve_ref(s, ctx, depth)
}

/// 解析一个引用或字面量（含后续路径）。
fn resolve_ref(s: &str, ctx: &EvalContext, depth: usize) -> Result<Value> {
    let s = s.trim();

    if let Some(name) = s.strip_prefix("env.") {
        if name.is_empty() {
            return Ok(Value::Null);
        }
        let raw = match ctx.env.get(name) {
            Some(v) => v.clone(),
            None => return Ok(Value::Null),
        };
        if raw.trim_start().starts_with("$(") {
            return eval_expr(&raw, ctx, depth + 1);
        }
        return Ok(Value::String(raw));
    }

    if let Some(rest) = s.strip_prefix("vars.") {
        let (key, path) = split_path(rest);
        let base = match ctx.vars.get(key) {
            Some(v) => v.clone(),
            None => return Ok(Value::Null),
        };
        let v = apply_path(base, path)?;
        if let Value::String(ref strv) = v {
            if strv.trim_start().starts_with("$(") {
                return eval_expr(strv, ctx, depth + 1);
            }
        }
        return Ok(v);
    }

    if let Some(path_str) = s.strip_prefix("conf.") {
        let segments: Vec<&str> = split_path(path_str).0.split('.').filter(|x| !x.is_empty()).collect();
        if segments.is_empty() {
            return Ok(Value::Null);
        }
        let yaml = match ctx.conf.get_path(&segments) {
            Some(v) => v,
            None => return Ok(Value::Null),
        };
        let json = yaml_to_json(yaml)?;
        if let Value::String(strv) = json {
            let expanded = interpolate(&strv, ctx, depth)?;
            if expanded.trim_start().starts_with("$(") {
                return eval_expr(&expanded, ctx, depth + 1);
            }
            return Ok(Value::String(expanded));
        }
        return Ok(json);
    }

    if let Some(rest) = s.strip_prefix("steps.") {
        let (alias, field_path) = split_path(rest);
        let step = match ctx.steps.get(alias) {
            Some(v) => v,
            None => return Ok(Value::Null),
        };
        return response_field(step, field_path);
    }

    if s == "body" || s == "status" || s == "time" {
        let step = match ctx.current {
            Some(v) => v,
            None => return Ok(Value::Null),
        };
        return response_field(step, s);
    }

    if let Some(name) = s.strip_prefix("header.") {
        let step = match ctx.current {
            Some(v) => v,
            None => return Ok(Value::Null),
        };
        return Ok(step
            .header(name)
            .map(|v| Value::String(v.to_string()))
            .unwrap_or(Value::Null));
    }

    // 字面量兜底
    if s == "null" {
        return Ok(Value::Null);
    }
    if s == "true" {
        return Ok(Value::Bool(true));
    }
    if s == "false" {
        return Ok(Value::Bool(false));
    }
    if let Ok(n) = s.parse::<i64>() {
        return Ok(Value::Number(serde_json::Number::from(n)));
    }
    if let Ok(f) = s.parse::<f64>() {
        if let Some(n) = serde_json::Number::from_f64(f) {
            return Ok(Value::Number(n));
        }
    }
    Ok(Value::String(s.to_string()))
}

fn response_field(step: &StepResponse, field: &str) -> Result<Value> {
    let field = field.trim_start_matches('.');
    let (name, rest) = split_path(field);
    let v = match name {
        "body" => Value::String(step.body.clone()),
        "status" => serde_json::json!(step.status),
        "time" => serde_json::json!(step.time_ms),
        "header" => {
            let hname = rest.trim_start_matches('.');
            step.header(hname)
                .map(|v| Value::String(v.to_string()))
                .unwrap_or(Value::Null)
        }
        _ => return Ok(Value::Null),
    };
    // field 已消费，只有 header 场景用到 rest；其余场景 rest 若非空说明路径写错，返回 Null
    if name != "header" && !rest.is_empty() {
        return Ok(Value::Null);
    }
    Ok(v)
}

/// 拆出第一段和剩余部分。剩余部分保留前导 '.' 或 '['，供 apply_path 使用。
fn split_path(s: &str) -> (&str, &str) {
    if let Some(i) = s.find(|c| c == '.' || c == '[') {
        (&s[..i], &s[i..])
    } else {
        (s, "")
    }
}

/// 对 Value 应用 `.key` / `[idx]` 路径。
pub fn apply_path(v: Value, path: &str) -> Result<Value> {
    let path = path.trim();
    if path.is_empty() {
        return Ok(v);
    }
    let mut cur = v;
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'.' && bytes[i] != b'[' {
                    i += 1;
                }
                let key = &path[start..i];
                cur = match cur {
                    Value::Object(mut m) => m.remove(key).unwrap_or(Value::Null),
                    _ => Value::Null,
                };
            }
            b'[' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                let raw = path[start..i].trim();
                if i < bytes.len() {
                    i += 1; // 跳过 ']'
                }
                // 支持 ["key"] 与 [key] 与 [数字]
                let key = raw.trim_matches('"').trim_matches('\'');
                cur = match cur {
                    Value::Array(a) => match key.parse::<usize>() {
                        Ok(idx) => a.get(idx).cloned().unwrap_or(Value::Null),
                        Err(_) => Value::Null,
                    },
                    Value::Object(mut m) => m.remove(key).unwrap_or(Value::Null),
                    _ => Value::Null,
                };
            }
            _ => {
                i += 1;
            }
        }
    }
    Ok(cur)
}

/// 处理 `{{ ... }}` 插值，返回文本。
pub fn interpolate(template: &str, ctx: &EvalContext, depth: usize) -> Result<String> {
    let mut out = String::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let start = i + 2;
            let mut j = start;
            let mut found = None;
            while j + 1 < bytes.len() {
                if bytes[j] == b'}' && bytes[j + 1] == b'}' {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            let end = match found {
                Some(e) => e,
                None => return Err(anyhow!("Unclosed interpolation (missing }}): {}", template)),
            };
            let expr = &template[start..end];
            let v = eval_expr(expr, ctx, depth)?;
            out.push_str(&to_text(&v));
            i = end + 2;
        } else {
            // 逐字符（按 UTF-8 边界）拷贝
            let ch = template[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Ok(out)
}

/// 顶层按单词分割（如 `or`），忽略引号 / 括号 / 方括号内部。要求两侧是边界。
pub fn split_top_level_word(s: &str, word: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let w = word.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = Some(c),
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            _ => {}
        }
        if paren == 0 && bracket == 0 && i + w.len() <= bytes.len() && &bytes[i..i + w.len()] == w {
            let before_ok = i == start || is_boundary(bytes[i - 1]);
            let after_idx = i + w.len();
            let after_ok = after_idx >= bytes.len() || is_boundary(bytes[after_idx]);
            if before_ok && after_ok {
                out.push(s[start..i].trim().to_string());
                i = after_idx;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    out.push(s[start..].trim().to_string());
    out
}

fn is_boundary(c: u8) -> bool {
    c.is_ascii_whitespace() || c == b',' || c == b')' || c == b'(' || c == b'[' || c == b']'
}

/// 顶层按单字符分割（如 `+`），忽略引号 / 括号内部。
fn split_top_level_char(s: &str, ch: char) -> Vec<String> {
    let bytes = s.as_bytes();
    let target = ch as u8;
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = Some(c),
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            _ => {}
        }
        if c == target && paren == 0 && bracket == 0 {
            out.push(s[start..i].trim().to_string());
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }
    out.push(s[start..].trim().to_string());
    out
}

/// 顶层按逗号分割（公式参数）。
fn split_args(s: &str) -> Vec<String> {
    split_top_level_char(s, ',')
}

/// 找到 `$(` 之后第一个匹配的右括号位置（考虑嵌套与引号）。s 以 `$(` 开头。
fn find_matching_paren(s: &str) -> Result<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1i32;
    let mut i = 2;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = Some(c),
            b'$' if i + 1 < bytes.len() && bytes[i + 1] == b'(' => {
                depth += 1;
                i += 2;
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    Err(anyhow!("Missing closing parenthesis in formula: {}", s))
}

fn eval_formula(inner: &str, ctx: &EvalContext, depth: usize) -> Result<Value> {
    let args = split_args(inner);
    if args.is_empty() {
        return Err(anyhow!("Empty formula $()"));
    }
    let func = args[0].trim();
    let params = &args[1..];
    match func {
        "json" => {
            let text = param_text(params, 0, "json", ctx, depth)?;
            Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
        }
        "form" => {
            let text = param_text(params, 0, "form", ctx, depth)?;
            let mut obj = serde_json::Map::new();
            for pair in text.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (k, v) = match pair.split_once('=') {
                    Some((k, v)) => (k, v),
                    None => (pair, ""),
                };
                obj.insert(form_decode(k), Value::String(form_decode(v)));
            }
            Ok(Value::Object(obj))
        }
        "regex" => {
            let text = param_text(params, 0, "regex", ctx, depth)?;
            let pattern = param_text(params, 1, "regex", ctx, depth)?;
            let re = Regex::new(&pattern)
                .map_err(|e| anyhow!("Invalid regex pattern: {} ({})", pattern, e))?;
            Ok(match re.captures(&text) {
                None => Value::Null,
                Some(caps) => {
                    let picked = if caps.len() > 1 {
                        caps.get(1)
                    } else {
                        caps.get(0)
                    };
                    picked.map(|m| Value::String(m.as_str().to_string())).unwrap_or(Value::Null)
                }
            })
        }
        "shell" => {
            let cmd = param_text(params, 0, "shell", ctx, depth)?;
            run_shell(&cmd, ctx)
        }
        _ => Err(anyhow!("Unknown formula function: {} (v1 supports json/form/regex/shell)", func)),
    }
}

fn param_text(params: &[String], idx: usize, func: &str, ctx: &EvalContext, depth: usize) -> Result<String> {
    if idx >= params.len() {
        return Err(anyhow!("Formula $({}) missing argument #{}", func, idx + 1));
    }
    eval_to_string(&params[idx], ctx, depth + 1)
}

fn run_shell(cmd: &str, ctx: &EvalContext) -> Result<Value> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(&ctx.conf.root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("Failed to start shell command: {} ({})", cmd, e))?;

    let deadline = Duration::from_secs(5);
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|e| anyhow!("Failed to read shell output: {}", e))?;
                if !status.success() {
                    let err = String::from_utf8_lossy(&output.stderr);
                    return Err(anyhow!(
                        "Shell command failed (exit code {}): {} - {}",
                        status.code().unwrap_or(-1),
                        cmd,
                        err.trim()
                    ));
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                return Ok(Value::String(stdout.trim_end_matches(['\n', '\r']).to_string()));
            }
            Ok(None) => {
                if start.elapsed() > deadline {
                    let _ = child.kill();
                    return Err(anyhow!("Shell command timed out (5s): {}", cmd));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(anyhow!("Failed to wait for shell command: {} ({})", cmd, e)),
        }
    }
}

fn unescape_string(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn form_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push(a * 16 + b);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// 递归展开 YAML 值里的所有字符串（用于 body.json / body.form）。
pub fn expand_yaml(v: &serde_yaml::Value, ctx: &EvalContext, depth: usize) -> Result<Value> {
    Ok(match v {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => Value::Bool(*b),
        serde_yaml::Value::Number(n) => yaml_to_json(&serde_yaml::Value::Number(n.clone()))?,
        serde_yaml::Value::String(s) => Value::String(interpolate(s, ctx, depth)?),
        serde_yaml::Value::Sequence(seq) => {
            let mut arr = Vec::with_capacity(seq.len());
            for item in seq {
                arr.push(expand_yaml(item, ctx, depth)?);
            }
            Value::Array(arr)
        }
        serde_yaml::Value::Mapping(m) => {
            let mut obj = serde_json::Map::new();
            for (k, val) in m {
                let key = crate::config::yaml_key_to_string(k)?;
                obj.insert(key, expand_yaml(val, ctx, depth)?);
            }
            Value::Object(obj)
        }
        serde_yaml::Value::Tagged(t) => expand_yaml(&t.value, ctx, depth)?,
    })
}
