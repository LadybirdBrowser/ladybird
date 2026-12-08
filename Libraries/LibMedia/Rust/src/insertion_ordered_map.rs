/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::TryReserveError;

// The values in the order their keys were first set.
#[derive(Clone, Debug)]
pub struct InsertionOrderedMap<Key, Value> {
    entries: Vec<(Key, Value)>,
}

impl<Key, Value> Default for InsertionOrderedMap<Key, Value> {
    fn default() -> Self {
        Self { entries: Vec::new() }
    }
}

impl<Key: Copy + PartialEq, Value> InsertionOrderedMap<Key, Value> {
    pub fn get(&self, key: Key) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(existing_key, _)| *existing_key == key)
            .map(|(_, value)| value)
    }

    pub fn get_mut(&mut self, key: Key) -> Option<&mut Value> {
        self.entries
            .iter_mut()
            .find(|(existing_key, _)| *existing_key == key)
            .map(|(_, value)| value)
    }

    // Returns whether the key was new. A value already set for the key is replaced in its place.
    pub fn set(&mut self, key: Key, value: Value) -> bool {
        if let Some(existing_value) = self.get_mut(key) {
            *existing_value = value;
            return false;
        }
        self.entries.push((key, value));
        true
    }

    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.entries.try_reserve(additional)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn first_key(&self) -> Option<Key> {
        self.entries.first().map(|(key, _)| *key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Key, &Value)> {
        self.entries.iter().map(|(key, value)| (*key, value))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Key, &mut Value)> {
        self.entries.iter_mut().map(|(key, value)| (*key, value))
    }
}

#[cfg(test)]
mod tests {
    use super::InsertionOrderedMap;

    #[test]
    fn values_are_kept_in_the_order_their_keys_were_first_set() {
        let mut map = InsertionOrderedMap::<u64, &str>::default();
        assert!(map.is_empty());
        assert_eq!(map.first_key(), None);
        assert!(map.set(7, "seven"));
        assert!(map.set(2, "two"));
        assert!(map.set(5, "five"));
        assert!(!map.set(2, "second"));
        assert_eq!(map.len(), 3);
        assert_eq!(map.first_key(), Some(7));
        assert_eq!(
            map.iter().collect::<Vec<_>>(),
            [(7, &"seven"), (2, &"second"), (5, &"five")]
        );
    }

    #[test]
    fn values_are_found_by_key() {
        let mut map = InsertionOrderedMap::<u32, u8>::default();
        map.set(1, 10);
        map.set(3, 30);
        assert_eq!(map.get(3), Some(&30));
        assert_eq!(map.get(2), None);
        *map.get_mut(1).unwrap() = 11;
        for (key, value) in map.iter_mut() {
            *value += key as u8;
        }
        assert_eq!(map.iter().collect::<Vec<_>>(), [(1, &12), (3, &33)]);
        map.clear();
        assert!(map.is_empty());
        assert_eq!(map.get(1), None);
    }
}
