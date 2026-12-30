// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! A persistent list that is edited anywhere: a rope of its items.
//! A list that only grows at its end is an `rpds` vector instead.

use rope::metrics::{Measure, MetricId};
use rope::rope::Rope;

/// The items are addressed by index alone.
#[derive(Clone, Debug)]
pub(crate) struct Unmeasured;

impl<T: Clone> Measure<T> for Unmeasured {
    type Metrics = ();

    fn zero() {}

    fn metric_at(_: &(), _: MetricId) -> u32 {
        0
    }

    fn add_assign(_: &mut (), _: ()) {}

    fn sub_assign(_: &mut (), _: ()) {}

    fn measure(_: &T) {}
}

#[derive(Clone, Debug)]
pub(crate) struct Sequence<T: Clone>(Rope<T, Unmeasured>);

impl<T: Clone> Sequence<T> {
    pub(crate) fn new() -> Self {
        Self(Rope::new())
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn get(&self, at: usize) -> Option<&T> {
        self.0.get(u32::try_from(at).ok()?)
    }

    pub(crate) fn last(&self) -> Option<&T> {
        self.get(self.len().checked_sub(1)?)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> + '_ {
        (0..self.len()).filter_map(|at| self.get(at))
    }

    pub(crate) fn position(&self, is: impl Fn(&T) -> bool) -> Option<usize> {
        self.iter().position(is)
    }

    /// Replace `removed` items at `at` with `items`.
    fn splice(&mut self, at: usize, removed: usize, items: impl IntoIterator<Item = T>) {
        let inserted: Rope<T, Unmeasured> = Rope::from_iter(items);
        let mut kept = self.0.clone();
        if removed > 0 {
            let mut cursor = kept.cursor();
            cursor.seek_to_index(at as u32);
            cursor.delete(removed);
            kept = cursor.rope();
        }
        self.0 = if inserted.is_empty() {
            kept
        } else if kept.is_empty() {
            inserted
        } else if at == kept.len() {
            // A cursor stands on an item: the end is reached from the
            // other side, by putting what is kept before what is new.
            let mut cursor = inserted.cursor();
            cursor.insert(kept);
            cursor.rope()
        } else {
            let mut cursor = kept.cursor();
            cursor.seek_to_index(at as u32);
            cursor.insert(inserted);
            cursor.rope()
        };
    }

    pub(crate) fn push(&mut self, item: T) {
        self.splice(self.len(), 0, [item]);
    }

    pub(crate) fn set(&mut self, at: usize, item: T) {
        self.splice(at, 1, [item]);
    }

    pub(crate) fn remove(&mut self, at: usize) {
        self.splice(at, 1, []);
    }

    /// The first item that `is` holds for is replaced where it
    /// stands; with none, the item goes last.
    pub(crate) fn put(&mut self, item: T, is: impl Fn(&T) -> bool) {
        match self.position(is) {
            Some(at) => self.set(at, item),
            None => self.push(item),
        }
    }

    /// Removes the first item that `is` holds for. False when there
    /// is none.
    pub(crate) fn remove_first(&mut self, is: impl Fn(&T) -> bool) -> bool {
        let Some(at) = self.position(is) else {
            return false;
        };
        self.remove(at);
        true
    }

    /// Put `items` before the first.
    pub(crate) fn prepend(&mut self, items: impl IntoIterator<Item = T>) {
        self.splice(0, 0, items);
    }

    /// Keep the first `kept` items.
    pub(crate) fn truncate(&mut self, kept: usize) {
        if kept < self.len() {
            self.splice(kept, self.len() - kept, []);
        }
    }
}

impl<T: Clone> FromIterator<T> for Sequence<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        Self(Rope::from_iter(items))
    }
}

#[cfg(test)]
mod tests {
    use super::Sequence;

    fn list(sequence: &Sequence<u32>) -> Vec<u32> {
        sequence.iter().copied().collect()
    }

    #[test]
    fn a_sequence_is_edited_at_its_ends_and_in_the_middle() {
        let mut sequence = Sequence::new();
        for item in 0..200 {
            sequence.push(item);
        }
        assert_eq!(list(&sequence), (0..200).collect::<Vec<_>>());
        assert_eq!(sequence.last(), Some(&199));

        sequence.set(100, 1000);
        sequence.remove(0);
        sequence.remove(198);
        assert_eq!(sequence.len(), 198);
        assert_eq!(sequence.get(0), Some(&1));
        assert_eq!(sequence.get(99), Some(&1000));
        assert_eq!(sequence.last(), Some(&198));

        sequence.prepend([7, 8]);
        assert_eq!(sequence.get(0), Some(&7));
        assert_eq!(sequence.get(2), Some(&1));

        sequence.truncate(3);
        assert_eq!(list(&sequence), [7, 8, 1]);
        sequence.truncate(0);
        assert!(sequence.is_empty());
        sequence.push(5);
        assert_eq!(list(&sequence), [5]);
    }
}
