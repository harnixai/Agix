//! What commands left running, as the ledgers and the process-wide list keep
//! it: the groups they lead, each with its sandbox's tag where it has one
//! (`crate::tag`), and the tags of those whose group has emptied while what
//! left the group runs on. A group id is reused once its group is gone, so
//! from then on only the tag is kept, and that group is never signalled again.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub(crate) struct Held {
    groups: BTreeMap<i32, Option<String>>,
    detached: BTreeSet<String>,
}

/// What one command started that is still to be stopped: its group while
/// the group has members, and its sandbox's tag where it has one.
#[derive(Debug, Clone)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct Spawned {
    pub(crate) group: Option<i32>,
    pub(crate) tag: Option<String>,
}

impl Held {
    pub(crate) const fn new() -> Self {
        Self {
            groups: BTreeMap::new(),
            detached: BTreeSet::new(),
        }
    }

    /// A group id already held belongs to a group that emptied and whose
    /// id came round again; its tag stays held on its own.
    pub(crate) fn insert(&mut self, group: i32, tag: Option<String>) {
        if let Some(Some(earlier)) = self.groups.insert(group, tag) {
            self.detached.insert(earlier);
        }
    }

    /// Whether `group` was held. Its tag stays until `settle` finds nothing
    /// carrying it.
    pub(crate) fn remove(&mut self, group: i32) -> bool {
        match self.groups.remove(&group) {
            Some(tag) => {
                self.detached.extend(tag);
                true
            }
            None => false,
        }
    }

    pub(crate) fn groups(&self) -> Vec<i32> {
        self.groups.keys().copied().collect()
    }

    pub(crate) fn tags(&self) -> Vec<String> {
        self.groups
            .values()
            .flatten()
            .chain(&self.detached)
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.detached.is_empty()
    }

    /// The tags `settle` needs to know the life of: those of the emptied
    /// groups, and those held on their own.
    pub(crate) fn to_check(&self) -> Vec<String> {
        self.groups
            .iter()
            .filter(|(g, _)| !crate::process::group_alive(**g))
            .filter_map(|(_, tag)| tag.clone())
            .chain(self.detached.iter().cloned())
            .collect()
    }

    /// Drops every emptied group, handing it to `gone`, and keeps of its tag
    /// and of those held on their own the ones `living` says some process
    /// still carries. A tag that was not in `checked` is kept: it was not
    /// asked about.
    pub(crate) fn settle(
        &mut self,
        checked: &[String],
        living: &[String],
        mut gone: impl FnMut(i32),
    ) {
        let keep = |tag: &String| !checked.contains(tag) || living.contains(tag);
        let emptied: Vec<i32> = self
            .groups
            .keys()
            .copied()
            .filter(|g| !crate::process::group_alive(*g))
            .collect();
        for g in emptied {
            if let Some(Some(tag)) = self.groups.remove(&g) {
                self.detached.insert(tag);
            }
            gone(g);
        }
        self.detached.retain(keep);
    }

    /// `settle`, asking about the tags itself.
    pub(crate) fn settle_now(&mut self, gone: impl FnMut(i32)) {
        let checked = self.to_check();
        let living: Vec<String> = crate::tag::living(checked.iter().map(String::as_str))
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.settle(&checked, &living, gone);
    }

    pub(crate) fn spawned(&self) -> Vec<Spawned> {
        self.groups
            .iter()
            .map(|(group, tag)| Spawned {
                group: Some(*group),
                tag: tag.clone(),
            })
            .chain(self.detached.iter().map(|tag| Spawned {
                group: None,
                tag: Some(tag.clone()),
            }))
            .collect()
    }
}

impl Spawned {
    #[cfg(unix)]
    pub(crate) fn signal(&self, signal: libc::c_int) {
        if let Some(group) = self.group {
            crate::process::signal_group(group, signal);
        }
        if let Some(tag) = &self.tag {
            crate::tag::signal(tag, signal);
        }
    }

    #[cfg(unix)]
    pub(crate) fn kill(&self) {
        if let Some(group) = self.group.filter(|g| crate::process::group_alive(*g)) {
            crate::process::signal_group(group, libc::SIGKILL);
        }
        if let Some(tag) = &self.tag {
            crate::tag::kill(tag);
        }
    }

    #[cfg(unix)]
    pub(crate) fn running(&self) -> bool {
        self.group.is_some_and(crate::process::group_alive)
            || self
                .tag
                .as_deref()
                .is_some_and(|tag| !crate::tag::living([tag]).is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No process has pid `i32::MAX`, so its group is always empty.
    const EMPTIED: i32 = i32::MAX;

    #[test]
    fn an_emptied_group_is_dropped_and_only_a_living_tag_is_kept() {
        let mut held = Held::new();
        held.insert(EMPTIED, Some("living".into()));
        let mut gone = Vec::new();
        held.settle(&["living".into()], &["living".into()], |g| gone.push(g));
        assert_eq!(gone, vec![EMPTIED]);
        assert!(
            held.groups().is_empty(),
            "the emptied group's id is not kept"
        );
        assert_eq!(held.tags(), vec!["living".to_string()]);
        let spawned = held.spawned();
        assert!(spawned[0].group.is_none(), "{spawned:?}");

        held.settle(&["living".into()], &[], |_| {});
        assert!(held.is_empty());
    }

    #[test]
    fn a_group_id_that_comes_round_again_keeps_the_earlier_tag() {
        let mut held = Held::new();
        held.insert(7, Some("earlier".into()));
        held.insert(7, Some("later".into()));
        let mut tags = held.tags();
        tags.sort();
        assert_eq!(tags, vec!["earlier".to_string(), "later".to_string()]);
    }

    #[test]
    fn a_tag_nobody_asked_about_is_kept() {
        let mut held = Held::new();
        held.insert(EMPTIED, Some("unasked".into()));
        held.settle(&[], &[], |_| {});
        assert_eq!(held.tags(), vec!["unasked".to_string()]);
    }
}
