//! The `WatchHub` of a build without `watch`: same surface, watches nothing,
//! never reports a change.

use super::WatchKey;
use std::path::Path;
use tokio::sync::broadcast;

pub struct WatchToken;

pub struct WatchHub {
    changes_tx: broadcast::Sender<WatchKey>,
}

impl WatchHub {
    pub fn new() -> Result<Self, String> {
        let (changes_tx, _rx) = broadcast::channel(1);
        Ok(Self { changes_tx })
    }

    pub fn subscribe(&self, _key: WatchKey, _path: &Path) -> WatchToken {
        WatchToken
    }

    pub fn changes(&self) -> broadcast::Receiver<WatchKey> {
        self.changes_tx.subscribe()
    }

    pub fn adopt_written(&self, _path: &Path) {}

    pub fn watched_path_count(&self) -> usize {
        0
    }
}
