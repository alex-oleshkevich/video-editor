/// A cache of the few things used last, newest first.
pub(crate) struct Recent<K, V> {
    entries: Vec<(K, V)>,
    capacity: usize,
}

impl<K: PartialEq, V> Recent<K, V> {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity + 1),
            capacity,
        }
    }

    pub(crate) fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &V {
        match self.entries.iter().position(|entry| entry.0 == key) {
            Some(index) => self.entries[..=index].rotate_right(1),
            None => {
                self.entries.insert(0, (key, make()));
                self.entries.truncate(self.capacity);
            }
        }

        &self.entries[0].1
    }
}
