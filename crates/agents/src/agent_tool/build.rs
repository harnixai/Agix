//! The one place a delegated session is assembled — every mode's delegate
//! comes through `Delegator::build_delegate` — and the one-shot run around it.

use super::*;
use crate::delegate::{DelegateRun, Start, StopReason};

/// What a delegate is, as its request and mode decided it; everything else
/// about it is decided in `build_delegate`.
pub(crate) struct Spec {
    pub(crate) session_id: String,
    pub(crate) agent_type: Option<String>,
    /// Over the agent type's model.
    pub(crate) model: Option<String>,
    /// Its route of its own, when it does not share the parent's.
    pub(crate) route: Option<Arc<dyn base::provider::TaskRouting>>,
    pub(crate) tools: ToolSelector,
    pub(crate) output_schema: Option<Value>,
    /// A mode the caller asked for (a team's), held to the parent's.
    pub(crate) permission_mode: Option<base::permission::PermissionMode>,
    pub(crate) seat: Option<TeamSeat>,
    pub(crate) cwd: std::path::PathBuf,
    /// Where a worktree at `cwd` commits to, as its maker found it.
    pub(crate) git: Option<base::paths::WorktreeGit>,
    pub(crate) called_from: Option<CallSite>,
    /// The turn it spends into; `None` gives each of its turns its own.
    pub(crate) spend: Option<Arc<base::interface::budget_policy::SpendNode>>,
    /// The only places it writes, when the host said.
    pub(crate) writes: Option<Arc<HeldWrites>>,
}

pub(crate) struct Delegate {
    pub(crate) agent: Agent,
    pub(crate) event_rx: EventReceiver,
    pub(crate) input_tx: InputSender,
    pub(crate) def: Option<AgentTypeDefinition>,
    pub(crate) session_config: Arc<SessionConfig>,
    pub(crate) payload: SubagentPayload,
    pub(crate) history_store: Option<Arc<dyn HistoryStore>>,
    /// Held as long as the delegate is: it is in `HookAgents` while it runs.
    pub(crate) under_hook: Option<HookAgentRunning>,
}

/// One prompt, one turn, then the delegate ends.
pub(crate) struct OneShot {
    pub(crate) spec: Spec,
    pub(crate) prompt: String,
    pub(crate) cancel: tokio_util::sync::CancellationToken,
    pub(crate) relay: Relay,
    /// The task the run's cost, structured output and questions show on.
    pub(crate) task: Option<Arc<base::context::RunningTask>>,
    /// Registered into this delegate's own tool registry only.
    pub(crate) extra_tools: Vec<Arc<dyn base::tool::Tool>>,
    /// Already on a task of its own, with its steering inbox open; otherwise
    /// the caller awaits it and it runs on a task it is aborted with.
    pub(crate) background: bool,
    /// The team stage it is a member of, named in its spawn telemetry.
    pub(crate) stage: Option<String>,
}

impl Delegator {
    /// The parent's configuration for a delegate of type `def`: on the model
    /// `spec` or the type names, in the mode the type and `spec` hold it to,
    /// working in the directory `spec` names.
    fn delegate_config(&self, spec: &Spec, def: Option<&AgentTypeDefinition>) -> SessionConfig {
        let model_override = spec
            .model
            .clone()
            .or_else(|| def.and_then(|d| d.model.clone()));
        let mut config = self.delegate_settings(spec, model_override.as_deref());
        if let Some(writes) = &spec.writes {
            config = config.with_writable_only(writes.scope.fixed_prefixes_within(&spec.cwd));
        }
        if let Some(d) = def {
            config = apply_agent_type_overrides(config, d);
        }
        match spec.permission_mode {
            Some(mode) => {
                let held = mode.min_permissive(config.permission_mode());
                config.with_permission_mode(held)
            }
            None => config,
        }
    }

    /// The parent's settings for a delegate on `model_name`, working in the
    /// directory `spec` names.
    fn delegate_settings(&self, spec: &Spec, model_name: Option<&str>) -> SessionConfig {
        let config = self.sub_settings(spec.route.as_ref(), model_name);
        if spec.cwd == config.working_dir() {
            return config;
        }
        let git = spec.git.as_ref().and_then(|git| {
            let own = config.settings().paths.project_worktree_git(git);
            if own.is_none() {
                tracing::warn!(
                    worktree = %spec.cwd.display(),
                    git_dir = %git.dir.display(),
                    "the worktree's git directory is not the project's .git, or its entry \
                     or branch lies elsewhere in it; a sandboxed sub-agent in it cannot commit"
                );
            }
            own
        });
        config.with_worktree(Some(base::paths::LinkedWorktree {
            dir: spec.cwd.clone(),
            git,
        }))
    }

    /// `extra_tools` join what the delegate inherits, in its registry only.
    pub(crate) async fn build_delegate(
        &self,
        spec: &Spec,
        depth: u32,
        extra_tools: Vec<Arc<dyn base::tool::Tool>>,
        relay: Relay,
        extracts_memories: bool,
    ) -> Result<Delegate, base::error::ToolError> {
        let agent_type = spec.agent_type.as_deref();
        let def = agent_type.and_then(|t| self.agent_type_def(t));
        let selector = delegate_selector(def.as_ref(), &spec.tools, &extra_tools);
        let tools = self.pool.inherited();
        for t in extra_tools {
            tools.register(t);
        }
        let session_config = Arc::new(self.delegate_config(spec, def.as_ref()));
        let scene = self
            .scene_for_subagent(def.as_ref())
            .map_err(base::error::ToolError::Validation)?;
        let scene_id = scene.id.clone();
        let sid = spec.session_id.clone();
        let parent_session_id = Some(self.env.parent.id.clone());
        // First, so that what the delegate decides for itself below — its
        // permission, relayed to the parent's — replaces what it inherits.
        let builder = Builder::new().inherit(self.env.host.clone());
        let mut builder = match self.env.hooks() {
            Some(runner) => builder.hooks(runner),
            None => builder,
        }
        .session_id(sid.clone())
        .lineage(parent_session_id.clone(), agent_type)
        .scene(scene)
        .tool_selector(selector)
        .model(self.model_for_subagent(spec.route.as_ref()))
        .tools(tools)
        .session_config((*session_config).clone())
        .agent_depth(depth)
        .memory_extraction(extracts_memories)
        .permission(relay.permission)
        .elicitation(relay.elicitation)
        .checkpoints(self.delegate_checkpoints(spec, depth))
        .tool_results_dir(self.env.tool_results_dir.clone())
        .host_tools(self.env.delegates_host_tools())
        .host_calls(relay.host_calls);
        if let Some(route) = &spec.route {
            builder = builder.task_router(route.clone());
        }
        if let Some(schema) = &spec.output_schema {
            builder = builder.output_schema(schema.clone());
        }
        if let Some(seat) = spec.seat.clone() {
            builder = builder.team_seat(seat);
        }
        if let Some(servers) = self.mcp_granted_to(def.as_ref()) {
            builder = builder.mcp_servers(servers);
        }
        let history_store = self.env.host.history_store.clone();
        // Before `build`: the delegate's own agents module reads it there.
        let under_hook = self
            .env
            .under_hook
            .then(|| self.limits.hook_agents.enter(sid.clone()));
        let (agent, event_rx, input_tx) = builder
            .build()
            .map_err(|e| base::error::ToolError::Execution(anyhow!("build: {e}")))?;
        let cwd = &spec.cwd;
        if let Some(store) = &history_store {
            write_sidechain_meta(
                store,
                &sid,
                parent_session_id,
                &scene_id,
                cwd,
                &session_config,
            )
            .await;
        }
        let payload = SubagentPayload::of(
            &sid,
            cwd,
            depth,
            session_config.permission_mode(),
            agent_type,
        )
        .spending_into(spec.spend.clone());
        Ok(Delegate {
            agent,
            event_rx,
            input_tx,
            def,
            session_config,
            payload,
            history_store,
            under_hook,
        })
    }

    /// The root session's checkpoints, signed with this delegate's name.
    fn delegate_checkpoints(
        &self,
        spec: &Spec,
        depth: u32,
    ) -> Option<Arc<runtime::checkpoint::Checkpoints>> {
        let seat = runtime::checkpoint::DelegateSeat {
            session_id: spec.session_id.clone(),
            parent_tool_use_id: spec.called_from.as_ref().map(|c| c.tool_use_id.clone()),
            depth,
        };
        Some(self.env.checkpoints.as_ref()?.for_delegate(seat))
    }

    /// Build a one-shot delegate, run its turn between `SubagentStart` and
    /// `SubagentStop`, and mark its sidechain ended. `admission`'s slot is
    /// held until the run ends.
    ///
    /// The delegate extracts no memories: it is dropped as soon as its turn
    /// returns, which would abandon an extraction already paid for. What it
    /// learned reaches the parent as its answer.
    pub(crate) async fn run_delegate(
        &self,
        admission: Admission,
        shot: OneShot,
    ) -> (String, DelegateEnd) {
        let depth = admission.depth();
        let OneShot {
            spec,
            prompt,
            cancel,
            relay,
            task,
            extra_tools,
            background,
            stage,
        } = shot;
        let delegate = match self
            .build_delegate(&spec, depth, extra_tools, relay, false)
            .await
        {
            Ok(delegate) => delegate,
            Err(e) => return (String::new(), DelegateEnd::Failed(e.to_string())),
        };
        let called_from = spec.called_from.as_ref();
        let (run, start_context) = DelegateRun::start(
            self,
            &delegate,
            Start {
                stops_with: &cancel,
                called_from,
                background,
                stage,
            },
        )
        .await;
        let Delegate {
            mut agent,
            mut event_rx,
            input_tx,
            def,
            payload,
            under_hook: _under_hook,
            ..
        } = delegate;
        let sid = payload.session_id.clone();
        let agent_type = spec.agent_type.as_deref();
        let prompt = self.opening_prompt(def.as_ref(), prompt, &start_context);
        let tag = SubagentTag::new(self, &sid, agent_type, called_from).for_task(task.as_ref());
        let turn = OneTurn {
            prompt,
            cancel,
            tag: Some(tag),
            spend: spec.spend.clone(),
        };

        if background {
            open_inbox(task.as_deref(), &agent);
            let (text, end) = run_one_turn(&mut agent, &mut event_rx, turn, task.as_deref()).await;
            drop(input_tx);
            run.finish(&end, StopReason::OfTheEnd).await;
            (text, end)
        } else {
            run_one_turn_detached(
                &sid,
                agent,
                event_rx,
                input_tx,
                turn,
                task,
                run,
                self.env.config.tool_cancel_grace,
            )
            .await
        }
    }
}

impl Delegator {
    /// The first message a delegate of type `def` is given: the type's
    /// preloaded skills, then its system prompt, then `prompt`, then what its
    /// `SubagentStart` hooks added.
    pub(crate) fn opening_prompt(
        &self,
        def: Option<&AgentTypeDefinition>,
        prompt: String,
        hook_context: &[String],
    ) -> String {
        let opening = match def {
            Some(d) if !d.skills.is_empty() => {
                preload_skills_text(self.env.skills.as_ref(), &d.skills) + &typed_prompt(d, &prompt)
            }
            Some(d) => typed_prompt(d, &prompt),
            None => prompt,
        };
        hook_context
            .iter()
            .fold(opening, |text, reminder| format!("{text}\n\n{reminder}"))
    }
}

/// `prompt` under the system prompt of the delegate's type.
fn typed_prompt(def: &AgentTypeDefinition, prompt: &str) -> String {
    format!("{}\n\nTask: {prompt}", def.system_prompt)
}
