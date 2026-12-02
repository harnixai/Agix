//! Phase 1 and the session itself: what the builder was given, and the session it opens.

use super::*;

impl Builder {
    /// The model, its calls counted once: a model that meters its own calls
    /// (a routed one, or the parent's a delegate is handed) is counted where
    /// it is, any other here.
    fn counted_model(&mut self) -> Result<Arc<dyn Model>, EngineError> {
        let model = self
            .spec
            .model
            .take()
            .ok_or_else(|| EngineError::Internal("model required".into()))?;
        Ok(match model.meters_its_calls() {
            true => model,
            false => Arc::new(crate::agent::turn::Metered(model)),
        })
    }

    pub(super) fn resolve(&mut self) -> Result<Resolved, EngineError> {
        let scene = self
            .spec
            .scene
            .take()
            .ok_or_else(|| EngineError::Internal("scene required".into()))?;
        let attended = self.host.attended.unwrap_or(scene.interactive);
        let modules = crate::module::permitted_by(&self.host.modules, scene.as_ref())
            .map_err(|e| EngineError::Internal(e.to_string()))?;
        crate::module::check_order(&modules).map_err(|e| EngineError::Internal(e.to_string()))?;
        let model = self.counted_model()?;
        let template: Arc<dyn base::tool::ToolRegistry> = self
            .spec
            .tools
            .take()
            .unwrap_or_else(|| Arc::new(InMemoryToolRegistry::new()));
        let tools = session_registry(template.as_ref());

        let session_config = Arc::new(
            self.spec
                .session_config
                .take()
                .ok_or_else(|| EngineError::Internal("settings required".into()))?,
        );
        let settings = session_config.settings().clone();

        let telemetry = self.telemetry_sink();
        // Wrapped before the sub-agent spawner takes its own copy of the
        // model, so a sub-agent's calls are accounted for too.
        let model: Arc<dyn Model> = Arc::new(crate::telemetry_model::TelemetryModel::new(
            model,
            telemetry.clone(),
            session_config.model_name().to_string(),
        ));
        let permission = match self.host.permission.take() {
            Some(permission) => permission,
            None => unjudged(
                &settings,
                session_config.permission_mode(),
                template.as_ref(),
            )?,
        };
        let (instruction_files, instruction_provider, claude_md_content) =
            self.instruction_context(&settings);
        let environment = self
            .host
            .environment
            .clone()
            .unwrap_or_else(|| Arc::new(base::interface::environment::SystemEnvironment));
        let rules: Arc<dyn base::interface::instruction_provider::RuleProvider> = self
            .host
            .rule_provider
            .clone()
            .unwrap_or_else(|| Arc::new(prompt_files::rule_tiers(&settings.paths)));
        let memory_store = self
            .host
            .memory_store
            .take()
            .unwrap_or_else(|| Arc::new(base::interface::memory_contracts::NoMemory));
        let side = crate::side_model::SideModels::new(
            telemetry.clone(),
            session_config.model_name().to_string(),
        );
        Ok(Resolved {
            side,
            scene,
            modules,
            model,
            template,
            tools,
            session_config,
            settings,
            telemetry,
            permission,
            instruction_files,
            instruction_provider,
            claude_md_content,
            environment,
            rules,
            memory_store,
            attended,
        })
    }

    fn telemetry_sink(&mut self) -> Arc<dyn TelemetrySink> {
        self.host
            .telemetry_override
            .take()
            .unwrap_or_else(|| Arc::new(base::telemetry::NoTelemetry))
    }

    pub(super) fn instruction_context(
        &self,
        settings: &LoadedSettings,
    ) -> (
        Vec<PathBuf>,
        Arc<dyn base::interface::instruction_provider::InstructionProvider>,
        Option<String>,
    ) {
        let instruction_files = match &self.spec.instruction_file {
            Some(path) => vec![path.clone()],
            None => settings.values.prompt.instruction_files.clone(),
        };
        let instruction_provider: Arc<
            dyn base::interface::instruction_provider::InstructionProvider,
        > = self.host.instruction_provider.clone().unwrap_or_else(|| {
            Arc::new(
                prompt_files::InstructionFile::new(instruction_files.clone()).reading_with(
                    base::paths::PromptFiles::for_project(
                        &base::paths::ConfigPaths::from_settings(&settings.paths),
                    ),
                ),
            )
        });
        let claude_md_content = {
            let docs = instruction_provider.documents();
            if docs.is_empty() {
                None
            } else {
                Some(
                    docs.into_iter()
                        .map(|d| d.content)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                )
            }
        };
        (instruction_files, instruction_provider, claude_md_content)
    }

    pub(super) fn open_session(&self) -> Result<Transcript, EngineError> {
        let mut session = Transcript::new(
            self.host.history_store.clone(),
            self.spec.session_id.clone(),
            self.spec.parent_session_id.clone(),
        );
        if let Some(counter) = self.host.token_counter.clone() {
            session = session.with_token_counter(counter);
        }
        // Only a persisting session gets a sidecar; an in-memory id does not
        // outlive the process. An id that does not parse fails the build
        // rather than degrading: `persist` parses the same id, so both
        // transcript and sidecar would be dead for the whole session.
        if let Some(store) = &self.host.history_store {
            let sid = base::session::SessionId::parse(session.session_id_str()).map_err(|e| {
                EngineError::Internal(format!(
                    "session_id {:?} is not a valid SessionId ({e}); \
                     a history_store requires a parseable id — use \
                     `SessionId::new().to_string()` or omit `Builder::session_id`",
                    session.session_id_str()
                ))
            })?;
            if let Some(sidecar) = store.sidecar_locator(sid) {
                session = session.with_session_memory(SessionMemory::in_sidecar(sidecar));
            }
        }
        Ok(session)
    }
}

/// A session the host gave no permission: nothing judges its calls, which
/// neither settings that configure permissions nor tools that reach the
/// machine can stand.
fn unjudged(
    settings: &LoadedSettings,
    mode: base::permission::PermissionMode,
    tools: &dyn base::tool::ToolRegistry,
) -> Result<PermissionSet, EngineError> {
    let configured = settings.permission_setting_in_force().or_else(|| {
        (mode != base::permission::PermissionMode::Default).then_some("permissions.mode")
    });
    if let Some(setting) = configured {
        return Err(EngineError::Internal(format!(
            "settings configure `{setting}`, but this engine was given no permission \
             implementation (the `permissions` unit is not built): give the builder one with \
             `permission`"
        )));
    }
    let guarded = guarded_tools(tools);
    if !guarded.is_empty() {
        return Err(EngineError::Internal(format!(
            "{} reach this machine's files and processes and need a permission policy, but \
             this engine was given none: give the builder one with `permission` (the \
             `permissions` unit's `permissions::session_set`), or leave these tools out",
            guarded.join(", ")
        )));
    }
    Ok(PermissionSet::without_grants(Arc::new(
        base::interface::permission::PermitAll::new(None),
    )))
}

/// The built-in tools in `tools` that touch the machine's files and
/// processes ([`tools::GUARDED_TOOLS`]).
pub(super) fn guarded_tools(tools: &dyn base::tool::ToolRegistry) -> Vec<String> {
    tools
        .list()
        .into_iter()
        .filter(|t| t.spec().origin == base::interface::tool::ToolOrigin::Builtin)
        .map(|t| t.name().to_string())
        .filter(|name| tools::GUARDED_TOOLS.contains(&name.as_str()))
        .collect()
}

// A fresh copy of the template: in a daemon the template is shared by every
// session, and per-session tools registered later must not land in it.
pub(super) fn session_registry(
    template: &dyn base::tool::ToolRegistry,
) -> Arc<InMemoryToolRegistry> {
    let session_tools = Arc::new(InMemoryToolRegistry::new());
    let mut had_tool_search = false;
    for t in template.list() {
        // The template's `ToolSearch` searches the template, which lacks
        // the engine-state tools; rebind one to this session's registry.
        if t.name() == "ToolSearch" {
            had_tool_search = true;
            continue;
        }
        session_tools.register(t);
    }
    if had_tool_search {
        session_tools.register(Arc::new(tools::tool_search::ToolSearchTool::new(
            session_tools.clone(),
        )));
    }
    session_tools
}
