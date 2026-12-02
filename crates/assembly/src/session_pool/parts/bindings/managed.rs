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
    settings: crate::units::permissions::ManagedNow,
    /// The layer an embedder's `Tier::Managed` source gave, which a file at
    /// `path` stands in for while it is there.
    fallback: Option<base::permission::ManagedSettings>,
}

impl ManagedLayer {
    pub(in crate::session_pool) fn new(
        path: PathBuf,
        required: bool,
        settings: Option<base::permission::ManagedSettings>,
        fallback: Option<base::permission::ManagedSettings>,
    ) -> Self {
        let fallback = fallback.filter(|m| m.origin != path.display().to_string());
        Self {
            path,
            required,
            settings: std::sync::Arc::new(std::sync::RwLock::new(settings)),
            fallback,
        }
    }

    /// The layer as the next read of the file leaves it, for what judges
    /// calls of sessions already built.
    pub(in crate::session_pool) fn now(&self) -> crate::units::permissions::ManagedNow {
        self.settings.clone()
    }

    pub(in crate::session_pool) fn current(&self) -> Option<base::permission::ManagedSettings> {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Hold `now`, what a read of the file found, and whether that is not
    /// what was held. Without a file the embedder's `Tier::Managed` layer is
    /// what holds, if it gave one.
    pub(super) fn hold(&self, now: Option<base::permission::ManagedSettings>) -> bool {
        let mut held = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = match now {
            Some(now) => Some(now),
            None => self.fallback.clone(),
        };
        if *held == next {
            return false;
        }
        *held = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::ManagedLayer;
    use base::permission::ManagedSettings;

    fn layer(origin: &str) -> ManagedSettings {
        ManagedSettings {
            origin: origin.into(),
            disable_bypass: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_removed_file_gives_the_embedders_layer_back() {
        let embedders = layer("host source");
        let managed = ManagedLayer::new(
            "/m.json".into(),
            false,
            Some(embedders.clone()),
            Some(embedders.clone()),
        );
        assert!(managed.hold(Some(layer("/m.json"))));
        assert_eq!(managed.current(), Some(layer("/m.json")));
        assert!(managed.hold(None));
        assert_eq!(managed.current(), Some(embedders));
    }

    #[test]
    fn without_an_embedders_layer_a_removed_file_leaves_none() {
        let managed = ManagedLayer::new("/m.json".into(), false, Some(layer("/m.json")), None);
        assert!(managed.hold(None));
        assert_eq!(managed.current(), None);
        assert!(!managed.hold(None));
    }
}
