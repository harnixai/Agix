//! 内置场景、内建命令与内置 skill 的说明的中英两版：`scene.list`、`commands.list` 里这些条目多一个
//! `descriptions`，宿主按界面语言挑。只给宿主看；模型看到的 skill 列表不随它变。

use std::collections::BTreeMap;

/// One description in each language the host interface ships, keyed by
/// locale: `en`, `zh-CN`.
pub type Descriptions = BTreeMap<String, String>;

/// Each built-in description as the code writes it, with its English and
/// Chinese forms; the one the code writes is one of the two, word for word.
const TABLE: &[(&str, &str)] = &[
    (
        "Coding — a general-purpose coding agent with the full tool set",
        "编程场景 — 完整工具权限的通用编程 Agent",
    ),
    (
        "Minimal coding — nine resident tools and a few lines of prompt",
        "最小编码场景 — 九个常驻工具与几行提示词",
    ),
    (
        "Harnix host session — the common tools and a lean prompt, for the host to add its own tools to",
        "Harnix 宿主会话 — 常用工具集与精简提示词，宿主在其上加自己的工具",
    ),
    ("List all available slash commands", "列出所有可用的斜杠命令"),
    ("List all available skills", "列出所有可用的 skill"),
    ("Clear the current session context", "清空当前会话的上下文"),
    ("Trigger context compaction now", "立即压缩上下文"),
    (
        "Show the tokens and calls this session has spent",
        "显示本会话已用的 token 与调用次数",
    ),
    (
        "Review changed code for reuse, quality, and efficiency; then fix what's found.",
        "检视改动代码的复用、质量与效率，并修掉发现的问题。",
    ),
    (
        "Verify a change does what it should by running the app and exercising the new path.",
        "运行应用、走一遍新路径，确认改动做到了该做的事。",
    ),
    (
        "Diagnose a bug or failing test by gathering evidence before forming a hypothesis.",
        "先收集证据再提出假设，诊断缺陷或失败的测试。",
    ),
    (
        "Plan a sweeping mechanical change (rename, refactor, migration) and run it in parallel worktree-isolated agents.",
        "规划一次大范围的机械性改动（改名、重构、迁移），由多个各自隔离在 worktree 里的 Agent 并行完成。",
    ),
    (
        "When you're not making progress: stop, write down what you know, what you've tried, what you'd try next, and ask the user for direction.",
        "没有进展时：停下来，写下已知的、试过的、下一步想试的，再请用户指明方向。",
    ),
    (
        "Run a prompt or task on a recurring interval (poll status / monitor process).",
        "按固定间隔反复运行一个提示或任务（轮询状态、监视进程）。",
    ),
    (
        "Save a fact / preference / decision to cross-session memory.",
        "把一条事实、偏好或决定存入跨会话记忆。",
    ),
    (
        "Turn a recently-executed workflow into a reusable SKILL.md.",
        "把刚执行过的流程整理成可复用的 SKILL.md。",
    ),
    (
        "Make a precise edit to settings.json (permissions / hooks / mcp.servers) with backup.",
        "精确修改 settings.json（permissions / hooks / mcp.servers），先做备份。",
    ),
    (
        "Guide the user through initializing a new AGENTS.md file for a project.",
        "引导用户为项目初始化一份新的 AGENTS.md。",
    ),
    (
        "Review pending code changes for security vulnerabilities and report findings.",
        "检视待提交的代码改动里的安全漏洞，并报告发现。",
    ),
    (
        "Rename the current conversation session with a descriptive title.",
        "给当前会话改一个能说明内容的名字。",
    ),
    (
        "Detect and import configuration from Claude Code, Codex, or Cursor into this project's AGENTS.md, skills and rules.",
        "检测 Claude Code、Codex 或 Cursor 的配置，并导入本项目的 AGENTS.md、skill 与规则。",
    ),
];

/// Both forms of `description` when it is a built-in one as the code writes
/// it; `None` for anything a user, project, plugin or host wrote.
pub(crate) fn of(description: &str) -> Option<Descriptions> {
    TABLE
        .iter()
        .find(|(en, zh)| *en == description || *zh == description)
        .map(|(en, zh)| {
            Descriptions::from([
                ("en".to_string(), en.to_string()),
                ("zh-CN".to_string(), zh.to_string()),
            ])
        })
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "skills")]
    fn bundled_skill_descriptions() -> Vec<String> {
        skills::bundled::bundled_skills()
            .into_iter()
            .map(|s| s.description)
            .collect()
    }

    #[cfg(not(feature = "skills"))]
    fn bundled_skill_descriptions() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn every_built_in_description_has_both_forms() {
        let layout = base::paths::Layout::default();
        let scenes =
            ["code", "harnix", "mini"].map(|id| scene::builtin(id, &layout).expect(id).description);
        let commands = base::command::BUILTIN_COMMANDS
            .iter()
            .map(|(_, description)| description.to_string());
        let skills = bundled_skill_descriptions();
        let missing: Vec<String> = scenes
            .into_iter()
            .chain(commands)
            .chain(skills)
            .filter(|d| super::of(d).is_none())
            .collect();
        assert_eq!(
            missing,
            Vec::<String>::new(),
            "add each to TABLE in both languages"
        );
    }
}
