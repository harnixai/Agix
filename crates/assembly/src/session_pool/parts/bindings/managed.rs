//! The deployment's managed settings layer as a pool holds it: where it is
//! read from, and what it said last, replaced when `config.reload` reads it
//! again.

use std::path::PathBuf;

/// Where this pool looks for the deployment's managed settings, whether the
/// file has to be there, and what it found last: applied on top of every
/// settings it loads. Read at start and again on every `config.reload`.
pub(in crate::session_pool) struct ManagedLayer {
    pub(super) path: PathBuf,
    pub(super) required: bool,
    settings: std::sync::RwLock<Option<base::permission::ManagedSettings>>,
}

impl ManagedLayer {
    pub(in crate::session_pool) fn new(
        path: PathBuf,
        required: bool,
        settings: Option<base::permission::ManagedSettings>,
    ) -> Self {
        Self {
            path,
            required,
            settings: std::sync::RwLock::new(settings),
        }
    }

    pub(in crate::session_pool) fn current(&self) -> Option<base::permission::ManagedSettings> {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Hold `now`, what a read of the file found, and whether that is not
    /// what was held. A layer that did not come from the file — an
    /// embedder's `Tier::Managed` source — stays while no file appears.
    pub(super) fn hold(&self, now: Option<base::permission::ManagedSettings>) -> bool {
        let mut held = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = match now {
            Some(now) => Some(now),
            None if held
                .as_ref()
                .is_some_and(|m| m.origin == self.path.display().to_string()) =>
            {
                None
            }
            None => return false,
        };
        if *held == next {
            return false;
        }
        *held = next;
        true
    }
}
