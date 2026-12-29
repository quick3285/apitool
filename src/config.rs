use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use serde_yaml::Value as Yaml;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 全局配置 conf.yaml。保留原始 YAML 树，便于 `conf.<点路径>` 引用任意自定义字段。
#[derive(Debug, Clone)]
pub struct Conf {
    pub raw: Yaml,
    pub log_level: String,
    pub timeout_ms: u64,
    /// 全局默认头，值可能是标量或数组（多候选）
    pub headers: Vec<(String, Yaml)>,
    /// 环境目录
    pub root: PathBuf,
}

impl Conf {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("conf.yaml");
        let raw: Yaml = if path.exists() {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("Failed to read {}", path.display()))?;
            serde_yaml::from_str(&text)
                .with_context(|| format!("Failed to parse {}", path.display()))?
        } else {
            Yaml::Mapping(Default::default())
        };

        if !raw.is_mapping() && !raw.is_null() {
            return Err(anyhow!("conf.yaml top level must be a map"));
        }

        let log_level = get_str(&raw, &["log", "level"]).unwrap_or_else(|| "normal".into());
        let timeout_ms = get_str(&raw, &["request", "timeout"])
            .and_then(|s| parse_duration(&s))
            .unwrap_or(10_000);

        let mut headers = Vec::new();
        if let Some(h) = get(&raw, &["request", "headers"]) {
            if let Yaml::Mapping(m) = h {
                for (k, v) in m {
                    let key = yaml_key_to_string(k)?;
                    headers.push((key, v.clone()));
                }
            } else {
                return Err(anyhow!("conf.yaml request.headers must be a map"));
            }
        }

        Ok(Conf {
            raw,
            log_level,
            timeout_ms,
            headers,
            root: root.to_path_buf(),
        })
    }

    /// 按点路径读取配置项，供 `conf.<path>` 使用。
    pub fn get_path(&self, segments: &[&str]) -> Option<&Yaml> {
        get(&self.raw, segments)
    }

}

/// 扫根目录的 xxx.env 文件，返回环境名（文件名主干）→ 路径。
pub fn scan_env_files(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("Failed to read directory {}", root.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".env") {
            continue;
        }
        let ty = entry.file_type()?;
        if !ty.is_file() {
            continue;
        }
        let env_name = name.trim_end_matches(".env").to_string();
        if env_name.is_empty() {
            continue;
        }
        out.push((env_name, entry.path()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// 读取一个 xxx.env 文件：纯 key=value，不做任何求值（公式在引用时才求值）。
pub fn load_env_file(path: &Path) -> Result<HashMap<String, String>> {
    let text = fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    let mut map = HashMap::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| anyhow!("{} line {}: not key=value: {}", path.display(), idx + 1, raw_line))?;
        let key = k.trim().to_string();
        if key.is_empty() {
            return Err(anyhow!("{} line {}: empty variable name", path.display(), idx + 1));
        }
        map.insert(key, unquote_env_value(v.trim()));
    }
    Ok(map)
}

/// .env 里的值去掉一层成对的单/双引号（内部原样保留，公式交给表达式引擎）。
fn unquote_env_value(s: &str) -> String {
    if s.len() >= 2 {
        let b = s.as_bytes();
        if (b[0] == b'\'' && b[s.len() - 1] == b'\'') || (b[0] == b'"' && b[s.len() - 1] == b'"') {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// 单个 API 的 YAML 配置。
#[derive(Debug, Clone, Deserialize)]
pub struct ApiSpec {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: Option<Yaml>,
    #[serde(default)]
    pub query: Option<Yaml>,
    #[serde(default)]
    pub body: Option<Yaml>,
    #[serde(default)]
    pub timeout: Option<String>,
    #[serde(default)]
    pub pre: Option<Vec<PreSpec>>,
    #[serde(default)]
    pub capture: Option<Yaml>,
    #[serde(default)]
    pub assert: Option<Yaml>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreSpec {
    pub call: String,
    pub r#as: String,
}

impl ApiSpec {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("Failed to read API config {}", path.display()))?;
        let spec: ApiSpec =
            serde_yaml::from_str(&text).with_context(|| format!("Failed to parse {}", path.display()))?;
        spec.validate(path)?;
        Ok(spec)
    }

    fn validate(&self, path: &Path) -> Result<()> {
        let kind = self.kind.as_deref().unwrap_or("http");
        if kind != "http" {
            return Err(anyhow!("{}: type={} is not supported (only http in v1)", path.display(), kind));
        }
        if self.method.is_none() {
            return Err(anyhow!("{}: missing method", path.display()));
        }
        if self.url.is_none() {
            return Err(anyhow!("{}: missing url", path.display()));
        }
        // as 在当前 API 内必须唯一
        if let Some(pre) = &self.pre {
            let mut seen = std::collections::HashSet::new();
            for p in pre {
                if p.r#as.is_empty() {
                    return Err(anyhow!("{}: pre as cannot be empty", path.display()));
                }
                if !seen.insert(p.r#as.as_str()) {
                    return Err(anyhow!(
                        "{}: duplicate pre as: {} (must be unique within an API)",
                        path.display(),
                        p.r#as
                    ));
                }
            }
        }
        // assert 必须是字符串数组
        if let Some(Yaml::Sequence(seq)) = &self.assert {
            for (i, item) in seq.iter().enumerate() {
                if !matches!(item, Yaml::String(_)) {
                    return Err(anyhow!(
                        "{}: assert[{}] must be a string (wrap conditions in single quotes)",
                        path.display(),
                        i
                    ));
                }
            }
        } else if let Some(v) = &self.assert {
            if !v.is_null() {
                return Err(anyhow!("{}: assert must be a list of condition expressions", path.display()));
            }
        }
        Ok(())
    }

    pub fn timeout(&self) -> Option<u64> {
        self.timeout.as_ref().and_then(|s| parse_duration(s))
    }

}

/// 解析 "10s" / "2m" / "500ms" / "1h" / 纯数字（毫秒）。
pub fn parse_duration(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, mult) = if let Some(v) = s.strip_suffix("ms") {
        (v, 1)
    } else if let Some(v) = s.strip_suffix('s') {
        (v, 1000)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 60_000)
    } else if let Some(v) = s.strip_suffix('h') {
        (v, 3_600_000)
    } else {
        (s, 1)
    };
    num.trim().parse::<f64>().ok().map(|n| (n * mult as f64) as u64)
}

/// 把 YAML map 的 key 转成字符串。
pub fn yaml_key_to_string(k: &Yaml) -> Result<String> {
    match k {
        Yaml::String(s) => Ok(s.clone()),
        Yaml::Number(n) => Ok(n.to_string()),
        Yaml::Bool(b) => Ok(b.to_string()),
        Yaml::Null => Ok("null".into()),
        _ => Err(anyhow!("YAML map key must be a scalar")),
    }
}

/// 按点路径在 YAML 树中取值。
fn get<'a>(root: &'a Yaml, segments: &[&str]) -> Option<&'a Yaml> {
    let mut cur = root;
    for seg in segments {
        match cur {
            Yaml::Mapping(m) => {
                cur = m.get(&Yaml::String((*seg).to_string()))?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn get_str(root: &Yaml, segments: &[&str]) -> Option<String> {
    get(root, segments).and_then(|v| v.as_str().map(|s| s.to_string()))
}

/// 判断一个路径指向的是目录还是 API YAML，解析 API 文件位置。
/// name 可以是不带后缀的文件名，也可以是带 .yaml/.yml 的名字。
pub fn resolve_api_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let cleaned = name.trim();
    if cleaned.is_empty() {
        return None;
    }
    let p = Path::new(cleaned);
    let candidates: Vec<PathBuf> = if p.extension().is_some() {
        vec![dir.join(p)]
    } else {
        vec![dir.join(format!("{}.yaml", cleaned)), dir.join(format!("{}.yml", cleaned))]
    };
    candidates.into_iter().find(|c| c.is_file())
}

/// 列出目录下所有子目录与 API YAML 文件。
pub fn list_entries(dir: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let mut dirs = Vec::new();
    let mut apis = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let ty = entry.file_type()?;
        if ty.is_dir() {
            dirs.push(name);
        } else if ty.is_file() {
            let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("");
            if ext == "yaml" || ext == "yml" {
                if name == "conf.yaml" {
                    continue;
                }
                let stem = Path::new(&name).file_stem().unwrap_or_default().to_string_lossy();
                apis.push(stem.into_owned());
            }
        }
    }
    dirs.sort();
    apis.sort();
    Ok((dirs, apis))
}

/// 把 yaml 值转成表达式引擎使用的 serde_json::Value。
pub fn yaml_to_json(v: &Yaml) -> Result<serde_json::Value> {
    Ok(match v {
        Yaml::Null => serde_json::Value::Null,
        Yaml::Bool(b) => serde_json::Value::Bool(*b),
        Yaml::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::json!(i)
            } else if let Some(u) = n.as_u64() {
                serde_json::json!(u)
            } else if let Some(f) = n.as_f64() {
                serde_json::json!(f)
            } else {
                return Err(anyhow!("number out of range"));
            }
        }
        Yaml::String(s) => serde_json::Value::String(s.clone()),
        Yaml::Sequence(seq) => {
            let mut arr = Vec::with_capacity(seq.len());
            for item in seq {
                arr.push(yaml_to_json(item)?);
            }
            serde_json::Value::Array(arr)
        }
        Yaml::Mapping(m) => {
            let mut obj = serde_json::Map::new();
            for (k, val) in m {
                obj.insert(yaml_key_to_string(k)?, yaml_to_json(val)?);
            }
            serde_json::Value::Object(obj)
        }
        Yaml::Tagged(t) => yaml_to_json(&t.value)?,
    })
}
