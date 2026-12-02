//! The permission pipeline's guards (D1 PERM-*).
//!
//! PERM-1 (with D5 A1): a tool answers the permission engine with one set of
//! facts per call; the trait has nothing else on its permission surface, and
//! no production code keeps a function by the names of the answers it
//! replaced.
//! PERM-2: a call is decided by the engine's policy, or relayed to a parent's
//! by a delegate; no other policy stands between a call and the rules.
//! PERM-3: a call is let through by the policy, or by the person the runtime
//! asked — nowhere else builds a `PermissionOutcome::Permit`.
//! PERM-4: whether anyone attends a session is read in one place; everything
//! else is handed the attendance, and a command the profile its approval
//! names. A scene's `interactive` is only the default the builder resolves
//! the session's attendance from, and whether a session names itself is
//! decided where its own `auto_name` is read.
//! PERM-5: only the shell's confinement, the engine's own processes and the
//! confinement report confine a process; the backends implement `confine`
//! and call nothing.
//! PERM-6: neither the permission engine nor a delegate's relay makes up a
//! tool context; they judge with the one the call runs with.
//! PERM-7: the permission engine does not reach the machine.
//! PERM-8: the decision matrix names every `Stage` the policy can refuse or
//! ask at, and its stage test reaches each one.

use std::collections::BTreeSet;

use guards::allow::{self, Finding};
use guards::scan::{self, Callee};
use guards::{par_flat_map, ws, Hit, SourceFile, View};

const MATRIX: &str = "crates/tools/tests/decision_matrix.rs";
const POLICY_DIR: &str = "crates/permissions/src/policy/";

/// `file::function` around `hit`, or `file` at its top level.
fn place(f: &SourceFile, hit: &Hit) -> String {
    let around = scan::fns(f, View::Prod)
        .into_iter()
        .filter(|func| func.hit.line <= hit.line && hit.line < func.hit.line + func.lines)
        .max_by_key(|func| func.hit.line);
    match around {
        Some(func) => format!("{}::{}", f.rel, func.qual),
        None => f.rel.clone(),
    }
}

const TOOL_TRAIT: &str = "crates/core/src/interface/tool/mod.rs";

const TOOL_METHODS: &[&str] = &[
    "name",
    "description",
    "spec",
    "input_schema",
    "guide",
    "call_traits",
    "permission_facts",
    "validate_input",
    "call",
];

const REPLACED_BY_FACTS: &[&str] = &[
    "check_permissions",
    "accept_edits_allows",
    "permission_match_content",
];

#[test]
fn the_tool_trait_is_exactly_its_nine_methods() {
    let tool = scan::traits(ws().file(TOOL_TRAIT), View::Prod)
        .into_iter()
        .find(|t| t.name == "Tool")
        .unwrap_or_else(|| panic!("[permissions::PERM-1] no `trait Tool` in {TOOL_TRAIT}"));
    let mut actual = tool.items.clone();
    actual.sort();
    let mut expected: Vec<String> = TOOL_METHODS.iter().map(|m| m.to_string()).collect();
    expected.sort();
    assert_eq!(
        actual, expected,
        "[permissions::PERM-1] `trait Tool` must have exactly D1 §2.1's nine methods: what a \
         call means to the permission engine is `permission_facts`, nothing beside it"
    );
}

#[test]
fn no_production_code_keeps_the_answers_facts_replaced() {
    let found: Vec<String> = par_flat_map(ws().production(), |f| {
        scan::fns(f, View::Prod)
            .into_iter()
            .filter(|func| {
                let name = func.qual.rsplit("::").next().unwrap_or(&func.qual);
                REPLACED_BY_FACTS.contains(&name)
            })
            .map(|func| format!("{}: {}", func.hit, func.qual))
            .collect()
    });
    assert!(
        found.is_empty(),
        "[permissions::PERM-1] functions named after the answers `permission_facts` replaced — \
         state the call's subject and reach there instead:\n{}",
        found.join("\n")
    );
}

const POLICIES: &[(&str, &str)] = &[
    (
        "crates/permissions/src/policy/mod.rs::Policy",
        "the engine's policy: rules, modes, the managed layer",
    ),
    (
        "crates/agents/src/agent_tool/permission.rs::DelegateRelay",
        "a delegate's calls, handed to its parent's policy",
    ),
    (
        "crates/runtime/src/agent/turn/host_runner.rs::WithRules",
        "a host call's own rules, handed to the session's policy as a delegation's",
    ),
    (
        "crates/assembly/src/units/permissions/live.rs::LaterManaged",
        "the managed layer's refusals since a session was built, then the session's own `Policy`",
    ),
    (
        "crates/core/src/interface/permission/permit_all.rs::PermitAll",
        "a build without the permission engine: a hook's block, the tool's refusal, the \
         host's policy and a delegation's rules still refuse the call",
    ),
];

#[test]
fn only_the_policy_and_the_delegate_relay_decide_a_call() {
    let found = par_flat_map(ws().production(), |f| {
        scan::impls(f, View::Prod)
            .into_iter()
            .filter(|imp| {
                imp.trait_path
                    .as_ref()
                    .is_some_and(|t| t.last().is_some_and(|s| s == "PermissionPolicy"))
            })
            .map(|imp| Finding {
                key: format!("{}::{}", f.rel, imp.self_ty),
                hit: imp.hit,
            })
            .collect()
    });
    allow::check(
        "permissions::POLICIES",
        found,
        POLICIES,
        "add rules to `permissions::policy::Policy`, or hand the call to it the way          `DelegateRelay` does",
    );
}

const MAKES_A_CONTEXT: &[(&str, &str)] = &[];

#[test]
fn the_policy_and_the_relay_judge_with_the_calls_own_context() {
    let found = par_flat_map(ws().production(), |f| {
        if !(f.rel.starts_with("crates/permissions/") || f.rel.starts_with("crates/agents/")) {
            return Vec::new();
        }
        scan::calls(f, View::Prod)
            .into_iter()
            .filter(|call| {
                matches!(&call.callee, Callee::Path(p)
                    if p.ends_with(&["ToolContext".into(), "new".into()])
                        || p.last().is_some_and(|s| s == "tool_context_for_test"))
            })
            .map(|call| Finding {
                key: place(f, &call.hit),
                hit: call.hit,
            })
            .collect()
    });
    allow::check(
        "permissions::MAKES_A_CONTEXT",
        found,
        MAKES_A_CONTEXT,
        "judge with `PermissionRequest::ctx`, the context the call runs with",
    );
}

const PERMITS: &[(&str, &str)] = &[
    (
        "crates/permissions/src/policy/**",
        "the policy, which is where a call is let through",
    ),
    (
        "crates/runtime/src/agent/turn/tool_permission.rs::permitted_by_person",
        "the answering step: the person the runtime asked approved the call, or typed the \
         plugin command it is",
    ),
    (
        "crates/core/src/interface/permission/permit_all.rs::PermitAll::decide",
        "a build without the permission engine, once nothing that reaches a policy as data \
         refused the call",
    ),
];

#[test]
fn only_the_policy_and_the_person_asked_let_a_call_through() {
    let found = par_flat_map(ws().production(), |f| {
        scan::expr_paths(f, View::Prod)
            .into_iter()
            .filter(|(segments, _)| {
                segments.ends_with(&["PermissionOutcome".into(), "Permit".into()])
            })
            .map(|(_, hit)| Finding {
                key: if f.rel.starts_with(POLICY_DIR) {
                    format!("{POLICY_DIR}**")
                } else {
                    place(f, &hit)
                },
                hit,
            })
            .collect()
    });
    allow::check(
        "permissions::PERMITS",
        found,
        PERMITS,
        "let `permissions::policy::Policy` decide the call, or answer its question in the \
         runtime's answering step",
    );
}

const READS_UNATTENDED: &[(&str, &str)] = &[(
    "crates/runtime/src/agent/turn/tool_env.rs::attendance_of",
    "the attendance of a session's calls, worked out once per call",
)];

#[test]
fn attendance_is_read_in_one_place_and_handed_on() {
    let found = par_flat_map(ws().production(), |f| {
        scan::field_accesses(f, View::Prod)
            .into_iter()
            .filter(|access| access.name == "unattended" && !access.write)
            .map(|access| Finding {
                key: place(f, &access.hit),
                hit: access.hit,
            })
            .collect()
    });
    allow::check(
        "permissions::READS_UNATTENDED",
        found,
        READS_UNATTENDED,
        "read `ToolContext::attendance` or `PermissionRequest::attendance` instead",
    );
}

const READS_INTERACTIVE: &[(&str, &str)] = &[
    (
        "crates/runtime/src/agent/builder/build/resolve.rs::Builder::resolve",
        "the session's attendance, resolved once against its scene's default",
    ),
    (
        "crates/assembly/src/session_pool/facade/doctor.rs::SessionPool::unattended_scene_ids",
        "doctor reports the scenes whose sessions are unattended unless they say otherwise",
    ),
    (
        "crates/scene/src/declarative.rs::DeclaredScene::parse",
        "a declared scene's `interactive`, read off its file",
    ),
];

#[test]
fn a_scenes_interactive_is_only_the_default_of_a_sessions_attendance() {
    let found = par_flat_map(ws().production(), |f| {
        scan::field_accesses(f, View::Prod)
            .into_iter()
            .filter(|access| access.name == "interactive" && !access.write)
            .map(|access| Finding {
                key: place(f, &access.hit),
                hit: access.hit,
            })
            .collect()
    });
    allow::check(
        "permissions::READS_INTERACTIVE",
        found,
        READS_INTERACTIVE,
        "read the session's attendance (`HostContracts::attended`, `ScenePromptContext::attended`, \
         `SessionEnv::unattended`) instead of its scene's default",
    );
}

const NAMES_SESSIONS: &[(&str, &str)] = &[(
    "crates/assembly/src/session_pool/parts/specs.rs::SessionSpec::naming_prompt",
    "the session's own `auto_name` before its scene's naming prompt",
)];

#[test]
fn a_session_is_named_only_where_its_auto_name_is_read() {
    let found = par_flat_map(ws().production(), |f| {
        scan::calls(f, View::Prod)
            .into_iter()
            .filter(|c| matches!(&c.callee, Callee::Method(m) if m == "session_name_prompt"))
            .map(|c| Finding {
                key: place(f, &c.hit),
                hit: c.hit,
            })
            .collect()
    });
    allow::check(
        "permissions::NAMES_SESSIONS",
        found,
        NAMES_SESSIONS,
        "ask `SessionSpec::naming_prompt`, which honors the session's `auto_name`",
    );
}

const ENGINE_EXEC: &str = "crates/core/src/engine_exec.rs";

const CONFINES: &[(&str, &str)] = &[
    (
        "crates/tools/src/bash/sandbox.rs::confine_shell",
        "the command a shell-running tool spawns",
    ),
    (
        "crates/core/src/engine_exec.rs",
        "the engine's own git and helpers",
    ),
    (
        "crates/assembly/src/session_pool/facade/host_exec.rs::SessionPool::host_exec",
        "`exec.run`: the embedder's own command, under the policy its request names",
    ),
    (
        "crates/core/src/interface/exec/sandbox.rs::ConfinementReport::probe",
        "what the session's sandbox holds a command to, found once",
    ),
];

#[test]
fn only_the_sandbox_its_callers_and_the_report_confine_a_process() {
    let found = par_flat_map(ws().production(), |f| {
        scan::calls(f, View::Prod)
            .into_iter()
            .filter(|call| matches!(&call.callee, Callee::Method(m) if m == "confine"))
            .map(|call| Finding {
                key: match f.rel.as_str() {
                    rel @ ENGINE_EXEC => rel.to_string(),
                    _ => place(f, &call.hit),
                },
                hit: call.hit,
            })
            .collect()
    });
    allow::check(
        "permissions::CONFINES",
        found,
        CONFINES,
        "confine through `tools::bash::confine_shell`, or read the session's \
         `ConfinementReport` instead of probing the sandbox",
    );
}

#[test]
fn the_permission_engine_does_not_reach_the_machine() {
    let reaches: Vec<String> = ws()
        .package("permissions")
        .deps
        .iter()
        .filter(|d| d.name == "platform")
        .map(|d| format!("{:?}", d.kind))
        .collect();
    assert!(
        reaches.is_empty(),
        "[permissions::PERM-7] permissions depends on platform ({reaches:?}): judge with the \
         context the request brings, and in-process providers when it brings none"
    );
}

#[test]
fn every_stage_appears_in_the_decision_matrix() {
    let variants = scan::enum_variants(ws(), "base", "Stage");
    let named: BTreeSet<String> = scan::paths(ws().file(MATRIX), View::Full)
        .into_iter()
        .filter_map(|(segments, _)| match segments.as_slice() {
            [.., ty, variant] if ty == "Stage" => Some(variant.clone()),
            _ => None,
        })
        .collect();
    let missing: Vec<&String> = variants.iter().filter(|v| !named.contains(*v)).collect();
    assert!(
        missing.is_empty(),
        "[permissions::PERM-8] `base` `Stage` variants no call in {MATRIX} reaches: \
         {missing:?} — add a case for each to `every_stage_of_the_policy_is_reached`"
    );
}
