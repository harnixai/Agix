//! Modules: what an assembly adds to the kernel, and the one place it adds it.
//!
//! A module owns a capability a session can run without — sub-agents, MCP,
//! skills — and adds it to every session it is assembled into. The kernel
//! does not know which modules exist: the host hands [`Builder::modules`] the
//! list, and `build()` calls each one's [`Module::on_session`] once the
//! session's registry and services exist, before the scene's tool policy is
//! applied, so whatever a module registers is subject to it like any built-in.
//! A scene can narrow the list (`SceneSpec::modules`);
//! a module it does not permit is not run for that session at all.
//!
//! [`Builder::modules`]: crate::agent::Builder::modules

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use base::context::{EngineConfig, Session};
use base::interface::delegate::{
    DelegateError, DelegateRequest, Delegated, Delegator, LiveMember, TeamSeat,
};
use base::interface::hooks::{HookAmbient, Hooks};
use base::interface::mcp_servers::McpServers;
use base::interface::model::Model;
use base::interface::scene::SceneSpec;
use base::interface::skill_catalog::{NoSkills, SkillCatalog};
use base::skill::SkillEntry;
use base::tool::InMemoryToolRegistry;
use settings::LoadedSettings;
use tokio_util::sync::CancellationToken;

use crate::agent::{HostContracts, PendingPermissions};

pub trait Module: Send + Sync {
    fn id(&self) -> &'static str;

    /// Modules that must come earlier in the list. Checked by `build()`,
    /// which refuses a list that names one missing or later.
    fn requires(&self) -> &'static [&'static str] {
        &[]
    }

    /// Modules that, when assembled at all, must come earlier in the list:
    /// what this one reads from them at `on_session` is there only then.
    fn after(&self) -> &'static [&'static str] {
        &[]
    }

    fn on_session(&self, cx: &mut SessionContext<'_>) -> Result<(), ModuleError>;
}

#[derive(Debug, thiserror::Error)]
#[error("module `{module}`: {message}")]
pub struct ModuleError {
    pub module: &'static str,
    pub message: String,
}

impl ModuleError {
    pub fn new(module: &'static str, message: impl Into<String>) -> Self {
        Self {
            module,
            message: message.into(),
        }
    }
}

/// The session as a module sees it while it is being built.
pub struct SessionContext<'a> {
    pub tools: &'a Arc<InMemoryToolRegistry>,
    /// What the session was built from (`Builder::tools`), before the engine,
    /// the modules, the scene and the plugins registered theirs: the tools a
    /// delegate may inherit.
    pub template_tools: &'a Arc<dyn base::tool::ToolRegistry>,
    /// `session_config`'s settings.
    pub settings: &'a Arc<LoadedSettings>,
    /// The session's settings and what it decided for itself: what a
    /// delegate of it starts from.
    pub session_config: &'a Arc<settings::SessionConfig>,
    pub config: &'a Arc<EngineConfig>,
    pub scene: &'a Arc<SceneSpec>,
    /// Already wrapped for telemetry: what a module calls through it is
    /// accounted to this session. What a delegate of the session is built on.
    pub model: &'a Arc<dyn Model>,
    /// `model` for the module's own calls (a team's judge): decorated as
    /// every side call is, its interceptors included.
    pub side_model: &'a Arc<dyn Model>,
    pub pending_permissions: &'a PendingPermissions,
    /// Where an MCP server's question waits for the host's answer, when the
    /// host answers those: a delegate's go to its parent's host the same way.
    pub pending_mcp_answers: Option<&'a crate::elicitation::PendingMcpAnswers>,
    /// What the session was handed to put its questions to a person
    /// (`Builder::elicitation`), if anything: for a delegate, its way to the
    /// host its parent answers to.
    pub elicitation: Option<&'a Arc<dyn base::interface::elicitation::Elicitation>>,
    pub hooks: &'a Arc<dyn Hooks>,
    /// What a hook payload this module fires starts from: the session's id,
    /// cwd and current permission mode.
    pub hook_ambient: &'a HookAmbient,
    pub events: &'a crate::event_bus::EventBus,
    pub session_id: &'a str,
    pub session_state: &'a Arc<dyn Session>,
    /// How many agents deep this session is: 0 for one a host created.
    pub depth: u32,
    /// What a delegate of this session is built on, whole.
    pub host: &'a HostContracts,
    /// Agent types the session's plugins declare.
    pub plugin_agent_types: &'a [base::agent_type::AgentTypeDefinition],
    /// Where the session's file writes are recorded: a delegate records its
    /// own in the same place, under its own name.
    pub checkpoints: Option<&'a Arc<crate::checkpoint::Checkpoints>>,
    pub(crate) mcp: &'a mut Option<Box<dyn McpServers>>,
    pub(crate) delegator: &'a LateDelegator,
    pub(crate) skill_catalog: &'a LateSkillCatalog,
    pub(crate) session_ended: &'a CancellationToken,
    /// How this session's host tools reach the host — the way a delegate's
    /// must go too.
    pub host_calls: &'a Arc<dyn base::interface::host_call::HostCalls>,
    /// The tools the host declared for this session that it admitted, once
    /// its tools are in place.
    pub host_tools: &'a AdmittedHostTools,
}

impl SessionContext<'_> {
    /// Makes `delegator` the session's way to delegate — for `"agent"` hooks,
    /// forked skills, a host's `startAgent`, and any module after this one.
    pub fn provide_delegator(&mut self, delegator: Arc<dyn Delegator>) {
        self.delegator.set(delegator);
    }

    /// The session's delegator if a module earlier in the list provided one.
    pub fn delegator(&self) -> Option<Arc<dyn Delegator>> {
        self.delegator.get()
    }

    /// Cancelled when the session ends: what a module keeps running past a
    /// turn on the session's behalf stops on it.
    pub fn session_ended(&self) -> CancellationToken {
        self.session_ended.clone()
    }

    /// Makes `servers` the MCP servers the session is connected to.
    pub fn provide_mcp(&mut self, servers: Box<dyn McpServers>) {
        *self.mcp = Some(servers);
    }

    /// The MCP servers this session has so far — a module earlier in the
    /// list provided them, or a grant handed to `Builder::mcp_servers` — as a
    /// delegate's grant is narrowed from (`McpServers::granted`).
    pub fn mcp_for_delegates(&self) -> Option<Arc<dyn McpServers>> {
        self.mcp.as_ref().map(|m| Arc::from(m.granted(None)))
    }

    /// Makes `catalog` the skills the session lists, expands and reminds the
    /// model of.
    pub fn provide_skill_catalog(&mut self, catalog: Arc<dyn SkillCatalog>) {
        self.skill_catalog.set(catalog);
    }

    /// The session's skill catalog — whichever module provides it, before or
    /// after this one; empty if none does.
    pub fn skill_catalog(&self) -> Arc<dyn SkillCatalog> {
        Arc::new(self.skill_catalog.clone())
    }
}

/// The host tools a session admitted, known only after the modules ran: a
/// connection's tool whose name the session's own tools hold is not among
/// them, so a delegate does not get it either.
#[derive(Default, Clone)]
pub struct AdmittedHostTools(Arc<OnceLock<Vec<base::interface::host_call::HostToolDecl>>>);

impl AdmittedHostTools {
    pub(crate) fn set(&self, decls: Vec<base::interface::host_call::HostToolDecl>) {
        let _ = self.0.set(decls);
    }

    /// Empty until the session's tools are in place.
    pub fn get(&self) -> &[base::interface::host_call::HostToolDecl] {
        self.0.get().map_or(&[], Vec::as_slice)
    }
}

/// A [`SkillCatalog`] provided after the things reading it were built: the
/// command registry, the agent and other modules hold this and see the real
/// catalog once a module provides it.
#[derive(Default, Clone)]
pub(crate) struct LateSkillCatalog(Arc<OnceLock<Arc<dyn SkillCatalog>>>);

impl LateSkillCatalog {
    fn set(&self, catalog: Arc<dyn SkillCatalog>) {
        let _ = self.0.set(catalog);
    }

    fn inner(&self) -> &dyn SkillCatalog {
        match self.0.get() {
            Some(c) => c.as_ref(),
            None => &NoSkills,
        }
    }
}

impl SkillCatalog for LateSkillCatalog {
    fn list(&self) -> Vec<SkillEntry> {
        self.inner().list()
    }
    fn get(&self, name: &str) -> Option<SkillEntry> {
        self.inner().get(name)
    }
    fn body(&self, name: &str) -> Option<String> {
        self.inner().body(name)
    }
    fn expand<'a>(
        &'a self,
        name: &'a str,
        args: &'a str,
        ctx: &'a base::tool::ToolContext,
    ) -> futures::future::BoxFuture<
        'a,
        Option<Result<base::interface::skill_catalog::SkillExpansion, String>>,
    > {
        self.inner().expand(name, args, ctx)
    }
    fn reload_changed(&self) -> usize {
        self.inner().reload_changed()
    }
    fn discover_for_paths(&self, paths: &[PathBuf]) -> Vec<SkillEntry> {
        self.inner().discover_for_paths(paths)
    }
    fn activate_for_paths(&self, files: &[PathBuf]) -> Vec<SkillEntry> {
        self.inner().activate_for_paths(files)
    }
    fn invocation_count(&self, name: &str) -> u32 {
        self.inner().invocation_count(name)
    }
    fn last_invoked_seq(&self, name: &str) -> u64 {
        self.inner().last_invoked_seq(name)
    }
}

/// A [`Delegator`] provided after the things holding it were built: hooks,
/// skills, the agent and the host through it hold this before the module
/// that delegates has run. Until one is provided — or in a session assembled
/// without one — every request is refused.
#[derive(Default, Clone)]
pub(crate) struct LateDelegator(Arc<OnceLock<Arc<dyn Delegator>>>);

impl LateDelegator {
    fn set(&self, delegator: Arc<dyn Delegator>) {
        let _ = self.0.set(delegator);
    }

    fn get(&self) -> Option<Arc<dyn Delegator>> {
        self.0.get().cloned()
    }
}

#[async_trait]
impl Delegator for LateDelegator {
    async fn delegate(&self, req: DelegateRequest) -> Result<Delegated, DelegateError> {
        match self.get() {
            Some(delegator) => delegator.delegate(req).await,
            None => Err(DelegateError::Unsupported(
                "this session was assembled without sub-agents".into(),
            )),
        }
    }

    async fn stop_member(&self, seat: &TeamSeat) {
        if let Some(delegator) = self.get() {
            delegator.stop_member(seat).await;
        }
    }

    fn live_members(&self) -> Vec<LiveMember> {
        self.get().map(|d| d.live_members()).unwrap_or_default()
    }

    fn check_agent_type(&self, name: &str) -> Result<(), DelegateError> {
        match self.get() {
            Some(delegator) => delegator.check_agent_type(name),
            None => Ok(()),
        }
    }
}

/// The modules `scene` lets run, in the order they were assembled.
///
/// Refuses a kept module that requires one the scene left out: dropping the
/// dependent as well would quietly take away a capability the scene asked
/// for, and running it without its requirement is what `check_order`
/// exists to prevent.
pub(crate) fn permitted_by(
    modules: &[Arc<dyn Module>],
    scene: &SceneSpec,
) -> Result<Vec<Arc<dyn Module>>, ModuleError> {
    let (kept, left_out): (Vec<_>, Vec<_>) = modules
        .iter()
        .cloned()
        .partition(|m| scene.modules.permits(m.id()));
    for m in &kept {
        for needed in m.requires() {
            if left_out.iter().any(|out| out.id() == *needed) {
                return Err(ModuleError::new(
                    m.id(),
                    format!(
                        "requires `{needed}`, which scene `{}` does not run",
                        scene.id
                    ),
                ));
            }
        }
    }
    Ok(kept)
}

/// Refuses a module list whose `requires` cannot be met in order, or that
/// puts a module before one it declares `after`.
pub(crate) fn check_order(modules: &[Arc<dyn Module>]) -> Result<(), ModuleError> {
    for (i, m) in modules.iter().enumerate() {
        if modules[..i].iter().any(|earlier| earlier.id() == m.id()) {
            return Err(ModuleError::new(m.id(), "is assembled twice"));
        }
        for needed in m.requires() {
            if !modules[..i].iter().any(|earlier| earlier.id() == *needed) {
                return Err(ModuleError::new(
                    m.id(),
                    format!("requires `{needed}`, which is not assembled before it"),
                ));
            }
        }
        for later in &modules[i + 1..] {
            if m.after().contains(&later.id()) {
                return Err(ModuleError::new(
                    m.id(),
                    format!("must come after `{}`, which is assembled later", later.id()),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod fakes {
    //! An MCP server set for the kernel's own tests: tools only, and a module
    //! that installs them the way the mcp module does.

    use super::*;
    use base::context::McpServerInstruction;
    use base::error::ToolError;
    use base::interface::mcp_servers::{McpPromptCommand, McpPromptInvocation};
    use base::tool::{ProgressSender, Tool, ToolContext, ToolResult};
    use std::sync::Mutex;

    pub(crate) struct FakeMcpTool {
        name: String,
        server: String,
    }

    pub(crate) fn mcp_tool(server: &str, tool: &str) -> Arc<dyn Tool> {
        Arc::new(FakeMcpTool {
            name: format!("mcp__{server}__{tool}"),
            server: server.to_string(),
        })
    }

    #[async_trait]
    impl Tool for FakeMcpTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            "a tool an MCP server lists"
        }
        fn input_schema(&self, _: base::tool::PathStyle) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn spec(&self) -> base::tool::ToolSpec {
            base::tool::ToolSpec::new().origin(base::tool::ToolOrigin::mcp(&self.server))
        }
        async fn call(
            &self,
            _: serde_json::Value,
            _: ToolContext,
            _: ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            Ok(ToolResult::text("ok"))
        }
    }

    pub(crate) struct FakeMcp(pub(crate) Vec<Arc<dyn Tool>>);

    #[async_trait]
    impl McpServers for FakeMcp {
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            self.0.clone()
        }
        async fn refresh_tools(&mut self) {}
        async fn refresh_if_changed(&mut self) -> bool {
            false
        }
        fn instructions(&self) -> Vec<McpServerInstruction> {
            Vec::new()
        }
        async fn resolve_resource_refs(&self, _: &str) -> Option<String> {
            None
        }
        fn prompt_commands(&self) -> Vec<McpPromptCommand> {
            Vec::new()
        }
        fn has_prompt_command(&self, _: &str) -> bool {
            false
        }
        async fn invoke_prompt_command(&self, _: &str, _: &str) -> McpPromptInvocation {
            McpPromptInvocation {
                text: String::new(),
                is_error: true,
            }
        }
        fn granted(&self, _: Option<&[String]>) -> Box<dyn McpServers> {
            Box::new(base::interface::mcp_servers::NoMcpServers)
        }
    }

    pub(crate) struct FakeMcpModule(Mutex<Option<FakeMcp>>);

    pub(crate) fn mcp_module(tools: Vec<Arc<dyn Tool>>) -> Arc<dyn Module> {
        Arc::new(FakeMcpModule(Mutex::new(Some(FakeMcp(tools)))))
    }

    impl Module for FakeMcpModule {
        fn id(&self) -> &'static str {
            "mcp"
        }
        fn on_session(&self, cx: &mut SessionContext<'_>) -> Result<(), ModuleError> {
            if let Some(mcp) = self.0.lock().unwrap().take() {
                for t in mcp.tools() {
                    cx.tools.register(t);
                }
                cx.provide_mcp(Box::new(mcp));
            }
            Ok(())
        }
    }
}
