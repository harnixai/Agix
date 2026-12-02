//! 回合模块的测试，按被测的职责分文件。

mod attachments;
mod budget_directive;
#[cfg(feature = "coding")]
mod checkpoints;
mod dangling_tool_use;
mod extract_memories;
mod host_runner;
#[cfg(feature = "coding")]
mod inline_commands;
mod model_failure;
mod prompt_assembly;
mod recovery;
mod skills_text;
mod support;
mod tool_batch;
#[cfg(feature = "coding")]
mod tool_defs_golden;
mod tool_exec;
mod tool_result_content;
mod turn_loop;
mod turn_state;
#[cfg(feature = "coding")]
mod write_landing;
