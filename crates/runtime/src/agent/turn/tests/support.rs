//! 回合测试之间共用的夹具。

use base::interface::model::ModelMessage;
use base::interface::model::ThinkingMode;

pub(super) fn recall_test_settings(root: &std::path::Path) -> settings::LoadedSettings {
    let mut values = settings::Settings::defaults_for("test-model");
    values.model.max_tokens = 4096;
    values.model.thinking_mode = ThinkingMode::Off;
    values.model.effort = None;
    values.telemetry.enabled = false;
    let mut paths = base::paths::PathSettings::default();
    paths.user_data_dir = root.join("user-data");
    paths.global_data_dir = root.join("global-data");
    paths.workspace = base::paths::Workspace::project_of(&root.join("local-data"));
    paths.local_data_dir = root.join("local-data");
    settings::LoadedSettings::new(values, paths)
}

/// Answers directly and reports a caller-controlled `Usage`, so budget
/// tests can drive `total_tokens_used` without needing a real provider.
pub(super) struct FixedUsageModel {
    pub(super) usage: base::interface::model::Usage,
}

#[async_trait::async_trait]
impl base::interface::model::Model for FixedUsageModel {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<ModelMessage>,
        _params: base::interface::model::StreamParams,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        let events = vec![
            Ok(base::interface::model::ModelEvent::TextDelta { text: "ok".into() }),
            Ok(base::interface::model::ModelEvent::EndTurn {
                stop_reason: "end_turn".into(),
                usage: self.usage,
            }),
        ];
        Ok(Box::new(futures::stream::iter(events)))
    }
}

/// Hooks that answer each event with the verdict they were given, and keep
/// the events they were asked to run: what the turn does with a verdict,
/// without a hook runner.
#[derive(Default)]
pub(super) struct ScriptedHooks {
    verdicts: std::collections::HashMap<
        base::interface::hooks::HookEvent,
        base::interface::hooks::HookVerdict,
    >,
    pub(super) ran: std::sync::Mutex<Vec<base::interface::hooks::HookEvent>>,
}

impl ScriptedHooks {
    pub(super) fn answering(
        mut self,
        event: base::interface::hooks::HookEvent,
        verdict: base::interface::hooks::HookVerdict,
    ) -> Self {
        self.verdicts.insert(event, verdict);
        self
    }
}

#[async_trait::async_trait]
impl base::interface::hooks::Hooks for ScriptedHooks {
    fn has_hooks_for(&self, event: base::interface::hooks::HookEvent) -> bool {
        self.verdicts.contains_key(&event)
    }

    async fn run(
        &self,
        event: base::interface::hooks::HookEvent,
        _: &base::interface::hooks::HookInput,
        _: &tokio_util::sync::CancellationToken,
    ) -> base::interface::hooks::HookVerdict {
        self.ran.lock().unwrap().push(event);
        self.verdicts.get(&event).cloned().unwrap_or_default()
    }
}
