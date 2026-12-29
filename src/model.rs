use serde::Serialize;

/// 运行时通用值类型。YAML / JSON 解析后统一转成 serde_json::Value 参与求值。
pub type Value = serde_json::Value;

/// 一次前置调用绑定到当前 API 的响应快照。
#[derive(Clone, Debug, Serialize)]
pub struct StepResponse {
    /// 别名（pre.as）
    pub alias: String,
    /// HTTP 状态码
    pub status: u64,
    /// 原始响应头（保留大小写，查找时不区分）
    pub headers: Vec<(String, String)>,
    /// 原始响应文本，不做任何解析
    pub body: String,
    /// 耗时（毫秒）
    pub time_ms: u128,
}

impl StepResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// 构造完成、尚未发送的 HTTP 请求，同时供 run / show / curl 使用。
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<(String, BodyKind)>,
    pub timeout_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Json,
    Form,
    Raw,
}

impl BodyKind {
    pub fn content_type(self) -> &'static str {
        match self {
            BodyKind::Json => "application/json",
            BodyKind::Form => "application/x-www-form-urlencoded",
            BodyKind::Raw => "",
        }
    }
}
