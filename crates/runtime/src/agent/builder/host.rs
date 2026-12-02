//! `HostContracts`: what the host answered for this machine and deployment,
//! resolved once by `Builder::build`, shown to every module, and inherited
//! whole by every delegate the session spawns through `Builder::inherit`.

use super::*;

use base::interface::budget_policy::BudgetPolicy;
use base::interface::environment::Environment;
use base::interface::exec::ExecProviders;
use base::interface::instruction_provider::{InstructionProvider, RuleProvider};
use base::interface::memory_contracts::{MemoryRetriever, RetrievalHook};
use base::interface::model_interceptor::ModelInterceptor;
use base::interface::prompt_middleware::PromptMiddleware;
use base::interface::recovery_policy::RecoveryPolicy;
use base::interface::token_counter::TokenCounter;
use base::interface::tool_middleware::ToolMiddleware;
use base::interface::tool_result::ToolResultTransformer;

#[derive(Clone)]
pub struct HostContracts {
    pub exec: ExecProviders,
    pub token_counter: Arc<dyn TokenCounter>,
    pub rules: Arc<dyn RuleProvider>,
    pub environment: Arc<dyn Environment>,
    /// The session's own; a delegate is then given one narrowed from it.
    pub permission: PermissionSet,
    pub history_store: Option<Arc<dyn history::store::HistoryStore>>,
    pub telemetry: Arc<dyn TelemetrySink>,
    pub task_router: Option<Arc<dyn base::provider::TaskRouting>>,
    pub scene_registry: Option<Arc<scene::SceneRegistry>>,
    pub memory_store: Arc<dyn DurableStore>,
    /// `None` is the engine's own retriever.
    pub memory_retriever: Option<Arc<dyn MemoryRetriever>>,
    pub retrieval_hooks: Vec<Arc<dyn RetrievalHook>>,
    pub instruction_provider: Arc<dyn InstructionProvider>,
    pub plugins: Vec<Arc<dyn crate::plugin::Plugin>>,
    /// Already narrowed by the scene and checked for order.
    pub modules: Vec<Arc<dyn crate::module::Module>>,
    pub host_layers: HostLayers,
    /// Whether someone answers the session's questions, resolved against its
    /// scene — see [`Builder::attended`].
    pub attended: bool,
    pub skill_dirs: HostSkillDirs,
    /// See [`Builder::ext_commands`].
    pub ext_commands: Vec<base::command::ExtCommand>,
    /// See [`Builder::host_js_libs`].
    pub host_js_libs: Arc<[base::interface::host_js::HostJsLib]>,
    /// See [`Builder::tool_groups`].
    pub tool_groups: ToolGroups,
}

/// The groups of the engine's own tools a session registers — see
/// [`Builder::tool_groups`]. A group registers only where this build of the
/// runtime has its code too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ToolGroups {
    /// `WebSearch` and `WebFetch`.
    pub web: bool,
    /// `StructuredOutput`, bound to a host's output schema.
    pub structured_output: bool,
    /// `CronCreate`, `CronDelete`, `CronList`.
    pub cron: bool,
    /// `RunCode`, and `RunExt` for packages' commands.
    pub programs: bool,
}

impl ToolGroups {
    /// Every group whose code this build of the runtime has.
    pub fn compiled() -> Self {
        Self {
            web: cfg!(feature = "web"),
            structured_output: cfg!(feature = "structured-output"),
            cron: cfg!(feature = "cron"),
            programs: cfg!(feature = "ptc"),
        }
    }

    pub fn none() -> Self {
        Self {
            web: false,
            structured_output: false,
            cron: false,
            programs: false,
        }
    }

    pub fn with_web(mut self, on: bool) -> Self {
        self.web = on;
        self
    }

    pub fn with_structured_output(mut self, on: bool) -> Self {
        self.structured_output = on;
        self
    }

    pub fn with_cron(mut self, on: bool) -> Self {
        self.cron = on;
        self
    }

    pub fn with_programs(mut self, on: bool) -> Self {
        self.programs = on;
        self
    }

    /// These groups, narrowed to those this build has the code for.
    pub(crate) fn built(self) -> Self {
        let compiled = Self::compiled();
        Self {
            web: self.web && compiled.web,
            structured_output: self.structured_output && compiled.structured_output,
            cron: self.cron && compiled.cron,
            programs: self.programs && compiled.programs,
        }
    }
}

/// The host's skill directories as the permission checks see them — see
/// [`Builder::skill_dirs`].
#[derive(Clone, Default)]
pub struct HostSkillDirs {
    /// This session's: read without asking.
    pub readable: base::context::LiveDirs,
    /// Every session's: written by no tool.
    pub protected: base::context::LiveDirs,
}

/// What the host wraps around a session's calls, before the plugins' layers
/// join them.
#[derive(Clone, Default)]
pub struct HostLayers {
    pub tool_middleware: Vec<Arc<dyn ToolMiddleware>>,
    pub prompt_middleware: Vec<Arc<dyn PromptMiddleware>>,
    pub result_transformers: Vec<Arc<dyn ToolResultTransformer>>,
    pub model_interceptors: Vec<Arc<dyn ModelInterceptor>>,
    /// `None` is the engine's default for the session's own settings.
    pub recovery_policy: Option<Arc<dyn RecoveryPolicy>>,
    /// `None` is the engine's default for the session's own settings. A
    /// delegate judges the spend it shares with its root turn by the same one.
    pub budget_policy: Option<Arc<dyn BudgetPolicy>>,
    pub compactor: Option<Arc<dyn Compactor>>,
}

impl Builder {
    pub(super) fn host_layers(&self) -> HostLayers {
        HostLayers {
            tool_middleware: self.host.tool_middleware.clone(),
            prompt_middleware: self.host.prompt_middleware.clone(),
            result_transformers: self.host.result_transformers.clone(),
            model_interceptors: self.host.model_interceptors.clone(),
            recovery_policy: self.host.recovery_policy.clone(),
            budget_policy: self.ext.budget_policy.clone(),
            compactor: self.host.compactor.clone(),
        }
    }

    /// Build this session on `host`, as the session that resolved it was.
    ///
    /// Call it before the delegate's own setters: whatever of these the
    /// delegate decides for itself — its permission, narrowed from the
    /// parent's — is set after and replaces what this set.
    pub fn inherit(mut self, host: HostContracts) -> Self {
        let HostContracts {
            exec,
            token_counter,
            rules,
            environment,
            permission,
            history_store,
            telemetry,
            task_router,
            scene_registry,
            memory_store,
            memory_retriever,
            retrieval_hooks,
            instruction_provider,
            plugins,
            modules,
            host_layers:
                HostLayers {
                    tool_middleware,
                    prompt_middleware,
                    result_transformers,
                    model_interceptors,
                    recovery_policy,
                    budget_policy,
                    compactor,
                },
            attended,
            skill_dirs,
            ext_commands,
            host_js_libs,
            tool_groups,
        } = host;
        self.host.exec = Some(exec);
        self.host.token_counter = Some(token_counter);
        self.host.rule_provider = Some(rules);
        self.host.environment = Some(environment);
        self.host.permission = Some(permission);
        self.host.history_store = history_store;
        self.host.telemetry_override = Some(telemetry);
        self.host.task_router = task_router;
        self.host.scene_registry = scene_registry;
        self.host.memory_store = Some(memory_store);
        self.host.memory_retriever = memory_retriever;
        self.host.retrieval_hooks = retrieval_hooks;
        self.host.instruction_provider = Some(instruction_provider);
        self.host.plugins = plugins;
        self.host.modules = modules;
        self.host.tool_middleware = tool_middleware;
        self.host.prompt_middleware = prompt_middleware;
        self.host.result_transformers = result_transformers;
        self.host.model_interceptors = model_interceptors;
        self.host.recovery_policy = recovery_policy;
        self.ext.budget_policy = budget_policy;
        self.host.compactor = compactor;
        self.host.attended = Some(attended);
        self.host.skill_dirs = skill_dirs;
        self.host.ext_commands = ext_commands;
        self.host.host_js_libs = host_js_libs;
        self.host.tool_groups = tool_groups;
        self
    }
}
