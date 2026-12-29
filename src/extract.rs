//! capture 变量提取 + assert 条件表达式解析与求值。
//! 条件语法：`== != > >= < <= ! && || ( )`，优先级 `!` > 比较 > `&&` > `||`。

use crate::config::{yaml_key_to_string, yaml_to_json};
use crate::expr::{self, EvalContext};
use crate::model::Value;
use anyhow::{anyhow, Result};
use serde_yaml::Value as Yaml;

/// 把 capture map 解析成有序的 `(变量名, 表达式)` 列表。
/// 由调用方逐项求值并即时写入 vars，这样后面的 capture 能引用前面提取到的变量。
pub fn capture_entries(capture: &Yaml) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let m = match capture {
        Yaml::Null => return Ok(out),
        Yaml::Mapping(m) => m,
        _ => return Err(anyhow!("capture must be a map")),
    };
    for (k, v) in m {
        let key = yaml_key_to_string(k)?;
        let expr_text = match v {
            Yaml::String(s) => s.clone(),
            Yaml::Sequence(_) | Yaml::Mapping(_) => {
                return Err(anyhow!("capture.{} must be a string expression", key))
            }
            other => expr::to_text(&yaml_to_json(other)?),
        };
        out.push((key, expr_text));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone)]
enum Node {
    Value(String),
    Not(Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Cmp(CmpOp, Box<Node>, Box<Node>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Operand(String),
    Not,
    And,
    Or,
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    LParen,
    RParen,
}

/// 把条件表达式切成 token。引号内、`$(...)` 内的运算符不切分。
fn lex(s: &str) -> Result<Vec<Tok>> {
    let bytes = s.as_bytes();
    let mut toks = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let flush = |buf: &mut String, toks: &mut Vec<Tok>| {
        let t = buf.trim();
        if !t.is_empty() {
            toks.push(Tok::Operand(t.to_string()));
            buf.clear();
        }
    };

    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            flush(&mut buf, &mut toks);
            i += 1;
            continue;
        }
        // 引号字面量：整体读入
        if c == b'"' || c == b'\'' {
            let quote = c;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && quote == b'"' {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            if i > bytes.len() || bytes[i - 1] != quote {
                return Err(anyhow!("Unclosed quote in condition: {}", s));
            }
            buf.push_str(&s[start..i]);
            continue;
        }
        // 公式：整体读入（含后续 .path）
        if c == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            let start = i;
            let close = find_close(s, i)?;
            i = close + 1;
            // 继续吞掉紧贴的 .path / [idx]
            while i < bytes.len() && (bytes[i] == b'.' || bytes[i] == b'[') {
                if bytes[i] == b'[' {
                    while i < bytes.len() && bytes[i] != b']' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                } else {
                    i += 1;
                    while i < bytes.len()
                        && bytes[i] != b'.'
                        && bytes[i] != b'['
                        && bytes[i] != b'>'
                        && bytes[i] != b'<'
                        && bytes[i] != b'!'
                        && bytes[i] != b'&'
                        && bytes[i] != b'|'
                        && !bytes[i].is_ascii_whitespace()
                    {
                        i += 1;
                    }
                }
            }
            buf.push_str(&s[start..i]);
            continue;
        }
        // 双字符运算符
        if i + 1 < bytes.len() {
            let pair = &s[i..i + 2];
            let tok = match pair {
                "&&" => Some(Tok::And),
                "||" => Some(Tok::Or),
                "==" => Some(Tok::Eq),
                "!=" => Some(Tok::Ne),
                ">=" => Some(Tok::Ge),
                "<=" => Some(Tok::Le),
                _ => None,
            };
            if let Some(t) = tok {
                flush(&mut buf, &mut toks);
                toks.push(t);
                i += 2;
                continue;
            }
        }
        // 单字符运算符 / 括号
        let single = match c {
            b'!' => Some(Tok::Not),
            b'>' => Some(Tok::Gt),
            b'<' => Some(Tok::Lt),
            b'(' => Some(Tok::LParen),
            b')' => Some(Tok::RParen),
            _ => None,
        };
        if let Some(t) = single {
            flush(&mut buf, &mut toks);
            toks.push(t);
            i += 1;
            continue;
        }
        buf.push(c as char);
        i += 1;
    }
    flush(&mut buf, &mut toks);
    Ok(toks)
}

/// 找到 `$(` 起始处匹配的右括号。
fn find_close(s: &str, open_idx: usize) -> Result<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1i32;
    let mut i = open_idx + 2;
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
    Err(anyhow!("Missing closing parenthesis in formula in condition: {}", s))
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    source: &'a str,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_or(&mut self) -> Result<Node> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Tok::Or)) {
            self.next();
            let right = self.parse_and()?;
            left = Node::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Node> {
        let mut left = self.parse_cmp()?;
        while matches!(self.peek(), Some(Tok::And)) {
            self.next();
            let right = self.parse_cmp()?;
            left = Node::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<Node> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Eq) => CmpOp::Eq,
                Some(Tok::Ne) => CmpOp::Ne,
                Some(Tok::Gt) => CmpOp::Gt,
                Some(Tok::Ge) => CmpOp::Ge,
                Some(Tok::Lt) => CmpOp::Lt,
                Some(Tok::Le) => CmpOp::Le,
                _ => break,
            };
            self.next();
            let right = self.parse_unary()?;
            left = Node::Cmp(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Node> {
        if matches!(self.peek(), Some(Tok::Not)) {
            self.next();
            return Ok(Node::Not(Box::new(self.parse_unary()?)));
        }
        if matches!(self.peek(), Some(Tok::LParen)) {
            self.next();
            let node = self.parse_or()?;
            if !matches!(self.peek(), Some(Tok::RParen)) {
                return Err(anyhow!("Missing closing parenthesis in condition: {}", self.source));
            }
            self.next();
            return Ok(node);
        }
        match self.next() {
            Some(Tok::Operand(s)) => Ok(Node::Value(s)),
            Some(t) => Err(anyhow!("In condition {}, unexpected token {:?}", self.source, t)),
            None => Err(anyhow!("Unexpected end of condition: {}", self.source)),
        }
    }
}

#[derive(Debug)]
struct EvalResult {
    ok: bool,
    actual: Option<Value>,
}

fn eval_node(node: &Node, ctx: &EvalContext) -> Result<EvalResult> {
    match node {
        Node::Value(text) => {
            let v = expr::eval_expr(text, ctx, 0)?;
            Ok(EvalResult { ok: expr::truthy(&v), actual: Some(v) })
        }
        Node::Not(inner) => {
            let r = eval_node(inner, ctx)?;
            Ok(EvalResult { ok: !r.ok, actual: r.actual })
        }
        Node::And(a, b) => {
            let la = eval_node(a, ctx)?;
            if !la.ok {
                return Ok(la);
            }
            eval_node(b, ctx)
        }
        Node::Or(a, b) => {
            let la = eval_node(a, ctx)?;
            if la.ok {
                return Ok(EvalResult { ok: true, actual: la.actual });
            }
            eval_node(b, ctx)
        }
        Node::Cmp(op, a, b) => {
            let lv = eval_node(a, ctx)?.actual.unwrap_or(Value::Null);
            let rv = eval_node(b, ctx)?.actual.unwrap_or(Value::Null);
            let ok = compare(*op, &lv, &rv);
            Ok(EvalResult { ok, actual: Some(lv) })
        }
    }
}

fn compare(op: CmpOp, l: &Value, r: &Value) -> bool {
    match op {
        CmpOp::Eq | CmpOp::Ne => {
            let eq = if let (Some(ln), Some(rn)) = (l.as_f64(), r.as_f64()) {
                (ln - rn).abs() < f64::EPSILON
            } else {
                expr::to_compare_string(l) == expr::to_compare_string(r)
            };
            if op == CmpOp::Eq { eq } else { !eq }
        }
        CmpOp::Gt | CmpOp::Ge | CmpOp::Lt | CmpOp::Le => {
            let ord = if let (Some(ln), Some(rn)) = (l.as_f64(), r.as_f64()) {
                ln.partial_cmp(&rn)
            } else {
                let ls = expr::to_compare_string(l);
                let rs = expr::to_compare_string(r);
                Some(ls.cmp(&rs))
            };
            match (op, ord) {
                (CmpOp::Gt, Some(o)) => o.is_gt(),
                (CmpOp::Ge, Some(o)) => o.is_ge() || o.is_eq(),
                (CmpOp::Lt, Some(o)) => o.is_lt(),
                (CmpOp::Le, Some(o)) => o.is_le() || o.is_eq(),
                _ => false,
            }
        }
    }
}

/// 求值一组断言。返回失败的项 `(原始表达式, 实际值描述)`。
pub fn run_asserts(lines: &[String], ctx: &EvalContext) -> Result<Vec<(String, String)>> {
    let mut failures = Vec::new();
    for line in lines {
        let toks = lex(line)?;
        if toks.is_empty() {
            continue;
        }
        let mut parser = Parser { toks: &toks, pos: 0, source: line };
        let node = parser.parse_or()?;
        if parser.pos != toks.len() {
            return Err(anyhow!("Trailing tokens in condition: {}", line));
        }
        let result = eval_node(&node, ctx)?;
        if !result.ok {
            let actual = match &result.actual {
                Some(v) => match v {
                    Value::String(s) if s.is_empty() => "<empty>".to_string(),
                    _ => expr::to_compare_string(v),
                },
                None => "<none>".to_string(),
            };
            failures.push((line.clone(), actual));
        }
    }
    Ok(failures)
}

/// 把 assert YAML 转成字符串列表；未配置时返回默认 `status == 200`。
pub fn assert_lines(spec_assert: Option<&Yaml>) -> Result<Vec<String>> {
    match spec_assert {
        None | Some(Yaml::Null) => Ok(vec!["status == 200".to_string()]),
        Some(Yaml::Sequence(seq)) => {
            let mut out = Vec::new();
            for (i, item) in seq.iter().enumerate() {
                match item {
                    Yaml::String(s) => out.push(s.clone()),
                    _ => return Err(anyhow!("assert[{}] must be a string (wrap in single quotes)", i)),
                }
            }
            Ok(out)
        }
        Some(_) => Err(anyhow!("assert must be a list of condition expressions")),
    }
}

/// 仅供单元测试/调试：解析一个条件表达式。
#[allow(dead_code)]
pub fn parse_condition(line: &str) -> Result<String> {
    let toks = lex(line)?;
    let mut parser = Parser { toks: &toks, pos: 0, source: line };
    let node = parser.parse_or()?;
    if parser.pos != toks.len() {
        return Err(anyhow!("Trailing tokens in condition: {}", line));
    }
    Ok(format!("{:?}", node))
}
