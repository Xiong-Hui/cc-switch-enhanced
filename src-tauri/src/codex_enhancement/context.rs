//! 仅使用本次 MCP 调用的上下文，禁止从最近的请求猜测调用窗口。
use super::*;

#[derive(Default)]
pub(super) struct CallerContext {
    pub model: String,
    pub effort: String,
    /// 仅标识本次调用所属对话，不使用其他窗口最近活动状态。
    pub thread_id: String,
    pub cwd: String,
}
impl CallerContext {
    /// Codex 在 tools/call 的 _meta 中附带当前执行设置，兼容对象和 JSON 字符串。
    pub fn from_meta(meta: &Value) -> Self {
        let value = &meta["x-codex-turn-metadata"];
        let decoded;
        let value = if let Some(raw) = value.as_str() {
            if raw.len() > 65536 {
                return Self::default();
            }
            decoded = serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
            &decoded
        } else {
            value
        };
        let effort = value["reasoning_effort"].as_str().unwrap_or_default();
        let model = value["model"].as_str().unwrap_or_default().trim();
        let thread = meta["threadId"]
            .as_str()
            .into_iter()
            .chain(value["thread_id"].as_str())
            .find(|id| Uuid::parse_str(id).is_ok())
            .unwrap_or_default();
        Self {
            thread_id: if Uuid::parse_str(thread).is_ok() {
                thread.into()
            } else {
                String::new()
            },
            cwd: value["cwd"]
                .as_str()
                .filter(|s| s.len() < 32768)
                .unwrap_or_default()
                .into(),
            model: if valid_model(model) {
                model.into()
            } else {
                String::new()
            },
            effort: if valid_effort(effort) {
                effort.into()
            } else {
                String::new()
            },
        }
    }
}
/// 模型只从当前调用读取，不通过最近请求或全局当前供应商推测。
fn valid_model(value: &str) -> bool {
    !value.is_empty() && value.len() < 256 && !value.chars().any(char::is_control)
}
pub(super) fn resolve_model(
    explicit: &str,
    policy: &Policy,
    caller: &CallerContext,
    previous: Option<&worker::Task>,
) -> Result<String> {
    let model = if let Some(t) = previous {
        ensure!(
            explicit.is_empty() || explicit == t.model,
            "当前后台 Worker 恢复时需要保持原模型，切换模型请新建任务"
        );
        t.model.as_str()
    } else {
        [explicit, policy.model.as_str(), caller.model.as_str()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    };
    ensure!(
        valid_model(model),
        "无法读取本次对话模型，请自动传入 current_model，或在供应商的默认模型中明确选择模型"
    );
    Ok(model.into())
}
pub(super) fn valid_effort(value: &str) -> bool {
    matches!(
        value,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
    )
}
/// 手动参数优先，其次供应商覆盖，最后继承本次主对话或原 Worker 的强度。
pub(super) fn resolve_effort(
    explicit: &str,
    policy: &Policy,
    caller: &CallerContext,
    previous: Option<&worker::Task>,
) -> Result<String> {
    ensure!(
        explicit.is_empty() || valid_effort(explicit),
        "推理强度无效"
    );
    Ok([
        explicit,
        policy.effort.as_str(),
        caller.effort.as_str(),
        previous.map_or("", |t| t.effort.as_str()),
    ]
    .into_iter()
    .find(|v| !v.is_empty())
    .unwrap_or_default()
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effort_inherits_only_the_current_call() -> Result<()> {
        let a = CallerContext::from_meta(
            &json!({"x-codex-turn-metadata":{"reasoning_effort":"high","thread_id":"a"}}),
        );
        let b = CallerContext::from_meta(
            &json!({"x-codex-turn-metadata":json!({"reasoning_effort":"low","thread_id":"b"}).to_string()}),
        );
        let mut p = Policy::default();
        assert_eq!(resolve_effort("", &p, &a, None)?, "high");
        assert_eq!(resolve_effort("", &p, &b, None)?, "low");
        assert_eq!(resolve_effort("", &p, &CallerContext::default(), None)?, "");
        p.effort = "xhigh".into();
        assert_eq!(resolve_effort("", &p, &a, None)?, "xhigh");
        assert_eq!(resolve_effort("minimal", &p, &a, None)?, "minimal");
        assert!(resolve_effort("invalid", &p, &a, None).is_err());
        Ok(())
    }
    #[test]
    fn malformed_metadata_never_sets_an_effort() {
        for meta in [
            Value::Null,
            json!({"x-codex-turn-metadata":"broken"}),
            json!({"x-codex-turn-metadata":{"reasoning_effort":"invalid"}}),
        ] {
            assert!(CallerContext::from_meta(&meta).effort.is_empty());
        }
        assert!(Policy::default().effort.is_empty());
        assert!(Policy::default().validate().is_ok());
    }
    /// 某些客户端附带空的顶层 ID，仍应读取同一次调用内有效的嵌套线程 ID。
    #[test]
    fn invalid_top_level_thread_does_not_hide_valid_turn_metadata() {
        let expected = Uuid::new_v4().to_string();
        for top in ["", "invalid"] {
            let caller = CallerContext::from_meta(
                &json!({"threadId":top,"x-codex-turn-metadata":{"thread_id":expected}}),
            );
            assert_eq!(caller.thread_id, expected);
        }
    }
    #[test]
    fn model_inheritance_has_no_provider_default_fallback() -> Result<()> {
        let p = Policy::default();
        let caller =
            CallerContext::from_meta(&json!({"x-codex-turn-metadata":{"model":"model-a"}}));
        assert_eq!(resolve_model("", &p, &caller, None)?, "model-a");
        assert!(resolve_model("", &p, &CallerContext::default(), None).is_err());
        let fixed = Policy {
            model: "fixed-model".into(),
            ..p
        };
        assert_eq!(resolve_model("", &fixed, &caller, None)?, "fixed-model");
        assert_eq!(
            resolve_model("override", &fixed, &caller, None)?,
            "override"
        );
        Ok(())
    }
}
