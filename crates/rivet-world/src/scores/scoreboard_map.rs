//! The non-null String keys of Scoreboard's fastutil 8.5.18
//! Object2ObjectOpenHashMaps. The probe table is observable: streams walk
//! slots upwards, ordinary iterators and Map.forEach walk them downwards.

use rivet_util::java_hash::string_hash;

// Both (expected=16, f=0.5) and fastutil's default (16, 0.75) start here.
const INITIAL_CAPACITY: usize = 32;

#[derive(Clone, Copy, Debug)]
pub(super) enum LoadFactor {
    Half,
    ThreeQuarters,
}

// Keep empty slots small even for large team and objective values.
type Slot<V> = Option<Box<(String, V)>>;

#[derive(Clone, Debug)]
pub(super) struct ScoreboardMap<V> {
    slots: Vec<Slot<V>>,
    size: usize,
    load_factor: LoadFactor,
}

fn mix(key: &str) -> usize {
    let hash = (string_hash(key) as u32).wrapping_mul(0x9e37_79b9);
    (hash ^ (hash >> 16)) as usize
}

impl<V> ScoreboardMap<V> {
    pub(super) fn new(load_factor: LoadFactor) -> Self {
        Self {
            slots: std::iter::repeat_with(|| None)
                .take(INITIAL_CAPACITY)
                .collect(),
            size: 0,
            load_factor,
        }
    }

    fn max_fill(&self) -> usize {
        match self.load_factor {
            LoadFactor::Half => self.slots.len() / 2,
            LoadFactor::ThreeQuarters => self.slots.len() * 3 / 4,
        }
    }

    /// The key's slot or the first empty slot in its probe sequence.
    fn find(&self, key: &str) -> usize {
        let mask = self.slots.len() - 1;
        let mut pos = mix(key) & mask;
        while let Some((existing, _)) = self.slots[pos].as_deref() {
            if existing == key {
                break;
            }
            pos = (pos + 1) & mask;
        }
        pos
    }

    pub(super) fn get(&self, key: &str) -> Option<&V> {
        self.slots[self.find(key)]
            .as_deref()
            .map(|(_, value)| value)
    }

    pub(super) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        let pos = self.find(key);
        self.slots[pos].as_deref_mut().map(|(_, value)| value)
    }

    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.slots[self.find(key)].is_some()
    }

    pub(super) fn get_or_default(&mut self, key: &str) -> &mut V
    where
        V: Default,
    {
        let mut pos = self.find(key);
        if self.slots[pos].is_none() {
            self.insert_at(pos, key.to_owned(), V::default());
            pos = self.find(key);
        }
        &mut self.slots[pos].as_mut().unwrap().1
    }

    pub(super) fn insert(&mut self, key: String, value: V) {
        let pos = self.find(&key);
        if let Some(entry) = &mut self.slots[pos] {
            entry.1 = value;
        } else {
            self.insert_at(pos, key, value);
        }
    }

    fn insert_at(&mut self, pos: usize, key: String, value: V) {
        self.slots[pos] = Some(Box::new((key, value)));
        self.size += 1;
        // For both load factors arraySize(size + 1, f) now doubles n.
        if self.size > self.max_fill() {
            self.rehash(self.slots.len() * 2);
        }
    }

    pub(super) fn remove(&mut self, key: &str) -> Option<V> {
        let mut gap = self.find(key);
        let (_, removed) = *self.slots[gap].take()?;
        self.size -= 1;

        // shiftKeys: move only entries whose probe sequence crossed the gap,
        // including clusters wrapping from the last slot back to zero.
        let mask = self.slots.len() - 1;
        let mut pos = (gap + 1) & mask;
        while let Some((key, _)) = self.slots[pos].as_deref() {
            let home = mix(key) & mask;
            let crosses_gap = if gap <= pos {
                gap >= home || home > pos
            } else {
                gap >= home && home > pos
            };
            if crosses_gap {
                self.slots[gap] = self.slots[pos].take();
                gap = pos;
            }
            pos = (pos + 1) & mask;
        }
        if self.slots.len() > INITIAL_CAPACITY && self.size < self.max_fill() / 4 {
            self.rehash(self.slots.len() / 2);
        }
        Some(removed)
    }

    fn rehash(&mut self, capacity: usize) {
        let slots = std::iter::repeat_with(|| None).take(capacity).collect();
        let old = std::mem::replace(&mut self.slots, slots);
        // fastutil reinserts from the high end, even for the stream paths.
        for entry in old.into_iter().rev().flatten() {
            let pos = self.find(&entry.0);
            self.slots[pos] = Some(entry);
        }
    }

    /// Entry, key and value spliterators (including stream().toList()).
    pub(super) fn stream(&self) -> impl DoubleEndedIterator<Item = &(String, V)> {
        self.slots.iter().filter_map(Option::as_deref)
    }

    /// Ordinary iterators and Map.forEach.
    pub(super) fn iter(&self) -> impl Iterator<Item = &(String, V)> {
        self.stream().rev()
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.slots
            .iter_mut()
            .rev()
            .flatten()
            .map(|entry| &mut entry.1)
    }
}
