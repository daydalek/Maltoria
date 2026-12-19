//! Pure in-process dispatch policy. File ownership is separately enforced by
//! the durable per-work lease and the cache directory's per-binding lock.
use std::collections::{BTreeMap, VecDeque};

pub(super) const ACTIVE_LIMIT: usize = 2;
const TOTAL_LIMIT: usize = 64;

pub(super) struct Slot<I, T> {
    pub(super) key: String,
    cache: I,
    pub(super) running: bool,
    pub(super) task: T,
}

pub(super) struct Queue<I, T> {
    ordered: VecDeque<I>,
    entries: BTreeMap<I, Slot<I, T>>,
}

impl<I, T> Default for Queue<I, T> {
    fn default() -> Self {
        Self {
            ordered: VecDeque::new(),
            entries: BTreeMap::new(),
        }
    }
}

impl<I: Copy + Ord, T> Queue<I, T> {
    pub(super) fn accepts(&self, key: &str, cache: I) -> bool {
        self.entries.len() < TOTAL_LIMIT
            && self
                .entries
                .values()
                .all(|s| s.key != key && s.cache != cache)
    }

    pub(super) fn push(&mut self, id: I, key: String, cache: I, task: T) -> Result<(), T> {
        if self.entries.contains_key(&id) || !self.accepts(&key, cache) {
            return Err(task);
        }
        self.ordered.push_back(id);
        self.entries.insert(
            id,
            Slot {
                key,
                cache,
                running: false,
                task,
            },
        );
        Ok(())
    }

    pub(super) fn has_capacity(&self) -> bool {
        self.entries.values().filter(|s| s.running).count() < ACTIVE_LIMIT
    }

    /// Claims the first eligible waiter's slot. A paused head does not
    /// prevent other waiters from starting. A canceling worker still owns
    /// its slot until it actually exits.
    pub(super) fn reserve_next(&mut self, eligible: impl Fn(&T) -> bool) -> Option<I> {
        if !self.has_capacity() {
            return None;
        }
        let id = self.ordered.iter().copied().find(|id| {
            self.entries
                .get(id)
                .is_some_and(|s| !s.running && eligible(&s.task))
        })?;
        self.entries.get_mut(&id)?.running = true;
        Some(id)
    }

    pub(super) fn get(&self, id: I) -> Option<&Slot<I, T>> {
        self.entries.get(&id)
    }

    pub(super) fn get_mut(&mut self, id: I) -> Option<&mut Slot<I, T>> {
        self.entries.get_mut(&id)
    }

    pub(super) fn find(&self, key: &str) -> Option<(I, &Slot<I, T>)> {
        self.entries
            .iter()
            .find(|(_, s)| s.key == key)
            .map(|(id, s)| (*id, s))
    }

    pub(super) fn ordered(&self) -> impl Iterator<Item = (I, &Slot<I, T>)> + '_ {
        self.ordered
            .iter()
            .filter_map(|id| self.entries.get(id).map(|slot| (*id, slot)))
    }

    pub(super) fn remove(&mut self, id: I) -> Option<Slot<I, T>> {
        let slot = self.entries.remove(&id)?;
        self.ordered.retain(|other| *other != id);
        Some(slot)
    }

    pub(super) fn release(&mut self, id: I) -> bool {
        let Some(slot) = self.entries.get_mut(&id) else {
            return false;
        };
        std::mem::replace(&mut slot.running, false)
    }

    pub(super) fn await_at_back(&mut self, id: I) {
        if self.entries.contains_key(&id) {
            self.ordered.retain(|other| *other != id);
            self.ordered.push_back(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_two_independent_slots_and_advances_after_worker_exit() {
        let mut queue = Queue::default();
        for id in 1..=4 {
            queue
                .push(id, format!("title-{id}"), id * 10, true)
                .unwrap();
        }
        assert_eq!(queue.reserve_next(|ready| *ready), Some(1));
        assert_eq!(queue.reserve_next(|ready| *ready), Some(2));
        assert_eq!(queue.reserve_next(|ready| *ready), None);
        // A stop was signaled but the worker has not released its resources.
        queue.get_mut(1).unwrap().task = false;
        assert_eq!(queue.reserve_next(|ready| *ready), None);
        assert!(queue.remove(1).unwrap().running);
        assert_eq!(queue.reserve_next(|ready| *ready), Some(3));
        assert!(queue.find("title-2").unwrap().1.running);
        assert_eq!(
            queue.ordered().map(|(id, _)| id).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
    }

    #[test]
    fn skips_paused_waiters_and_rejects_aliases_and_inactive_ids() {
        let mut queue = Queue::default();
        queue.push(1, "one".into(), 100, false).unwrap();
        queue.push(2, "two".into(), 200, true).unwrap();
        assert!(queue.push(3, "other".into(), 100, true).is_err());
        assert!(queue.push(3, "one".into(), 300, true).is_err());
        assert_eq!(queue.reserve_next(|ready| *ready), Some(2));
        assert_eq!(queue.reserve_next(|ready| *ready), None);
        assert!(queue.remove(99).is_none());
        queue.get_mut(1).unwrap().task = true;
        assert_eq!(queue.reserve_next(|ready| *ready), Some(1));
        assert!(queue.get(3).is_none());
    }

    #[test]
    fn pausing_releases_only_acknowledged_lane_and_resume_queues_at_the_back() {
        let mut queue = Queue::default();
        for id in 1..=4 {
            queue.push(id, format!("title-{id}"), id, true).unwrap();
        }
        assert_eq!(queue.reserve_next(|ready| *ready), Some(1));
        assert_eq!(queue.reserve_next(|ready| *ready), Some(2));
        queue.get_mut(1).unwrap().task = false;
        assert_eq!(queue.reserve_next(|ready| *ready), None);
        assert!(queue.release(1));
        assert_eq!(queue.reserve_next(|ready| *ready), Some(3));
        queue.get_mut(1).unwrap().task = true;
        queue.await_at_back(1);
        queue.remove(2).unwrap();
        assert_eq!(queue.reserve_next(|ready| *ready), Some(4));
        queue.remove(3).unwrap();
        assert_eq!(queue.reserve_next(|ready| *ready), Some(1));
    }
}
