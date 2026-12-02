//! FRONTMATTER-1: what a SKILL.md or an agent type's file can say is done
//! by something. Every field of `SkillEntry` and `AgentTypeDefinition` is
//! read, outside the parser and the copies between catalog types, where its
//! entry in `READERS` says — or is listed in `PARSE_ONLY` with why nothing
//! acts on it and how the author is told. A field added to either struct
//! fails here until one of the two lists names it.

use std::collections::BTreeSet;

use guards::allow;
use guards::{scan, ws, Hit, SourceFile, View};

const STRUCTS: &[(&str, &str)] = &[
    ("SkillEntry", "crates/core/src/skill.rs"),
    ("AgentTypeDefinition", "crates/core/src/agent_type.rs"),
];

const SKILL_TOOL: &str = "crates/skills/src/tool.rs";
const AGENT_TOOL: &str = "crates/agents/src/agent_tool";

/// `struct.field`, and the `file::function` that acts on it.
const READERS: &[(&str, &str)] = &[
    (
        "SkillEntry.name",
        "crates/runtime/src/agent/turn/prompt.rs::Agent::build_skills_text",
    ),
    (
        "SkillEntry.description",
        "crates/runtime/src/agent/turn/prompt.rs::Agent::build_skills_text",
    ),
    (
        "SkillEntry.when_to_use",
        "crates/runtime/src/agent/turn/prompt.rs::Agent::build_skills_text",
    ),
    (
        "SkillEntry.source",
        "skills/src/tool.rs::expand_for_invocation",
    ),
    (
        "SkillEntry.tier",
        "crates/skills/src/manager.rs::SkillManager::reload_skill",
    ),
    (
        "SkillEntry.path",
        "skills/src/tool.rs::expand_for_invocation",
    ),
    (
        "SkillEntry.argument_hint",
        "crates/runtime/src/commands.rs::CommandRegistry::argument_hint",
    ),
    (
        "SkillEntry.allowed_tools",
        "skills/src/tool.rs::allowed_tool_names",
    ),
    (
        "SkillEntry.disallowed_tools",
        "skills/src/tool.rs::SkillTool::fork",
    ),
    (
        "SkillEntry.arguments",
        "skills/src/tool.rs::expand_for_invocation",
    ),
    ("SkillEntry.context", "skills/src/tool.rs::SkillTool::call"),
    ("SkillEntry.agent", "skills/src/tool.rs::SkillTool::fork"),
    (
        "SkillEntry.background",
        "skills/src/tool.rs::SkillTool::fork",
    ),
    (
        "SkillEntry.disable_model_invocation",
        "skills/src/tool.rs::SkillTool::call",
    ),
    (
        "SkillEntry.user_invocable",
        "crates/runtime/src/commands.rs::skill_as_command",
    ),
    (
        "SkillEntry.paths",
        "crates/skills/src/manager.rs::SkillManager::activate_conditional_skills_for_paths",
    ),
    (
        "SkillEntry.files",
        "crates/skills/src/bundled_files.rs::build_bundled_files_injection",
    ),
    (
        "AgentTypeDefinition.name",
        "agent_tool/catalog.rs::merge_agent_types",
    ),
    (
        "AgentTypeDefinition.source",
        "agent_tool/settings.rs::apply_agent_type_overrides",
    ),
    (
        "AgentTypeDefinition.description",
        "agent_tool/catalog.rs::describe_agent_types",
    ),
    (
        "AgentTypeDefinition.allowed_tools",
        "agent_tool/settings.rs::delegate_selector",
    ),
    (
        "AgentTypeDefinition.disallowed_tools",
        "agent_tool/settings.rs::delegate_selector",
    ),
    (
        "AgentTypeDefinition.model",
        "agent_tool/resolve.rs::Delegator::own_route",
    ),
    (
        "AgentTypeDefinition.provider",
        "agent_tool/resolve.rs::Delegator::own_route",
    ),
    (
        "AgentTypeDefinition.permission_mode",
        "agent_tool/resolve.rs::Delegator::relay",
    ),
    (
        "AgentTypeDefinition.effort",
        "agent_tool/settings.rs::apply_agent_type_overrides",
    ),
    (
        "AgentTypeDefinition.max_turns",
        "agent_tool/settings.rs::apply_agent_type_overrides",
    ),
    (
        "AgentTypeDefinition.skills",
        "agent_tool/build.rs::Delegator::opening_prompt",
    ),
    (
        "AgentTypeDefinition.mcp_servers",
        "agent_tool/resolve.rs::Delegator::mcp_granted_to",
    ),
    (
        "AgentTypeDefinition.scene",
        "agent_tool/resolve.rs::Delegator::scene_for_subagent",
    ),
    (
        "AgentTypeDefinition.system_prompt",
        "agent_tool/build.rs::typed_prompt",
    ),
];

/// Where a field is filled or copied, which is not acting on it.
const NOT_A_READER: &[&str] = &[
    "crates/prompt-files/src/lib.rs::parse_skill_file",
    "crates/prompt-files/src/lib.rs::set_frontmatter_key",
    "crates/prompt-files/src/lib.rs::warn_unsupported",
    "crates/skills/src/catalog.rs::to_entry",
    "crates/skills/src/manager.rs::SkillInfo::from",
    "crates/agents/src/agent_tool/catalog.rs::parse_agent_type_file",
];

/// `struct.field` nothing acts on, and why.
const PARSE_ONLY: &[(&str, &str)] = &[
    (
        "SkillEntry.model",
        "a skill's model override is not applied; the parser warns where a SKILL.md sets it",
    ),
    (
        "SkillEntry.effort",
        "a skill's effort override is not applied; the parser warns where a SKILL.md sets it",
    ),
    (
        "SkillEntry.version",
        "metadata the skill's author keeps; it asks nothing of the engine",
    ),
];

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

fn fields() -> Vec<String> {
    let mut out = Vec::new();
    for (name, file) in STRUCTS {
        let found = scan::structs(ws().file(file), View::Prod)
            .into_iter()
            .find(|s| s.name == *name)
            .unwrap_or_else(|| panic!("no struct {name} in {file}"));
        for field in found.fields {
            if let Some(f) = field.name {
                out.push(format!("{name}.{f}"));
            }
        }
    }
    out
}

/// A short form names its crate's directory: `skills/src/...` under
/// `crates/`, `agent_tool/...` under the agents crate's.
fn expand(place: &str) -> String {
    if let Some(rest) = place.strip_prefix("skills/src/tool.rs") {
        return format!("{SKILL_TOOL}{rest}");
    }
    if let Some(rest) = place.strip_prefix("agent_tool/") {
        return format!("{AGENT_TOOL}/{rest}");
    }
    place.to_string()
}

#[test]
fn every_frontmatter_field_is_acted_on_or_listed() {
    let fields = fields();
    allow::non_vacuous("frontmatter::fields", fields.len(), 30);
    let listed: BTreeSet<&str> = READERS
        .iter()
        .map(|(k, _)| *k)
        .chain(PARSE_ONLY.iter().map(|(k, _)| *k))
        .collect();
    let mut problems = Vec::new();
    for key in &fields {
        if !listed.contains(key.as_str()) {
            problems.push(format!(
                "{key} is in neither READERS nor PARSE_ONLY: name the function that acts on \
                 it, or say in PARSE_ONLY why nothing does and how the author is told"
            ));
        }
    }
    for key in &listed {
        if !fields.iter().any(|f| f == key) {
            problems.push(format!(
                "{key} is listed, but no such field exists any more"
            ));
        }
    }
    for (key, reader) in READERS {
        let field = key.split('.').nth(1).unwrap_or_default();
        let reader = expand(reader);
        if NOT_A_READER.contains(&reader.as_str()) {
            problems.push(format!(
                "{key}: {reader} fills or copies the field; name what acts on it"
            ));
            continue;
        }
        let (file, _) = reader.split_once("::").unwrap_or((&reader, ""));
        let reads = scan::field_accesses(ws().file(file), View::Prod)
            .into_iter()
            .filter(|a| a.name == field && !a.write)
            .any(|a| place(ws().file(file), &a.hit) == reader);
        if !reads {
            problems.push(format!("{key}: {reader} does not read `.{field}`"));
        }
    }
    assert!(
        problems.is_empty(),
        "[frontmatter::FRONTMATTER-1] {} problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}
