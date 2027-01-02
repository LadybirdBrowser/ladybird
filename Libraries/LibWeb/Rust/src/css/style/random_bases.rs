/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.csswg.org/css-values-5/#random-caching
//! The random base value each random caching key of the document has been given.

use super::RetainedState;
use super::tree::StyleNodeID;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The random base values a document's random functions have drawn, by random caching key. The
/// key's document is the engine's own; its element is the node, or none for an `element-shared`
/// sharing.
#[derive(Clone, Default)]
pub(crate) struct RandomBaseValues {
    /// The keys whose element is null, by name, shared with a fork until either side writes it.
    document: crate::cow_map::CowMap<Box<[u16]>, f64>,
    /// The keys that name an element. Few elements draw, and those draw few names, so only they
    /// have a row and a row is searched in order. Shared with a fork until either side writes it.
    elements: crate::cow_map::CowMap<StyleNodeID, Vec<NamedBaseValue>>,
    /// Raised once any key has a value, and never lowered. The host watches it so that an element losing its
    /// identity asks for keys only once some element can have any.
    have_been_drawn: Arc<AtomicBool>,
    source: RandomSource,
}

/// A name's base value in an element's row.
pub(crate) type NamedBaseValue = (Box<[u16]>, f64);

/// The row of an element that has no style node, which the element holds: the engine moves the row in as the element
/// loses its node, and out to the node it gets next. Whichever of the element and the engine lets go of it last frees
/// it, so an element that never gets a node again takes its keys with it.
pub(crate) type ParkedBaseValues = Arc<Mutex<Vec<NamedBaseValue>>>;

/// A uniform pseudo-random source: a SplitMix64 generator, which the system seeds.
/// NB: A copy carries on from where the source is, so it draws what the source draws next.
#[derive(Clone)]
struct RandomSource {
    state: u64,
}

impl Default for RandomSource {
    fn default() -> Self {
        let mut seed = [0u8; 8];
        ak::fill_with_random(&mut seed);
        Self {
            state: u64::from_ne_bytes(seed),
        }
    }
}

impl RandomSource {
    /// A pseudo-random real number in `[0, 1)`, from a uniform distribution.
    fn draw(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut bits = self.state;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        bits ^= bits >> 31;
        // The top 53 bits fill the mantissa exactly, so the quotient is below one.
        (bits >> 11) as f64 / (1_u64 << 53) as f64
    }
}

impl RandomBaseValues {
    /// The base value of a key, drawn the first time the key is asked for. A key that names an
    /// element with no identity draws every time: nothing could find it again.
    pub(crate) fn ensure(&mut self, node: Option<StyleNodeID>, name: &[u16], element_shared: bool) -> f64 {
        if element_shared {
            if let Some(&value) = self.document.get(name) {
                return value;
            }
            self.have_been_drawn.store(true, Ordering::Relaxed);
            let value = self.source.draw();
            self.document.insert(name.into(), value);
            return value;
        }
        let Some(node) = node else {
            return self.source.draw();
        };
        if let Some(value) = self.get(node, name, false) {
            return value;
        }
        let value = self.source.draw();
        self.row_mut(node).push((name.into(), value));
        value
    }

    /// The base value of a key, if it has been drawn.
    pub(crate) fn get(&self, node: StyleNodeID, name: &[u16], element_shared: bool) -> Option<f64> {
        if element_shared {
            return self.document.get(name).copied();
        }
        self.elements
            .get(&node)?
            .iter()
            .find(|(row_name, _)| **row_name == *name)
            .map(|(_, value)| *value)
    }

    /// An element's row, which may be new.
    fn row_mut(&mut self, node: StyleNodeID) -> &mut Vec<NamedBaseValue> {
        self.have_been_drawn.store(true, Ordering::Relaxed);
        self.elements.entry(node).or_default()
    }

    /// Takes the keys that name an element, with their values, as the element loses its identity.
    pub(crate) fn take_element_values(&mut self, node: StyleNodeID) -> Vec<NamedBaseValue> {
        if !self.elements.contains_key(&node) {
            return Vec::new();
        }
        self.elements.remove(&node).unwrap_or_default()
    }

    /// Give up the keys of an identity that retires. An identity can be minted again for another
    /// element, which must not see this one's values; the element itself took its own along when
    /// it lost the identity.
    pub(crate) fn retire(&mut self, node: StyleNodeID) {
        if self.elements.contains_key(&node) {
            self.elements.remove(&node);
        }
    }
}

/// A random caching key a style computation of `node` needs the base value of, which has not
/// been drawn. A pass draws none itself: the key is drawn between passes, as a font is resolved,
/// and the element is styled again.
pub(crate) struct RandomBaseRequest {
    pub(crate) node: StyleNodeID,
    pub(crate) name: Box<[u16]>,
    pub(crate) element_shared: bool,
}

impl RetainedState {
    /// Draw the base value of the random caching key `request` names.
    pub(crate) fn draw_random_base_value(&mut self, request: RandomBaseRequest) {
        self.random_base_values
            .ensure(Some(request.node), &request.name, request.element_shared);
    }

    /// The base value of a random caching key, if it has been drawn.
    pub(crate) fn drawn_random_base_value(&self, node: StyleNodeID, name: &[u16], element_shared: bool) -> Option<f64> {
        self.random_base_values.get(node, name, element_shared)
    }

    /// Give an element's new style node the keys the element kept while it had none.
    pub(crate) fn set_element_random_base_values(&mut self, node: StyleNodeID, row: Vec<NamedBaseValue>) {
        if !row.is_empty() {
            *self.random_base_values.row_mut(node) = row;
        }
    }

    /// Gives a fork of the engine flags of its own in place of those it shares with the host, holding what they hold
    /// now.
    pub(crate) fn detach_host_flags_for_fork(&mut self) {
        let have_been_drawn = self.random_base_values.have_been_drawn.load(Ordering::Relaxed);
        self.random_base_values.have_been_drawn = Arc::new(AtomicBool::new(have_been_drawn));
        self.detach_container_effects_held_for_fork();
        if let Some(font_resolution) = self.font_resolution.as_mut() {
            font_resolution.resolve_for_fork();
        }
    }

    /// Raises `flag`, which the document's host reads, once any random base value has been drawn, rather than a flag of
    /// the engine's own. The engine has none yet.
    pub(crate) fn share_random_base_values_have_been_drawn(&mut self, flag: Arc<AtomicBool>) {
        debug_assert!(!self.random_base_values.have_been_drawn.load(Ordering::Relaxed));
        self.random_base_values.have_been_drawn = flag;
    }

    /// The random base value of the random caching key for a node's style and a sharing name.
    pub(crate) fn ensure_random_base_value(
        &mut self,
        node: Option<StyleNodeID>,
        name: &[u16],
        element_shared: bool,
    ) -> f64 {
        self.random_base_values.ensure(node, name, element_shared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_keeps_its_value_and_an_element_key_retires_with_the_element() {
        let mut values = RandomBaseValues::default();
        let first = StyleNodeID::from_raw(1);
        let second = StyleNodeID::from_raw(2);
        let name = "--shared".encode_utf16().collect::<Vec<_>>();

        let document_value = values.ensure(first, &name, true);
        assert!((0.0..1.0).contains(&document_value));
        assert_eq!(document_value, values.ensure(second, &name, true));

        let element_value = values.ensure(first, &name, false);
        assert_eq!(element_value, values.ensure(first, &name, false));
        values.ensure(second, &name, false);
        assert_eq!(values.document.len(), 1);
        assert_eq!(values.elements.len(), 2);

        values.retire(first.unwrap());
        assert_eq!(values.elements.len(), 1);
        assert_eq!(document_value, values.ensure(second, &name, true));
    }
}
