//! Hook 进程 stdin / stdout 协议。
//!
//! - **stdin**：CLI 写一行 JSON `HookInput`（类型在 `base::interface::hooks`）
//! - **stdout**：hook 写一行 JSON `HookResponse`（不合法 → 视为 default {continue: true}）

pub use base::interface::hooks::{HookAmbient, HookInput};
use serde::Deserialize;

/// hook 写回的响应。所有字段都 optional；缺省视为"什么都不干"。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HookResponse {
    /// 是否继续这一 turn。false → engine 中止整个 turn。
    #[serde(default, rename = "continue")]
    pub r#continue: Option<bool>,

    /// `PreToolUse`：`Block` 直接拒绝这次调用（工具不会执行）；`Approve` 在权限
    /// 检查要询问时代为答应，不再问人（规则拒绝的照样拒绝，部署方 managed 层的询问照样问人）。
    /// `PostToolUse`：`Block` 把这次调用的结果替换成一条 denial（工具已经跑完，
    /// 改写的是模型看到的 tool_result，不是"不让跑"），并触发同一并发批次里
    /// 其它工具调用的取消（复用 `execute_stream` 已有的"任意工具出错取消同批
    /// 兄弟调用"机制——见 `runtime::turn::execute_tool_inner` 里的用法）。
    #[serde(default)]
    pub decision: Option<HookDecision>,

    /// 给用户 / 模型看的解释。
    #[serde(default)]
    pub message: Option<String>,

    /// 改写工具入参（仅 PreToolUse；hook 想 redirect 路径等用）
    #[serde(default)]
    pub updated_input: Option<serde_json::Value>,

    /// 异步唤醒。hook 返回 true 表示请求在后台工作完成时被重新执行。
    /// 需要 hook 配置中 `async_rewake: true` 配合。
    #[serde(default)]
    pub rewake: Option<bool>,

    /// Text put in front of the model at its next step, inside a system
    /// reminder. Only the events that [`takes_context`] read it.
    ///
    /// [`takes_context`]: crate::config::takes_context
    #[serde(default, alias = "additionalContext")]
    pub additional_context: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookDecision {
    Approve,
    Block,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_full_response() {
        let v = json!({
            "continue": true,
            "decision": "approve",
            "message": "ok",
            "updated_input": {"file_path": "/safe/path"},
            "suppress_output": false
        });
        let r: HookResponse = serde_json::from_value(v).unwrap();
        assert_eq!(r.r#continue, Some(true));
        assert_eq!(r.decision, Some(HookDecision::Approve));
        assert_eq!(r.message.as_deref(), Some("ok"));
        assert!(r.updated_input.is_some());
    }

    #[test]
    fn additional_context_accepts_the_camel_case_spelling() {
        let r: HookResponse = serde_json::from_value(json!({"additionalContext": "a"})).unwrap();
        assert_eq!(r.additional_context.as_deref(), Some("a"));
        let r: HookResponse = serde_json::from_value(json!({"additional_context": "b"})).unwrap();
        assert_eq!(r.additional_context.as_deref(), Some("b"));
    }

    #[test]
    fn decodes_block_decision() {
        let v = json!({"decision": "block", "message": "no way"});
        let r: HookResponse = serde_json::from_value(v).unwrap();
        assert_eq!(r.decision, Some(HookDecision::Block));
    }

    #[test]
    fn empty_object_is_default_response() {
        let v = json!({});
        let r: HookResponse = serde_json::from_value(v).unwrap();
        assert!(r.r#continue.is_none());
        assert!(r.decision.is_none());
    }

    #[test]
    fn input_serializes_with_tool_fields() {
        let i = HookInput {
            hook_event_name: "PreToolUse".into(),
            session_id: "sess1".into(),
            cwd: "/tmp".into(),
            permission_mode: "default".into(),
            tool_name: Some("Bash".into()),
            tool_input: Some(json!({"command": "ls"})),
            tool_use_id: Some("toolu_01".into()),
            tool_result: None,
            is_error: None,
            user_prompt: None,
            ..Default::default()
        };
        let v = serde_json::to_value(&i).unwrap();
        assert_eq!(v["hook_event_name"], "PreToolUse");
        assert_eq!(v["tool_name"], "Bash");
        assert!(v.get("tool_result").is_none());
    }
}
