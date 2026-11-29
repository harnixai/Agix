//! What the tool calls of one round asked of the turn they ran in: a
//! `PostToolUse` hook that discontinues it, or a tool whose result ends it.
//! Shared by every call of the round and read once the round's results are
//! all written.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Debug, Default)]
pub(crate) struct RoundEnd {
    discontinued: AtomicBool,
    ended_by_tool: Mutex<Option<Option<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ending {
    Discontinued,
    EndedByTool(Option<String>),
}

impl RoundEnd {
    pub(crate) fn discontinue(&self) {
        self.discontinued.store(true, Ordering::Relaxed);
    }

    /// The first tool to ask keeps its message.
    pub(crate) fn end_by_tool(&self, message: Option<String>) {
        let mut ended = self.ended_by_tool.lock().unwrap_or_else(|e| e.into_inner());
        ended.get_or_insert(message);
    }

    /// A hook's word over a tool's: the hook is the project's, and
    /// `stopped_by_hook` is what it is owed.
    pub(crate) fn ending(&self) -> Option<Ending> {
        if self.discontinued.load(Ordering::Relaxed) {
            return Some(Ending::Discontinued);
        }
        self.ended_by_tool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(Ending::EndedByTool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_outranks_a_tool_and_the_first_tool_keeps_its_message() {
        let end = RoundEnd::default();
        assert_eq!(end.ending(), None);
        end.end_by_tool(Some("first".into()));
        end.end_by_tool(Some("second".into()));
        assert_eq!(
            end.ending(),
            Some(Ending::EndedByTool(Some("first".into())))
        );
        end.discontinue();
        assert_eq!(end.ending(), Some(Ending::Discontinued));
    }
}
