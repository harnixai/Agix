//! A delegate's permission. `DelegateRelay` hands each of its calls to the
//! parent's policy, `ParentElicitation` puts the questions that leaves open to
//! the parent's host, and `ParentGrants` keeps the person's "always allow"
//! with the parent. The delegate's own runtime asks and waits, as for any
//! session's question.

use super::*;
use base::interface::elicitation::{ElicitKind, ElicitOutcome, ElicitRequest, Elicitation};
use base::interface::permission::{
    Attendance, Delegate, GrantError, GrantScope, PathDenial, PermissionGrants, PermissionOutcome,
    PermissionPolicy, PermissionRequest,
};

/// What a delegate is built with to ask about its calls.
pub(crate) struct Relay {
    pub(crate) permission: PermissionSet,
    pub(crate) elicitation: Arc<dyn Elicitation>,
    pub(crate) host_calls: Arc<dyn base::interface::host_call::HostCalls>,
}

/// A delegate's policy: its calls judged by the parent's policy, against the
/// session they run in, so that spawning a sub-agent gets round none of the
/// parent's rules.
pub(crate) struct DelegateRelay {
    pub(crate) parent: Arc<dyn PermissionPolicy>,
    pub(crate) parent_denials: Option<Arc<dyn base::interface::permission::PathDenials>>,
    /// The session `parent` belongs to.
    pub(crate) parent_session: Arc<dyn base::context::Session>,
    /// Why nobody can be asked about its calls; `None` when its questions go
    /// to the parent's host.
    pub(crate) no_one_to_ask: Option<&'static str>,
    /// What the delegation adds on top of the parent's rules: its deny rules
    /// and the grants it was started with.
    pub(crate) rules: Vec<base::permission::PermissionRule>,
    /// What the delegate granted itself since its turn began.
    pub(crate) turn_grants: Arc<TurnGrants>,
    /// See `Delegate::tightens_only`.
    pub(crate) tightens_only: bool,
    pub(crate) writes: Option<Arc<HeldWrites>>,
}

/// Where a delegate the host started with `writes` may write through its
/// file tools: nowhere else, whatever the parent's rules would allow; nowhere
/// at all where the parent has no path guard to judge the globs.
#[derive(Debug)]
pub(crate) struct HeldWrites {
    pub(crate) scope: Arc<dyn base::interface::permission::WriteScope>,
    /// The globs as the host gave them, for what a refusal says.
    pub(crate) declared: Vec<String>,
}

impl HeldWrites {
    pub(crate) fn new(
        globs: Vec<String>,
        cwd: &std::path::Path,
        paths: Option<&dyn base::interface::permission::PathGuard>,
    ) -> Self {
        Self {
            scope: match paths {
                Some(paths) => paths.host_writes(&globs, cwd),
                None => Arc::new(base::interface::permission::NoWrites),
            },
            declared: globs,
        }
    }

    /// Why the call is refused, when it writes a file outside.
    fn refusal(&self, req: &PermissionRequest<'_>) -> Option<PermissionOutcome> {
        let base::interface::permission::Subject::WritePath(path) = &req.facts.subject else {
            return None;
        };
        if self.scope.covers(path, &req.ctx.cwd) {
            return None;
        }
        let scope = match self.declared.is_empty() {
            true => "writes no files".to_string(),
            false => format!("may write only {}", self.declared.join(", ")),
        };
        Some(PermissionOutcome::deny(
            base::interface::permission::Stage::ToolRefusal,
            format!(
                "this sub-agent was started with `writes`: it {scope}, and {path} is outside that"
            ),
        ))
    }
}

pub(crate) const PROGRAM_HAS_NO_ONE_TO_ASK: &str =
    "a sub-agent started from a program cannot ask for the user's approval — leave this step \
     out of the program and run it directly";

pub(crate) const HOOK_JUDGE_HAS_NO_ONE_TO_ASK: &str =
    "an agent hook's judge cannot ask for the user's approval — it decides with what it may do \
     without asking";

#[async_trait]
impl PermissionPolicy for DelegateRelay {
    async fn decide(&self, req: &PermissionRequest<'_>) -> PermissionOutcome {
        if let Some(refused) = self.writes.as_ref().and_then(|w| w.refusal(req)) {
            return refused;
        }
        let own = req.session.permission_mode();
        let (session, mode, inner, tightens_only) = match req.delegate {
            Some(delegate) => (
                delegate.session,
                delegate.mode_under(own),
                delegate.rules,
                delegate.tightens_only || self.tightens_only,
            ),
            None => (req.session, own, &[][..], self.tightens_only),
        };
        let rules = [inner, &self.rules, &self.turn_grants.now()].concat();
        let mut delegate = Delegate::new(session, mode, &rules);
        delegate.tightens_only = tightens_only;
        let mut relayed = req.for_delegate(delegate);
        relayed.session = &self.parent_session;
        if let Some(why) = self.no_one_to_ask {
            if relayed.attendance != Attendance::Unattended {
                relayed.attendance = Attendance::NoOneToAsk(why);
            }
        }
        self.parent.decide(&relayed).await
    }
}

impl base::interface::permission::PathDenials for DelegateRelay {
    fn denial(
        &self,
        tool: &str,
        cwd: &std::path::Path,
        extra: &[base::permission::PermissionRule],
    ) -> Option<PathDenial> {
        self.parent_denials
            .as_ref()?
            .denial(tool, cwd, &[extra, &self.rules].concat())
    }

    fn denied_read_paths(
        &self,
        cwd: &std::path::Path,
        extra: &[base::permission::PermissionRule],
    ) -> Vec<std::path::PathBuf> {
        self.parent_denials
            .as_ref()
            .map(|parent| parent.denied_read_paths(cwd, &[extra, &self.rules].concat()))
            .unwrap_or_default()
    }
}

/// A delegate's questions, put to the parent's host: registered in the
/// parent's pending table and emitted on the parent's channel, the pair the
/// parent's own questions use, so `session.respondToPrompt` answers them with
/// no plumbing of their own. The parent's input demultiplexer takes the answer
/// ahead of turn dispatch, so it lands even while the parent's turn is blocked
/// in the call that spawned the delegate. How the question ended goes out on
/// the parent's channel too, as the parent's own would.
///
/// A parent that is a delegate itself has no host watching its channel; its
/// delegates' questions go on up the way its own do, each level adding its
/// `[sub-agent <id>]`. The question keeps naming the session that asked, the
/// deepest; the task it carries is the outermost delegate's, the one task of
/// the watched session it runs under.
pub(crate) struct ParentElicitation {
    pub(crate) delegate_id: String,
    pub(crate) route: QuestionRoute,
    /// Shown as waiting while a question of the delegate's is open.
    pub(crate) task: Option<Arc<base::context::RunningTask>>,
}

pub(crate) enum QuestionRoute {
    /// The parent is the session its host watches.
    Channel {
        events: runtime::agent::EventSender,
        pending: runtime::agent::PendingPermissions,
        mcp: Option<runtime::elicitation::PendingMcpAnswers>,
    },
    /// The parent is a delegate: how it asks its own questions.
    Upstream(Arc<dyn Elicitation>),
}

#[async_trait]
impl Elicitation for ParentElicitation {
    async fn ask(&self, request: ElicitRequest) -> ElicitOutcome {
        self.put(request, None)
            .await
            .unwrap_or_else(|| ElicitOutcome::declined("the question was withdrawn"))
    }

    async fn ask_within(
        &self,
        request: ElicitRequest,
        within: Option<std::time::Duration>,
    ) -> Option<ElicitOutcome> {
        self.put(request, within).await
    }

    fn can_clarify(&self) -> bool {
        false
    }
}

impl ParentElicitation {
    async fn put(
        &self,
        mut request: ElicitRequest,
        within: Option<std::time::Duration>,
    ) -> Option<ElicitOutcome> {
        let asking = request
            .agent_session_id
            .get_or_insert_with(|| self.delegate_id.clone())
            .clone();
        let (tool_name, paths, origin, tool_use_id) = match &request.kind {
            ElicitKind::Authorization {
                tool_name,
                paths,
                origin,
                tool_use_id,
            } => (tool_name, paths, origin, tool_use_id),
            ElicitKind::McpServer { .. } => return self.put_mcp(request, within).await,
            _ => {
                return Some(ElicitOutcome::declined(
                    "a sub-agent can put only permission questions and its MCP servers' \
                     questions to the person, through its parent session",
                ))
            }
        };
        let _waiting = Waiting::begin(self.task.as_deref(), request.id.clone());
        let message = format!("[sub-agent {}] {}", self.delegate_id, request.message);
        let (events, pending) = match &self.route {
            QuestionRoute::Upstream(upstream) => {
                let mut request = request.clone();
                request.message = message;
                return upstream.ask_within(request, within).await;
            }
            QuestionRoute::Channel {
                events, pending, ..
            } => (events, pending),
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut open =
            runtime::elicitation::OpenPrompt::register(&request.id, pending, tx, events.clone());
        let prompt = base::event::AgentEvent::PermissionPrompt {
            prompt_id: request.id.clone(),
            tool_name: tool_name.clone(),
            message,
            paths: paths.clone(),
            turn_id: String::new(),
            tool_use_id: tool_use_id.clone(),
            task_id: self.task.as_ref().map(|task| task.task_id.clone()),
            agent_session_id: Some(asking),
            origin: origin.clone(),
            permit_always: request.options.iter().any(|o| o.key == "permit_always"),
        };
        if events.send(prompt).is_err() {
            return Some(ElicitOutcome::declined(format!(
                "the parent session closed before it could answer. Original prompt: {}",
                request.message
            )));
        }
        Some(match open.wait(rx, within).await? {
            Ok(decision) => ElicitOutcome::answered(&decision),
            Err(_) => ElicitOutcome::declined("permission request closed without an answer"),
        })
    }
}

impl ParentElicitation {
    async fn put_mcp(
        &self,
        mut request: ElicitRequest,
        within: Option<std::time::Duration>,
    ) -> Option<ElicitOutcome> {
        let _waiting = Waiting::begin(self.task.as_deref(), request.id.clone());
        request.message = format!("[sub-agent {}] {}", self.delegate_id, request.message);
        let asking = request.agent_session_id.clone();
        match &self.route {
            QuestionRoute::Upstream(upstream) => upstream.ask_within(request, within).await,
            QuestionRoute::Channel {
                events,
                mcp: Some(pending),
                ..
            } => {
                runtime::elicitation::McpAsk {
                    events,
                    pending,
                    task_id: self.task.as_ref().map(|task| task.task_id.clone()),
                    agent_session_id: asking,
                }
                .ask(request, within)
                .await
            }
            QuestionRoute::Channel { mcp: None, .. } => Some(ElicitOutcome::declined(
                "the parent session's host does not answer MCP servers' questions",
            )),
        }
    }
}

/// The delegate's task shown as waiting on a question, until the ask ends
/// however it ends.
struct Waiting<'a> {
    task: Option<&'a base::context::RunningTask>,
    prompt_id: String,
}

impl<'a> Waiting<'a> {
    fn begin(task: Option<&'a base::context::RunningTask>, prompt_id: String) -> Self {
        if let Some(task) = task {
            task.begin_waiting(&prompt_id);
        }
        Self { task, prompt_id }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Some(task) = self.task {
            task.end_waiting(&self.prompt_id);
        }
    }
}

/// A delegate's grants. An answer the person gave is kept by the parent,
/// where it lasts as long as it would have here. A turn's grant — a skill's
/// `allowed-tools` — stays with the delegate, for its own calls until its turn
/// ends. A delegate clears nothing of its parent's.
pub(crate) struct ParentGrants {
    pub(crate) parent: Arc<dyn PermissionGrants>,
    pub(crate) turn: Arc<TurnGrants>,
    /// The parent's permission, which judges the narrow-only turn grants
    /// kept here.
    pub(crate) judge: PermissionSet,
}

#[async_trait]
impl PermissionGrants for ParentGrants {
    async fn grant(&self, grant: base::interface::permission::Grant) -> Result<(), GrantError> {
        match grant.scope {
            GrantScope::Turn => {
                self.judge.admits(&grant)?;
                self.turn.add(grant_rule(grant));
                Ok(())
            }
            _ => self.parent.grant(grant).await,
        }
    }
    fn clear(&self, scope: GrantScope) {
        if scope == GrantScope::Turn {
            self.turn.clear();
        }
    }
}

#[derive(Default)]
pub(crate) struct TurnGrants(std::sync::RwLock<Vec<base::permission::PermissionRule>>);

impl TurnGrants {
    fn now(&self) -> Vec<base::permission::PermissionRule> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn add(&self, rule: base::permission::PermissionRule) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).push(rule);
    }
    fn clear(&self) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// A grant as the allow rule it is, matched as a `settings.json` rule's
/// content is.
pub(crate) fn grant_rule(
    grant: base::interface::permission::Grant,
) -> base::permission::PermissionRule {
    base::permission::PermissionRule {
        source: base::permission::RuleSource::Command,
        behavior: base::permission::RuleBehavior::Allow,
        tool_name: grant.tool_name,
        rule_content: grant.content,
    }
}
