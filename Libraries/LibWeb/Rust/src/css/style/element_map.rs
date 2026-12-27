/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tables that hold something for a few of the elements.

use super::column::BitColumn;
use super::tree::StyleNodeID;
use crate::cow_map::CowMap;

/// A [`CowMap`] keyed by elements, with a bit per element that says whether the map holds it. A lookup of an element
/// the map does not hold, which is most of them, reads the bit and nothing else.
pub(crate) struct ElementMap<V> {
    /// The elements that have an entry in `entries`, by slot.
    held: BitColumn,
    entries: CowMap<StyleNodeID, V>,
}

impl<V> Default for ElementMap<V> {
    fn default() -> Self {
        Self {
            held: BitColumn::default(),
            entries: CowMap::default(),
        }
    }
}

impl<V> Clone for ElementMap<V> {
    fn clone(&self) -> Self {
        Self {
            held: self.held.clone(),
            entries: self.entries.clone(),
        }
    }
}

impl<V: Clone> ElementMap<V> {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The bytes of the map, without what its values hold on the heap.
    pub(crate) fn heap_size(&self) -> usize {
        self.held.heap_size() + self.entries.heap_size()
    }

    #[inline]
    pub(crate) fn contains_key(&self, element: &StyleNodeID) -> bool {
        self.held.contains(element.element_slot())
    }

    #[inline]
    pub(crate) fn get(&self, element: &StyleNodeID) -> Option<&V> {
        if !self.contains_key(element) {
            return None;
        }
        self.entries.get(element)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, element: &StyleNodeID) -> Option<&mut V> {
        if !self.contains_key(element) {
            return None;
        }
        self.entries.get_mut(element)
    }

    pub(crate) fn insert(&mut self, element: StyleNodeID, value: V) -> Option<V> {
        self.hold(element);
        self.entries.insert(element, value)
    }

    /// The value of `element`, inserting what `make` answers where the map holds none.
    pub(crate) fn get_or_insert_with(&mut self, element: StyleNodeID, make: impl FnOnce() -> V) -> &mut V {
        self.hold(element);
        self.entries.get_or_insert_with(element, make)
    }

    #[inline]
    pub(crate) fn remove(&mut self, element: &StyleNodeID) -> Option<V> {
        if !self.contains_key(element) {
            return None;
        }
        self.held.set(element.element_slot(), false);
        self.entries.remove(element)
    }

    /// Every entry, in no particular order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&StyleNodeID, &V)> {
        self.entries.iter()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values()
    }

    fn hold(&mut self, element: StyleNodeID) {
        let index = element.element_index().expect("the map is keyed by elements");
        self.held.set(index as usize, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fork_keeps_the_entries_it_was_made_with() {
        let (first, second) = (StyleNodeID::element(1), StyleNodeID::element(100));
        let mut map = ElementMap::default();
        assert_eq!(map.insert(first, 1), None);
        let fork = map.clone();
        *map.get_or_insert_with(second, || 2) += 1;
        assert_eq!(map.remove(&first), Some(1));
        assert_eq!(map.remove(&first), None);
        assert_eq!((map.get(&first), map.get(&second)), (None, Some(&3)));
        assert_eq!((fork.get(&first), fork.get(&second)), (Some(&1), None));
        assert!(!map.contains_key(&StyleNodeID::text(1)));
    }
}
