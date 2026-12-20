/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The identity space of a document's style nodes, which the host owns.
//!
//! The host mints a node's [`StyleNodeID`] where the node connects, without asking the style engine, and tells the
//! engine of the mint ahead of anything it records about the node. The engine gives an identity back only once no
//! reader can still name its previous node: at the finish of the transaction that retired it, which answers with the
//! identities it released. The host mints those again first, latest released first, so the order identities are
//! reused in is the one the engine kept when it owned the space.

use super::tree::StyleNodeID;

/// The identities of one document's style nodes, in two spaces: elements (with shadow roots and the document), and
/// text nodes.
#[derive(Clone)]
pub struct StyleNodeIdAllocator {
    elements: IdentitySpace,
    texts: IdentitySpace,
}

/// An arrival takes the most recently released identities, followed by consecutive new ones.
/// The host and the engine need the same identities in the same order.
#[derive(Clone)]
pub(crate) struct MintedElements {
    pub(super) reused: smallvec::SmallVec<[StyleNodeID; 1]>,
    pub(super) fresh: std::ops::Range<u32>,
}

impl MintedElements {
    pub(super) fn len(&self) -> usize {
        self.reused.len() + self.fresh.len()
    }

    pub(super) fn only(&self) -> StyleNodeID {
        assert_eq!(self.len(), 1);
        self.iter().next().unwrap()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = StyleNodeID> + Clone {
        self.reused
            .iter()
            .copied()
            .chain(self.fresh.clone().map(StyleNodeID::element))
    }
}

/// One space: the index past every identity minted so far, and the indexes released for reuse.
#[derive(Clone)]
struct IdentitySpace {
    next: u32,
    released: Vec<u32>,
}

impl IdentitySpace {
    /// Index 0 is never an identity.
    const fn new() -> Self {
        Self {
            next: 1,
            released: Vec::new(),
        }
    }

    fn mint(&mut self) -> u32 {
        self.released.pop().unwrap_or_else(|| {
            let index = self.next;
            self.next += 1;
            index
        })
    }
}

impl Default for StyleNodeIdAllocator {
    fn default() -> Self {
        Self {
            elements: IdentitySpace::new(),
            texts: IdentitySpace::new(),
        }
    }
}

impl StyleNodeIdAllocator {
    /// How many text identities the next batch can reuse before allocating new ones.
    /// The rest have never been handed out, so there is no state to clear for them.
    pub(super) fn reusable_text_count(&self) -> usize {
        self.texts.released.len()
    }

    /// Mints an identity for an element, a shadow root or the document.
    #[cfg(test)]
    fn mint_element(&mut self) -> StyleNodeID {
        self.mint_elements(1).only()
    }

    /// Mints an identity for a text node.
    pub fn mint_text(&mut self) -> StyleNodeID {
        StyleNodeID::text(self.texts.mint())
    }

    /// Mint the identities of the elements and shadow roots in an arrival.
    pub(super) fn mint_elements(&mut self, count: usize) -> MintedElements {
        let reused = self.elements.released.len().min(count);
        let first = self.elements.next;
        let new_count = u32::try_from(count - reused).expect("element index space exhausted");
        self.elements.next = first
            .checked_add(new_count)
            .filter(|&end| end <= super::tree::TEXT_STYLE_NODE_BIT)
            .expect("element index space exhausted");
        let start = self.elements.released.len() - reused;
        MintedElements {
            reused: self
                .elements
                .released
                .drain(start..)
                .rev()
                .map(StyleNodeID::element)
                .collect(),
            fresh: first..self.elements.next,
        }
    }

    /// Takes back the identities a transaction's finish released, in the order it released them.
    pub fn release(&mut self, released: &[u32]) {
        for node in released.iter().filter_map(|&raw| StyleNodeID::from_raw(raw)) {
            match node.text_index() {
                Some(index) => self.texts.released.push(index),
                None => self.elements.released.push(node.raw()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_minted_past_the_last_until_some_are_released() {
        let mut allocator = StyleNodeIdAllocator::default();
        assert_eq!(allocator.mint_element(), StyleNodeID::element(1));
        assert_eq!(allocator.mint_element(), StyleNodeID::element(2));
        assert_eq!(allocator.mint_text(), StyleNodeID::text(1));
        allocator.release(&[StyleNodeID::element(1).raw(), StyleNodeID::text(1).raw()]);
        assert_eq!(allocator.reusable_text_count(), 1);
        assert_eq!(allocator.mint_text(), StyleNodeID::text(1));
        assert_eq!(allocator.reusable_text_count(), 0);
        assert_eq!(allocator.mint_text(), StyleNodeID::text(2));
        assert_eq!(allocator.mint_element(), StyleNodeID::element(1));
        assert_eq!(allocator.mint_element(), StyleNodeID::element(3));
    }

    #[test]
    fn reused_identities_are_a_prefix_of_the_batch() {
        let mut allocator = StyleNodeIdAllocator::default();
        let nodes = allocator.mint_elements(3);
        assert!(nodes.reused.is_empty());
        assert_eq!(nodes.fresh, 1..4);
        allocator.release(&nodes.iter().map(|node| node.raw()).collect::<Vec<_>>());
        assert_eq!(allocator.mint_elements(1).reused.len(), 1);
        let nodes = allocator.mint_elements(3);
        assert_eq!(nodes.reused.len(), 2);
        assert_eq!(nodes.fresh, 4..5);
        assert_eq!(nodes.iter().collect::<Vec<_>>(), [2, 1, 4].map(StyleNodeID::element));
        assert_eq!(allocator.mint_element(), StyleNodeID::element(5));
    }

    #[test]
    fn only_a_new_slot_needs_room_in_the_element_identity_space() {
        let mut allocator = StyleNodeIdAllocator::default();
        allocator.elements.next = super::super::tree::TEXT_STYLE_NODE_BIT - 1;
        let last = allocator.mint_element();
        allocator.release(&[last.raw()]);
        assert_eq!(allocator.mint_elements(0).len(), 0);
        assert_eq!(allocator.mint_element(), last);
    }

    #[test]
    #[should_panic(expected = "element index space exhausted")]
    fn a_batch_cannot_issue_a_text_identity_for_an_element() {
        let mut allocator = StyleNodeIdAllocator::default();
        allocator.elements.next = super::super::tree::TEXT_STYLE_NODE_BIT - 1;
        allocator.mint_elements(2);
    }

    #[test]
    fn the_latest_released_identity_is_minted_first() {
        let mut allocator = StyleNodeIdAllocator::default();
        let minted: Vec<_> = (0..3).map(|_| allocator.mint_element().raw()).collect();
        allocator.release(&minted);
        assert_eq!(allocator.mint_element().raw(), minted[2]);
        assert_eq!(allocator.mint_element().raw(), minted[1]);
    }
}
