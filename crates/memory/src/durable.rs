//! `MemoryStore` as a session's `DurableStore`: recall bookkeeping, how much
//! room extraction has, how what extraction found is kept (secrets refused,
//! project memories with the project, the cap held), and the memory prompt
//! and index.

use crate::{memory_prompt, scan_for_secrets, LlmRetriever, MemoryScope, MemoryStore};
use crate::{ScopedMemory, MAX_MEMORIES};
use base::interface::memory_contracts::{DurableStore, MemoryRetriever};
use base::memory::{DurableMemory, MemoryError, MemoryType};
use std::collections::HashSet;
use std::sync::Arc;

impl DurableStore for MemoryStore {
    fn record_recalled(&self, names: &[String]) -> Result<(), MemoryError> {
        MemoryStore::record_recalled(self, names)
    }

    fn room(&self) -> usize {
        let held = self.count();
        if held >= MAX_MEMORIES {
            tracing::warn!(
                held,
                cap = MAX_MEMORIES,
                "the memory store is full; no new memories are extracted until some are removed"
            );
        }
        MAX_MEMORIES.saturating_sub(held)
    }

    fn save_extracted(&self, found: Vec<DurableMemory>) -> Result<u32, MemoryError> {
        let scoped: Vec<ScopedMemory> = found
            .into_iter()
            .filter(holds_no_secret)
            .map(scoped_by_type)
            .collect();
        if scoped.is_empty() {
            return Ok(0);
        }
        let admitted = self.admit(scoped);
        let saved = u32::try_from(admitted.len()).unwrap_or(u32::MAX);
        self.persist_batch_scoped(admitted)?;
        Ok(saved)
    }

    fn system_prompt(&self) -> Option<String> {
        Some(memory_prompt(self))
    }

    fn index_for_prompt(&self) -> Option<String> {
        crate::prompt::index_for_prompt(self)
    }

    fn retriever(&self) -> Arc<dyn MemoryRetriever> {
        Arc::new(LlmRetriever)
    }
}

impl MemoryStore {
    /// Those of `scoped` the cap leaves room for: a name already held is
    /// an update and always admitted, a new one only while room is left.
    fn admit(&self, scoped: Vec<ScopedMemory>) -> Vec<ScopedMemory> {
        let held: HashSet<String> = self.load_all().into_iter().map(|m| m.name).collect();
        let mut room = MAX_MEMORIES.saturating_sub(held.len());
        let (admitted, refused): (Vec<_>, Vec<_>) = scoped.into_iter().partition(|sm| {
            held.contains(&sm.memory.name)
                || (room > 0 && {
                    room -= 1;
                    true
                })
        });
        if !refused.is_empty() {
            tracing::warn!(
                refused = refused.len(),
                cap = MAX_MEMORIES,
                "the memory store is full; new memories past the cap are not saved"
            );
        }
        admitted
    }
}

/// A conversation that quoted a key is no reason to keep the key.
fn holds_no_secret(memory: &DurableMemory) -> bool {
    let found = scan_for_secrets(memory);
    if !found.is_empty() {
        let kinds: Vec<&str> = found.iter().map(|f| f.kind).collect();
        tracing::warn!(memory = %memory.name, ?kinds, "not saving an extracted memory that holds a secret");
    }
    found.is_empty()
}

/// `project` memories are about this working directory and stay with it;
/// the rest describe the user or outside resources and are global.
fn scoped_by_type(memory: DurableMemory) -> ScopedMemory {
    let scope = match memory.memory_type {
        MemoryType::Project => MemoryScope::Local,
        _ => MemoryScope::User,
    };
    ScopedMemory { memory, scope }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::INDEX_FILE;
    use base::paths::ConfigPaths;
    use tempfile::TempDir;

    fn found(name: &str, memory_type: MemoryType, content: &str) -> DurableMemory {
        DurableMemory {
            name: name.into(),
            description: "d".into(),
            memory_type,
            content: content.into(),
            source_session_id: String::new(),
            confidence: 0.9,
            last_seen: "2026-01-01T00:00:00Z".into(),
            recall_count: 0,
        }
    }

    fn old_memories(count: usize) -> Vec<DurableMemory> {
        (0..count)
            .map(|i| DurableMemory {
                last_seen: "2020-01-01T00:00:00Z".into(),
                ..found(&format!("m{i}"), MemoryType::User, "")
            })
            .collect()
    }

    fn split_store(tmp: &TempDir) -> MemoryStore {
        MemoryStore::new(tmp.path().join("user"), tmp.path().join("local"))
    }

    fn names_in(store: &MemoryStore) -> std::collections::BTreeSet<String> {
        store.load_all().into_iter().map(|m| m.name).collect()
    }

    #[test]
    fn project_memories_are_kept_with_the_project_and_the_rest_globally() {
        let tmp = TempDir::new().unwrap();
        let store = split_store(&tmp);
        let (user_dir, local_dir) = (tmp.path().join("user"), tmp.path().join("local"));
        let saved = store
            .save_extracted(vec![
                found(
                    "release-freeze",
                    MemoryType::Project,
                    "Freeze after 2026-03-05.",
                ),
                found("user-is-a-go-dev", MemoryType::User, "Ten years of Go."),
            ])
            .unwrap();
        assert_eq!(saved, 2);
        assert!(local_dir.join("release-freeze.md").exists());
        assert!(!user_dir.join("release-freeze.md").exists());
        assert!(user_dir.join("user-is-a-go-dev.md").exists());
        assert!(!local_dir.join("user-is-a-go-dev.md").exists());
        let local_index = std::fs::read_to_string(local_dir.join(INDEX_FILE)).unwrap();
        assert!(local_index.contains("release-freeze"));
        assert!(!local_index.contains("user-is-a-go-dev"));
    }

    #[test]
    fn an_extracted_memory_holding_a_key_is_not_kept() {
        let tmp = TempDir::new().unwrap();
        let store = split_store(&tmp);
        let saved = store
            .save_extracted(vec![
                found(
                    "deploy-key",
                    MemoryType::Project,
                    "use token sk-abcdefghijklmnopqrstuvwx",
                ),
                found("deploy-day", MemoryType::Project, "Tuesdays."),
            ])
            .unwrap();
        assert_eq!(saved, 1);
        assert_eq!(
            names_in(&store).into_iter().collect::<Vec<_>>(),
            ["deploy-day"]
        );
        let only_secrets = store
            .save_extracted(vec![found(
                "another-key",
                MemoryType::User,
                "sk-abcdefghijklmnopqrstuvwx",
            )])
            .unwrap();
        assert_eq!(only_secrets, 0);
    }

    #[test]
    fn a_full_store_has_no_room_and_keeps_nothing_new() {
        let tmp = TempDir::new().unwrap();
        let store = split_store(&tmp);
        store.persist_batch(old_memories(MAX_MEMORIES)).unwrap();
        assert_eq!(store.room(), 0);
        let before = names_in(&store);
        let saved = store
            .save_extracted(vec![found("one-more", MemoryType::User, "c")])
            .unwrap();
        assert_eq!(saved, 0);
        assert_eq!(names_in(&store), before);
    }

    #[test]
    fn extraction_fills_the_store_up_to_its_cap_and_no_further() {
        let tmp = TempDir::new().unwrap();
        let store = split_store(&tmp);
        store.persist_batch(old_memories(MAX_MEMORIES - 1)).unwrap();
        assert_eq!(store.room(), 1);
        let saved = store
            .save_extracted(vec![
                found("m0", MemoryType::User, "updated"),
                found("first-new", MemoryType::User, "c"),
                found("second-new", MemoryType::User, "c"),
            ])
            .unwrap();
        assert_eq!(saved, 2);
        let names = names_in(&store);
        assert_eq!(names.len(), MAX_MEMORIES);
        assert!(names.contains("first-new") && !names.contains("second-new"));
        let m0 = store
            .load_all()
            .into_iter()
            .find(|m| m.name == "m0")
            .unwrap();
        assert_eq!(
            m0.content, "updated",
            "a memory already held is still updated"
        );
    }

    #[test]
    fn the_index_shows_both_directories_and_nothing_when_empty() {
        let tmp = TempDir::new().unwrap();
        let paths = ConfigPaths::new(
            tmp.path().join(".agix"),
            tmp.path().join(".agix"),
            "code",
            Default::default(),
        );
        let store = MemoryStore::for_paths(&paths);
        assert_eq!(store.index_for_prompt(), None);
        store
            .save_extracted(vec![
                found("deploy-day", MemoryType::Project, ""),
                found("likes-tea", MemoryType::User, ""),
            ])
            .unwrap();
        let index = store.index_for_prompt().unwrap();
        assert!(index.contains("deploy-day") && index.contains("likes-tea"));
        assert!(store
            .system_prompt()
            .is_some_and(|prompt| prompt.contains("deploy-day")));
    }
}
