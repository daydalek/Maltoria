//! Advisory display index over the D2 catalogue ownership receipts. It never
//! grants launch, registration, filesystem, cleanup, or provider permissions.
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Entry = (String, String);

#[derive(Default)]
pub(super) struct DisplayLinks {
    hints: BTreeSet<(Uuid, String, String)>,
    by_work: BTreeMap<Uuid, Entry>,
    by_container: BTreeMap<String, BTreeMap<String, Uuid>>,
}

impl DisplayLinks {
    /// Only bijective claims are displayable. Duplicate observations of the
    /// same receipt are idempotent; divergent claims stay unassociated rather
    /// than selecting whichever load/replay happened last.
    pub(super) fn from_hints(hints: Vec<(Uuid, String, String)>) -> Self {
        let mut entries_by_work: BTreeMap<Uuid, BTreeSet<Entry>> = BTreeMap::new();
        let mut works_by_entry: BTreeMap<Entry, BTreeSet<Uuid>> = BTreeMap::new();
        let hints: BTreeSet<_> = hints.into_iter().collect();
        for (work, container, entry) in hints.iter().cloned() {
            if !container.is_empty() && !entry.is_empty() && !entry.starts_with("cloud:") {
                let key = (container, entry);
                entries_by_work.entry(work).or_default().insert(key.clone());
                works_by_entry.entry(key).or_default().insert(work);
            }
        }
        let mut links = Self { hints, ..Default::default() };
        for (work, entries) in entries_by_work {
            if entries.len() != 1 {
                continue;
            }
            let Some((container, entry)) = entries.into_iter().next() else {
                continue;
            };
            let key = (container.clone(), entry.clone());
            if works_by_entry.get(&key).is_none_or(|claims| claims.len() != 1) {
                continue;
            }
            links.by_work.insert(work, key);
            links.by_container.entry(container).or_default().insert(entry, work);
        }
        links
    }

    pub(super) fn in_container(&self, container: &str) -> impl Iterator<Item = (&str, Uuid)> {
        self.by_container.get(container).into_iter().flatten()
            .map(|(entry, &work)| (entry.as_str(), work))
    }

    pub(super) fn replace_container(
        &mut self,
        container: &str,
        checked: Vec<(Uuid, String, String)>,
    ) {
        let mut hints = std::mem::take(&mut self.hints);
        hints.retain(|(_, path, _)| path != container);
        hints.extend(checked.into_iter().filter(|(_, path, _)| path == container));
        *self = Self::from_hints(hints.into_iter().collect());
    }

    #[cfg(test)]
    pub(super) fn entry(&self, work: Uuid) -> Option<(&str, &str)> {
        let (container, entry) = self.by_work.get(&work)?;
        Some((container, entry))
    }

    pub(super) fn work(&self, container: &str, entry: &str) -> Option<Uuid> {
        self.by_container.get(container)?.get(entry).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_match_exact_primary_keys_in_their_own_container() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let repeat = (first, "/container/a".to_owned(), "entry:7".to_owned());
        let links = DisplayLinks::from_hints(vec![
            repeat.clone(), repeat, (second, "/container/b".into(), "entry:7".into())
        ]);
        assert_eq!(links.work("/container/a", "entry:7"), Some(first));
        assert_eq!(links.work("/container/b", "entry:7"), Some(second));
        assert_eq!(links.entry(first), Some(("/container/a", "entry:7")));
        assert!(links.work("/container/a", "entry:8").is_none());
        assert!(links.work("/container/c", "entry:7").is_none());
    }

    #[test]
    fn stale_or_ambiguous_receipts_do_not_assign_a_work() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let links = DisplayLinks::from_hints(vec![
            (first, "/container".into(), "entry:7".into()),
            (second, "/container".into(), "entry:7".into()),
            (first, "/other".into(), "entry:8".into()),
        ]);
        assert!(links.entry(first).is_none());
        assert!(links.entry(second).is_none());
        assert!(links.work("/container", "entry:7").is_none());
        assert!(links.work("/other", "entry:8").is_none());
    }
}
