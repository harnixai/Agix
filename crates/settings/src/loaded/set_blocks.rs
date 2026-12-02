//! Which top-level blocks the layers behind loaded settings set — the files, the
//! `cli` layer, a host's in-memory layer and the managed layer — as opposed to
//! the built-in defaults. What the assembly reads to tell a block somebody
//! configured from one that only holds its defaults.

use std::collections::BTreeSet;

use base::interface::config_source::ConfigLayer;
use serde_json::{Map, Value};

use super::LoadedSettings;

pub(super) fn of_layers(layers: &[ConfigLayer]) -> BTreeSet<String> {
    layers
        .iter()
        .filter_map(|layer| layer.value.as_object())
        .flat_map(set_in)
        .collect()
}

fn set_in(layer: &Map<String, Value>) -> impl Iterator<Item = String> + '_ {
    layer
        .iter()
        .filter(|(_, value)| value.as_object().is_none_or(|block| !block.is_empty()))
        .map(|(key, _)| key.clone())
}

impl LoadedSettings {
    /// Whether some layer sets a key under the top-level `block`.
    pub fn sets(&self, block: &str) -> bool {
        self.set_blocks.contains(block)
            || self
                .managed
                .as_ref()
                .is_some_and(|m| set_in(&m.values).any(|key| key == block))
    }

    pub(crate) fn note_set_blocks(&mut self, layer: &Map<String, Value>) {
        self.set_blocks.extend(set_in(layer));
    }
}
