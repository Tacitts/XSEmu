//! What the Core lets go of only once the GPU is done with it: a chunk's heap, its buffer, the raw views over it (slots
//! of the bindless heap the address directory pointed into) and the section view it was opened from
//! (`resource::Chunk`). The directory stops pointing at them when the chunk goes, so no work submitted after that
//! reaches them; the work already submitted may, so they are kept until every queue has finished what it was given by
//! then. The descriptor sync before each submit stamps what went since the last with each queue's submitted work, and
//! releases what's stamped with work now done. Plain Rust.

/// Things let go of and the GPU work each waits for: `S` is a stamp of every queue's submitted work, `None` until the
/// next descriptor sync gives one.
pub struct Retiring<T, S> {
    items: Vec<(Option<S>, T)>,
}

impl<T, S> Default for Retiring<T, S> {
    fn default() -> Self {
        Retiring { items: Vec::new() }
    }
}

impl<T, S: Clone> Retiring<T, S> {
    /// `value` is let go of: it waits for the work submitted until the next sync.
    pub fn retire(&mut self, value: T) {
        self.items.push((None, value));
    }

    /// A sync: what's stamped with work now `done` is taken out, to drop outside the caller's lock, and what went since
    /// the last sync is stamped with the queues' work as of `now`.
    pub fn settle(&mut self, now: &S, done: impl Fn(&S) -> bool) -> Vec<T> {
        let mut gone = Vec::new();
        let mut i = 0;
        while i < self.items.len() {
            if self.items[i].0.as_ref().is_some_and(&done) {
                gone.push(self.items.swap_remove(i).1);
            } else {
                i += 1;
            }
        }
        for (stamp, _) in &mut self.items {
            if stamp.is_none() {
                *stamp = Some(now.clone());
            }
        }
        gone
    }

    /// What waits.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::Retiring;

    /// A descriptor slot: given back to its pool when it drops.
    struct Slot(u32, Arc<Mutex<Vec<u32>>>);

    impl Drop for Slot {
        fn drop(&mut self) {
            self.1.lock().unwrap().push(self.0);
        }
    }

    /// A slot let go of isn't given back for reuse until the sync after it is past and the queues have finished the
    /// work that sync stamped; one let go of after a sync waits for the next one's stamp.
    #[test]
    fn a_slot_is_not_given_back_before_the_work_submitted_while_it_was_reachable_is_done() {
        let free = Arc::new(Mutex::new(Vec::new()));
        let mut r = Retiring::<Slot, u64>::default();
        r.retire(Slot(7, free.clone()));
        assert!(r.settle(&10, |_| true).is_empty(), "not stamped until a sync");
        assert!(free.lock().unwrap().is_empty());
        r.retire(Slot(8, free.clone()));
        drop(r.settle(&12, |&s| s <= 9));
        assert!(free.lock().unwrap().is_empty(), "the queues are short of the stamped work");
        drop(r.settle(&13, |&s| s <= 10));
        assert_eq!(*free.lock().unwrap(), [7], "its work is done; the later one waits for its own");
        assert_eq!(r.len(), 1);
        drop(r.settle(&14, |&s| s <= 12));
        assert_eq!(*free.lock().unwrap(), [7, 8]);
        assert!(r.is_empty());
    }
}
