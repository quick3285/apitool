//! 执行层：`RequestExecutor` trait + `HttpExecutor`，pre 依赖链、变量注入、capture / assert 串联。

use crate::config::{self, ApiSpec, Conf};
use crate::expr::{self, EvalContext};
use crate::extract;
use crate::model::{BodyKind, Request, StepResponse, Value};
use crate::output::Output;
use anyhow::{anyhow, Context, Result};
use serde_yaml::Value as Yaml;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use url::Url;

/// 协议无关的响应快照（第 13 节扩展点：capture / assert 只依赖它）。
#[derive(Clone, Debug)]
pub struct RawResponse {
    pub status: u64,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub time_ms: u128,
}

/// 请求执行器抽象。HTTP 是第一版唯一实现。
pub trait RequestExecutor {
    fn execute(&self, req: &Request) -> Result<RawResponse>;
}

pub struct HttpExecutor {
    client: reqwest::blocking::Client,
}

impl HttpExecutor {
    pub fn new() -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .context("Failed to create HTTP client")?;
        Ok(HttpExecutor { client })
    }
}

impl RequestExecutor for HttpExecutor {
    fn execute(&self, req: &Request) -> Result<RawResponse> {
        let method = reqwest::Method::from_bytes(req.method.to_ascii_uppercase().as_bytes())
            .map_err(|_| anyhow!("Invalid HTTP method: {}", req.method))?;
        let url = Url::parse(&req.url).map_err(|e| anyhow!("Invalid request URL: {} ({})", req.url, e))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(anyhow!("Request URL must start with http:// or https://: {}", req.url));
        }
        if url.host_str().is_none() {
            return Err(anyhow!("Request URL missing host: {}", req.url));
        }

        let mut builder = self
            .client
            .request(method.clone(), url)
            .timeout(std::time::Duration::from_millis(req.timeout_ms));

        // 先按 body 类型补默认 Content-Type（显式 header 优先，稍后覆盖）
        if let Some((_, kind)) = &req.body {
            let ct = kind.content_type();
            if !ct.is_empty()
                && !req
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                builder = builder.header("Content-Type", ct);
            }
        }
        for (k, v) in &req.headers {
            builder = builder.header(k, v);
        }
        if let Some((body, _)) = &req.body {
            builder = builder.body(body.clone());
        }

        let start = Instant::now();
        let resp = builder.send().map_err(|e| anyhow!("Failed to send request: {}", e))?;
        let time_ms = start.elapsed().as_millis();
        let status = resp.status().as_u16() as u64;
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let body = resp.text().map_err(|e| anyhow!("Failed to read response body: {}", e))?;
        Ok(RawResponse {
            status,
            headers,
            body,
            time_ms,
        })
    }
}

/// 一次 run 执行的共享状态。vars 贯穿整条执行链，steps 每次 API 调用各自独立。
pub struct Runner {
    pub conf: Conf,
    pub env: HashMap<String, String>,
    pub vars: HashMap<String, Value>,
    pub out: Output,
    pub http: HttpExecutor,
    stack: Vec<PathBuf>,
}

/// 单个 API 的执行结果。passed=false 表示断言失败（响应仍保留供 pre 判断）。
pub struct ApiOutcome {
    pub response: StepResponse,
    pub passed: bool,
}

impl Runner {
    pub fn new(conf: Conf, env: HashMap<String, String>, out: Output) -> Result<Self> {
        Ok(Runner {
            conf,
            env,
            vars: HashMap::new(),
            out,
            http: HttpExecutor::new()?,
            stack: Vec::new(),
        })
    }

    fn make_ctx<'a>(
        &'a self,
        steps: &'a HashMap<String, StepResponse>,
        current: Option<&'a StepResponse>,
    ) -> EvalContext<'a> {
        EvalContext {
            env: &self.env,
            vars: &self.vars,
            conf: &self.conf,
            steps,
            current,
            debug: self.out.level >= crate::output::LogLevel::Debug,
        }
    }

    /// 执行一个 API（含 pre 链、capture、assert）。
    pub fn execute_api(&mut self, path: &Path) -> Result<ApiOutcome> {
        let canonical = path
            .canonicalize()
            .unwrap_or_else(|_| path.to_path_buf());
        if self.stack.contains(&canonical) {
            let chain: Vec<String> = self
                .stack
                .iter()
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                .collect();
            return Err(anyhow!(
                "Circular dependency detected: {} -> {}",
                chain.join(" -> "),
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        self.stack.push(canonical);
        let result = self.execute_api_inner(path);
        self.stack.pop();
        result
    }

    fn execute_api_inner(&mut self, path: &Path) -> Result<ApiOutcome> {
        let spec = ApiSpec::load(path)?;
        let base_dir = path.parent().unwrap_or(Path::new("."));

        // 1) 执行 pre 链：按声明顺序，每次都真实发请求，as 绑定到本次响应
        let mut steps: HashMap<String, StepResponse> = HashMap::new();
        if let Some(pre) = &spec.pre {
            for item in pre {
                let call_path = config::resolve_api_path(base_dir, &item.call).ok_or_else(|| {
                    anyhow!(
                        "Pre call {} not found: {} (relative to {})",
                        item.call,
                        item.call,
                        base_dir.display()
                    )
                })?;
                self.out.debug(&format!(
                    "pre {} as {} → {}",
                    item.call,
                    item.r#as,
                    call_path.display()
                ));
                let outcome = self.execute_api(&call_path)?;
                if !outcome.passed {
                    return Err(anyhow!("Pre call {} failed (assertion failed)", item.call));
                }
                steps.insert(item.r#as.clone(), outcome.response);
            }
        }

        // 2) 构建请求（此时 steps 已就绪）
        let req = self.build_request(&spec, &steps)?;

        // 请求一发起就先打印完整请求段并刷新，不等响应；quiet 延后到断言结束，只打印一行结果。
        if self.out.level >= crate::output::LogLevel::Normal {
            print!("{}", crate::output::format_request(
                &req.method,
                &req.url,
                &req.headers,
                req.body.as_ref().map(|(text, _)| text.as_str()),
                self.out.color,
            ));
            self.out.flush();
        }

        // 3) 发送（run 才发送；show / curl 由独立方法处理）
        let raw = self.http.execute(&req)?;

        let mut response = StepResponse {
            alias: String::new(),
            status: raw.status,
            headers: raw.headers,
            body: raw.body,
            time_ms: raw.time_ms,
        };

        // 4) capture：逐项求值、即时写入 vars
        let entries = extract::capture_entries(spec.capture.as_ref().unwrap_or(&Yaml::Null))?;
        let mut captured: Vec<(String, Value)> = Vec::new();
        for (key, expr_text) in entries {
            let value = {
                let ctx = self.make_ctx(&steps, Some(&response));
                expr::eval_expr(&expr_text, &ctx, 0)?
            };
            self.vars.insert(key.clone(), value.clone());
            captured.push((key, value));
        }
        response.alias = "<current>".into();

        // 5) assert
        let lines = extract::assert_lines(spec.assert.as_ref())?;
        let failures = {
            let ctx = self.make_ctx(&steps, Some(&response));
            extract::run_asserts(&lines, &ctx)?
        };
        // 响应回来后单独打印耗时与响应段（成功与失败一致），quiet 级别下抑制。
        if self.out.level >= crate::output::LogLevel::Normal {
            println!(); // 请求段与响应段之间的空行
            // response.time 与 response.capture 都仅在 debug 显示；time 在 response.headers 前。
            if self.out.level >= crate::output::LogLevel::Debug {
                println!("{}", crate::output::format_time(response.time_ms, self.out.color));
            }
            print!("{}", crate::output::format_response(
                &response.headers,
                &response.body,
                self.out.color,
            ));
            if self.out.level >= crate::output::LogLevel::Debug {
                let captures: Vec<(String, String)> = captured
                    .iter()
                    .map(|(k, v)| (k.clone(), expr::to_compare_string(v)))
                    .collect();
                print!("{}", crate::output::format_capture(&captures, self.out.color));
            }
            self.out.flush();
        }
        // quiet：成功/失败都只输出一行，结果内联在 URL 后，整行白色；明细行由 fail_line 抑制。
        if self.out.level == crate::output::LogLevel::Quiet {
            print!("{}", crate::output::format_quiet_result(
                &req.method,
                &req.url,
                failures.is_empty(),
                self.out.color,
            ));
            self.out.flush();
        }
        // mark_failed 仍需执行以反映到退出码；quiet 下 fail_line 只标记、不打印。
        for (expr_text, actual) in &failures {
            self.out.fail_line(expr_text, actual);
        }

        Ok(ApiOutcome {
            response,
            passed: failures.is_empty(),
        })
    }

    /// 构建请求：展开所有变量、合并默认头、组装 query / body。
    fn build_request(
        &self,
        spec: &ApiSpec,
        steps: &HashMap<String, StepResponse>,
    ) -> Result<Request> {
        let ctx = self.make_ctx(steps, None);
        self.build_request_with_ctx(spec, &ctx)
    }

    fn build_request_with_ctx(&self, spec: &ApiSpec, ctx: &EvalContext) -> Result<Request> {
        let method = spec.method.clone().unwrap_or_default();
        let url_raw = spec.url.clone().unwrap_or_default();
        let url_text = expr::interpolate(&url_raw, ctx, 0)?;
        if url_text.trim().is_empty() {
            return Err(anyhow!("Expanded url is empty"));
        }

        // headers：API 头在前，conf 默认头在后；API 同名头整体覆盖全局默认值
        let mut headers: Vec<(String, String)> = Vec::new();
        let mut api_header_keys: Vec<String> = Vec::new();
        if let Some(h) = &spec.headers {
            let m = match h {
                Yaml::Mapping(m) => m,
                Yaml::Null => return Err(anyhow!("headers must be a map")),
                _ => return Err(anyhow!("headers must be a map")),
            };
            for (k, v) in m {
                let key = config::yaml_key_to_string(k)?;
                api_header_keys.push(key.to_ascii_lowercase());
                if let Some(val) = expand_candidate(v, ctx)? {
                    upsert_header(&mut headers, &key, val);
                }
            }
        }
        for (k, v) in &self.conf.headers {
            // 整体覆盖：API 声明过的同名头，即使其候选全为空，全局头也不补位
            if api_header_keys.iter().any(|x| x == &k.to_ascii_lowercase()) {
                continue;
            }
            if let Some(val) = expand_candidate(v, ctx)? {
                upsert_header(&mut headers, k, val);
            }
        }

        // query：数组候选取第一个有值的；全部为空则不发送
        let mut query: Vec<(String, String)> = Vec::new();
        if let Some(q) = &spec.query {
            let m = match q {
                Yaml::Mapping(m) => m,
                Yaml::Null => return Err(anyhow!("query must be a map")),
                _ => return Err(anyhow!("query must be a map")),
            };
            for (k, v) in m {
                let key = config::yaml_key_to_string(k)?;
                if let Some(val) = expand_candidate(v, ctx)? {
                    query.push((key, val));
                }
            }
        }

        // body
        let body = match &spec.body {
            None | Some(Yaml::Null) => None,
            Some(Yaml::Mapping(m)) => {
                if let Some(json) = m.get(&Yaml::String("json".into())) {
                    let v = expr::expand_yaml(json, ctx, 0)?;
                    Some((serde_json::to_string(&v)?, BodyKind::Json))
                } else if let Some(form) = m.get(&Yaml::String("form".into())) {
                    let v = expr::expand_yaml(form, ctx, 0)?;
                    Some((encode_form(&v), BodyKind::Form))
                } else if let Some(raw) = m.get(&Yaml::String("raw".into())) {
                    let text = match raw {
                        Yaml::String(s) => s.clone(),
                        other => expr::to_text(&config::yaml_to_json(other)?),
                    };
                    Some((expr::interpolate(&text, ctx, 0)?, BodyKind::Raw))
                } else {
                    return Err(anyhow!("body must be one of json / form / raw"));
                }
            }
            Some(_) => return Err(anyhow!("body must be a map")),
        };

        // 把 query 附加到 url
        let mut url = Url::parse(&url_text)
            .map_err(|e| anyhow!("Invalid request URL: {} ({})", url_text, e))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(anyhow!("url must be a full address (with http(s):// and host): {}", url_text));
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in &query {
                pairs.append_pair(k, v);
            }
        }

        let timeout_ms = spec.timeout().unwrap_or(self.conf.timeout_ms);
        Ok(Request {
            method,
            url: url.to_string(),
            headers,
            body,
            timeout_ms,
        })
    }

    /// show：返回展开后的请求（结构化文本，与 run 的请求段一致），不发送、不执行 pre。
    pub fn show(&self, path: &Path) -> Result<String> {
        let spec = ApiSpec::load(path)?;
        let steps = HashMap::new();
        let ctx = self.make_ctx(&steps, None);
        let req = self.build_request_with_ctx(&spec, &ctx)?;
        Ok(crate::output::format_request(
            &req.method,
            &req.url,
            &req.headers,
            req.body.as_ref().map(|(text, _)| text.as_str()),
            self.out.color,
        ))
    }

    /// curl：打印展开后的、可直接复制的 curl 命令，不发送、不执行 pre。
    pub fn curl(&self, path: &Path) -> Result<String> {
        let spec = ApiSpec::load(path)?;
        let steps = HashMap::new();
        let ctx = self.make_ctx(&steps, None);
        let req = self.build_request_with_ctx(&spec, &ctx)?;
        let mut parts = vec![format!("curl -X {}", shell_quote(&req.method))];
        parts.push(shell_quote(&req.url));
        for (k, v) in &req.headers {
            parts.push(format!("-H {}", shell_quote(&format!("{}: {}", k, v))));
        }
        if let Some((body, _)) = &req.body {
            parts.push(format!("--data-raw {}", shell_quote(body)));
        }
        Ok(parts.join(" \\\n  "))
    }
}

/// 取第一个"有值"的候选；数组代表多候选（与 headers/query 一致）。
fn expand_candidate(v: &Yaml, ctx: &EvalContext) -> Result<Option<String>> {
    let items: Vec<&Yaml> = match v {
        Yaml::Sequence(seq) => seq.iter().collect(),
        _ => vec![v],
    };
    if items.is_empty() {
        return Ok(None);
    }
    for item in items {
        let text = match item {
            Yaml::String(s) => s.clone(),
            Yaml::Sequence(_) | Yaml::Mapping(_) => {
                return Err(anyhow!("Candidate values must be strings (no nested arrays/objects)"))
            }
            other => expr::to_text(&config::yaml_to_json(other)?),
        };
        let expanded = expr::interpolate(&text, ctx, 0)?;
        if expr::has_value(&Value::String(expanded.clone())) {
            return Ok(Some(expanded));
        }
    }
    Ok(None)
}

fn upsert_header(headers: &mut Vec<(String, String)>, key: &str, val: String) {
    if let Some(slot) = headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
        slot.1 = val;
    } else {
        headers.push((key.to_string(), val));
    }
}

fn encode_form(v: &Value) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    match v {
        Value::Object(m) => {
            for (k, val) in m {
                serializer.append_pair(k, &expr::to_text(val));
            }
        }
        _ => {
            serializer.append_pair("body", &expr::to_text(v));
        }
    }
    serializer.finish()
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
