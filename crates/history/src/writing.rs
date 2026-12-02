//! The sessions an engine in this process is writing. The writer lock
//! (`lock`) keeps another process off a session's log but is shared by every
//! holder in this one, so it cannot tell a pool bringing a session back from
//! a sub-agent that is still writing it; this can.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

static WRITING: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);

fn writing() -> MutexGuard<'static, HashMap<String, usize>> {
    WRITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// An engine of this process writing `session`'s log, for as long as this
/// lives.
#[derive(Debug)]
pub struct Writing {
    session: String,
}

impl Writing {
    pub fn enter(session: &str) -> Self {
        *writing().entry(session.to_string()).or_default() += 1;
        Self {
            session: session.to_string(),
        }
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        let mut writing = writing();
        if let Some(n) = writing.get_mut(&self.session) {
            *n -= 1;
            if *n == 0 {
                writing.remove(&self.session);
            }
        }
    }
}

/// Whether an engine of this process is writing `session`'s log.
pub fn is_written(session: &str) -> bool {
    writing().contains_key(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_written_while_any_of_its_writers_lives() {
        let first = Writing::enter("s-writing-test");
        let second = Writing::enter("s-writing-test");
        drop(first);
        assert!(is_written("s-writing-test"));
        drop(second);
        assert!(!is_written("s-writing-test"));
    }
}
