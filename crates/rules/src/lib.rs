//! Permission rule language and command/path analysis — rule parsing and
//! matching, shell command splitting, path and URL rules, write scope. Shared
//! by the permission engine, hooks, MCP and the coding tools, none of which
//! but the engine needs the engine itself.

pub mod dangerous;
mod dangerous_variable;
pub mod error;
pub mod invocation;
pub mod path_guard;
pub mod path_rule;
pub mod path_safety;
pub mod rule;
pub mod rule_string;
pub mod ruleset;
pub mod shadow;
pub mod shell;
pub mod url_rule;
pub mod write_scope;
