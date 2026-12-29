//! 表达式引擎与断言引擎的单元测试。

use crate::config::Conf;
use crate::expr::{self, EvalContext};
use crate::extract;
use crate::model::{StepResponse, Value};
use serde_yaml::Value as Yaml;
use std::collections::HashMap;
use std::path::PathBuf;

struct CtxHolder {
    conf: Conf,
    env: HashMap<String, String>,
    vars: HashMap<String, Value>,
    steps: HashMap<String, StepResponse>,
}

impl CtxHolder {
    fn new(
        env: Vec<(&str, &str)>,
        vars: Vec<(&str, Value)>,
        steps: Vec<(&str, StepResponse)>,
        conf_yaml: &str,
    ) -> Self {
        let env = env.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        let vars = vars.into_iter().map(|(k, v)| (k.into(), v)).collect();
        let steps = steps.into_iter().map(|(k, v)| (k.into(), v)).collect();
        let raw: Yaml = if conf_yaml.is_empty() {
            Yaml::Mapping(Default::default())
        } else {
            serde_yaml::from_str(conf_yaml).unwrap()
        };
        let conf = Conf {
            raw,
            log_level: "normal".into(),
            timeout_ms: 10_000,
            headers: Vec::new(),
            root: PathBuf::from("."),
        };
        CtxHolder { conf, env, vars, steps }
    }

    fn ctx(&self) -> EvalContext<'_> {
        EvalContext {
            env: &self.env,
            vars: &self.vars,
            conf: &self.conf,
            steps: &self.steps,
            current: None,
            debug: false,
        }
    }

    fn ctx_with_current(&self, alias: &str) -> EvalContext<'_> {
        EvalContext {
            current: self.steps.get(alias),
            ..self.ctx()
        }
    }
}

fn step(body: &str, status: u64) -> StepResponse {
    StepResponse {
        alias: "login".into(),
        status,
        headers: vec![("X-Request-Id".into(), "req-123".into())],
        body: body.into(),
        time_ms: 42,
    }
}

#[test]
fn interpolation_basic() {
    let h = CtxHolder::new(
        vec![("HOST", "https://api.example.com")],
        vec![("token", Value::String("abc".into()))],
        vec![],
        "my_var: foo",
    );
    let ctx = h.ctx();
    assert_eq!(
        expr::interpolate("{{ env.HOST }}/users", &ctx, 0).unwrap(),
        "https://api.example.com/users"
    );
    assert_eq!(
        expr::interpolate("Bearer {{ vars.token }}", &ctx, 0).unwrap(),
        "Bearer abc"
    );
    assert_eq!(expr::interpolate("{{ conf.my_var }}", &ctx, 0).unwrap(), "foo");
}

#[test]
fn or_chain_short_circuit_and_empty() {
    let h = CtxHolder::new(
        vec![],
        vec![
            ("zero", Value::Number(serde_json::Number::from(0))),
            ("f", Value::Bool(false)),
        ],
        vec![],
        "",
    );
    let ctx = h.ctx();
    let v = expr::eval_expr("vars.zero or vars.f or \"x\"", &ctx, 0).unwrap();
    assert_eq!(v, Value::Number(serde_json::Number::from(0)));
    let v = expr::eval_expr("vars.missing or vars.zero or \"x\"", &ctx, 0).unwrap();
    assert_eq!(v, Value::Number(serde_json::Number::from(0)));
    let v = expr::eval_expr("vars.no1 or vars.no2", &ctx, 0).unwrap();
    assert_eq!(v, Value::String(String::new()));
    let v = expr::eval_expr("env.NOPE or \"fallback\"", &ctx, 0).unwrap();
    assert_eq!(v, Value::String("fallback".into()));
}

#[test]
fn or_inside_formula_not_split() {
    let h = CtxHolder::new(vec![], vec![], vec![("login", step(r#"{"msg":"a or b"}"#, 200))], "");
    let ctx = h.ctx();
    let v = expr::eval_expr(r#"$(regex, steps.login.body, "a or b")"#, &ctx, 0).unwrap();
    assert_eq!(v, Value::String("a or b".into()));
}

#[test]
fn formula_json_form_regex() {
    let h = CtxHolder::new(
        vec![],
        vec![],
        vec![("login", step(r#"{"code":0,"data":{"token":"T1","count":3}}"#, 200))],
        "",
    );
    let ctx = h.ctx();
    assert_eq!(
        expr::eval_expr("$(json, steps.login.body).data.token", &ctx, 0).unwrap(),
        Value::String("T1".into())
    );
    assert_eq!(
        expr::eval_expr("$(json, steps.login.body).data.count", &ctx, 0).unwrap(),
        Value::Number(serde_json::Number::from(3))
    );
    assert_eq!(
        expr::eval_expr("$(json, steps.login.body).data.nope", &ctx, 0).unwrap(),
        Value::Null
    );
    assert_eq!(
        expr::eval_expr(r#"$(regex, steps.login.body, "\"token\":\"(\\w+)\"")"#, &ctx, 0).unwrap(),
        Value::String("T1".into())
    );
    assert_eq!(
        expr::eval_expr("$(form, \"a=1&b=hello+world\").b", &ctx, 0).unwrap(),
        Value::String("hello world".into())
    );
}

#[test]
fn variable_value_is_formula_lazy() {
    let h = CtxHolder::new(
        vec![("PASS", "$(shell, \"printf secret_from_vault\")")],
        vec![("later", Value::String("$(json, steps.login.body).data.token".into()))],
        vec![("login", step(r#"{"data":{"token":"FROM_STEP"}}"#, 200))],
        "formula_conf: \"$(json, steps.login.body).data.token\"",
    );
    let ctx = h.ctx();
    assert_eq!(expr::interpolate("{{ env.PASS }}", &ctx, 0).unwrap(), "secret_from_vault");
    assert_eq!(expr::interpolate("{{ vars.later }}", &ctx, 0).unwrap(), "FROM_STEP");
    assert_eq!(expr::interpolate("{{ conf.formula_conf }}", &ctx, 0).unwrap(), "FROM_STEP");
}

#[test]
fn escape_literal_dollar() {
    let h = CtxHolder::new(vec![], vec![], vec![], "");
    let ctx = h.ctx();
    assert_eq!(
        expr::eval_expr(r"\$(json, body).x", &ctx, 0).unwrap(),
        Value::String("$(json, body).x".into())
    );
}

#[test]
fn assert_conditions() {
    let h = CtxHolder::new(
        vec![],
        vec![("flag", Value::Bool(true))],
        vec![("login", step(r#"{"code":0,"data":{"count":3,"deleted":false,"role":"guest"}}"#, 200))],
        "",
    );
    let ctx = h.ctx_with_current("login");
    let lines = vec![
        "status == 200".to_string(),
        "$(json, body).code == 0".to_string(),
        "!$(json, body).data.deleted".to_string(),
        "status == 200 && $(json, body).data.count > 0".to_string(),
        "status == 201 || status == 200".to_string(),
        "(status == 201 || status == 200) && vars.flag".to_string(),
        "$(json, body).data.role != \"admin\"".to_string(),
    ];
    let fails = extract::run_asserts(&lines, &ctx).unwrap();
    assert!(fails.is_empty(), "unexpected failures: {:?}", fails);

    let lines = vec![
        "status == 500".to_string(),
        "$(json, body).data.count > 10".to_string(),
    ];
    let fails = extract::run_asserts(&lines, &ctx).unwrap();
    assert_eq!(fails.len(), 2);
    assert_eq!(fails[0].0, "status == 500");
    assert_eq!(fails[0].1, "200");
}

#[test]
fn truthy_vs_has_value() {
    assert!(expr::has_value(&Value::Number(serde_json::Number::from(0))));
    assert!(expr::has_value(&Value::Bool(false)));
    assert!(expr::has_value(&serde_json::json!([])));
    assert!(expr::has_value(&serde_json::json!({})));
    assert!(!expr::has_value(&Value::Null));
    assert!(!expr::has_value(&Value::String("   ".into())));
    assert!(!expr::truthy(&Value::Number(serde_json::Number::from(0))));
    assert!(!expr::truthy(&Value::Bool(false)));
    assert!(expr::truthy(&serde_json::json!([])));
    assert!(expr::truthy(&serde_json::json!({})));
}

#[test]
fn parse_condition_smoke() {
    let parsed = extract::parse_condition("(status == 201 || status == 200) && !$(json, body).x").unwrap();
    assert!(parsed.contains("Or"));
    assert!(parsed.contains("And"));
    assert!(parsed.contains("Not"));
}
