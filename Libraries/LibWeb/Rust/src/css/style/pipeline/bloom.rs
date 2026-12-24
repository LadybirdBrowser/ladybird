/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The ancestor Bloom filter: a counting filter over the ids, classes and tag names of the elements
//! above the one being matched, maintained as the traversal descends and climbs. A selector whose
//! combinator chain requires an ancestor key the filter lacks cannot match, so its ancestor walk is
//! never run.

use super::super::*;
use crate::css::selector_arena::IdOrClass;
use smallvec::SmallVec;

const KEY_BITS: u32 = 12;
const SLOT_COUNT: usize = 1 << KEY_BITS;
const KEY_MASK: u32 = (1 << KEY_BITS) - 1;

/// The most ancestor keys one selector checks against the filter. More would cost more probes than
/// the rejections they add.
const MAX_REQUIRED_HASHES: usize = 4;

/// The bits of a hash, all of which the filters read.
const HASH_BITS: u32 = 2 * KEY_BITS;
const HASH_MASK: u32 = (1 << HASH_BITS) - 1;

/// A filter hash of `HASH_BITS` bits, never zero, so that zero can stand for no hash.
fn hash_of(kind: u32, atom: StyleAtomID) -> u32 {
    let mixed = (u64::from(atom.0) | (u64::from(kind) << 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    ((mixed >> 32) as u32 & HASH_MASK).max(1)
}

/// One bit of the subject's Bloom filter for its namespace.
pub(super) fn namespace_bit(namespace: StyleAtomID) -> u64 {
    1_u64 << (hash_of(5, namespace) & 63)
}

pub(super) fn id_hash(atom: StyleAtomID) -> u32 {
    hash_of(1, atom)
}

pub(super) fn class_hash(atom: StyleAtomID) -> u32 {
    hash_of(2, atom)
}

pub(super) fn tag_hash(atom: StyleAtomID) -> u32 {
    hash_of(3, atom)
}

pub(super) fn attribute_hash(atom: StyleAtomID) -> u32 {
    hash_of(4, atom)
}

/// The ancestor keys a selector entry requires, as filter hashes, in a fixed number of slots so a
/// rule bucket holds them inline: three in the low bits of the words, and the fourth spread over
/// their high bytes. An unused slot is zero.
#[derive(Clone, Copy, Default)]
pub(super) struct AncestorHashes {
    packed: [u32; 3],
}

const _: () = assert!(size_of::<AncestorHashes>() == 12);
const _: () = assert!(HASH_BITS == 24 && MAX_REQUIRED_HASHES == 4);

impl AncestorHashes {
    /// The keys every ancestor compound reached through `A B` and `A > B` from `compound`
    /// necessarily carries, past `A + B` and `A ~ B` too, since siblings share their ancestors.
    /// Only features standing directly in such a compound count, and those of the one selector of
    /// a `:is()`, `:where()` or `&` holding a single one: anything under a negation, a disjunction or
    /// a relative query may hold elsewhere or not at all. Only names written in ASCII lowercase
    /// count, which every document carries as written, and attribute names only where no namespace
    /// is named.
    pub(super) fn required_left_of(compound: crate::css::selector::Selector<'_>) -> Self {
        let mut hashes: SmallVec<[u32; MAX_REQUIRED_HASHES]> = SmallVec::new();
        collect_ancestor_hashes(compound, false, &mut hashes);
        Self::pack(&hashes)
    }

    /// What `required_left_of()` answers for each compound of `selector`, from the leftmost to the subject's.
    pub(super) fn for_chain(selector: crate::css::selector::Selector<'_>) -> SmallVec<[Self; 8]> {
        use crate::css::selector::Combinator;
        let compounds: SmallVec<[_; 8]> = selector.chain().collect();
        let mut result = SmallVec::with_capacity(compounds.len());
        let mut previous = Self::default();
        for compound in compounds.into_iter().rev() {
            previous = match compound.left() {
                Some((Combinator::Descendant | Combinator::ImmediateChild, left)) => {
                    let mut hashes = SmallVec::new();
                    if collect_compound_hashes(left, &mut hashes) {
                        for hash in previous.hashes() {
                            if hashes.len() == MAX_REQUIRED_HASHES {
                                break;
                            }
                            if !hashes.contains(&hash) {
                                hashes.push(hash);
                            }
                        }
                    }
                    Self::pack(&hashes)
                }
                Some((Combinator::NextSibling | Combinator::SubsequentSibling, _)) => previous,
                _ => Self::default(),
            };
            result.push(previous);
        }
        result
    }

    fn pack(hashes: &[u32]) -> Self {
        let slot = |index: usize| hashes.get(index).copied().unwrap_or(0);
        let fourth = slot(3);
        Self {
            packed: std::array::from_fn(|index| slot(index) | ((fourth >> (8 * index)) & 0xFF) << HASH_BITS),
        }
    }

    /// Whether no key is required of the ancestors.
    pub(super) fn is_empty(&self) -> bool {
        self.hashes().next().is_none()
    }

    /// The words the hashes are packed in, for a holder to keep those not zero.
    pub(super) fn packed_words(&self) -> [u32; 3] {
        self.packed
    }

    pub(super) fn from_packed_words(packed: [u32; 3]) -> Self {
        Self { packed }
    }

    /// The hashes, without the unused slots.
    fn hashes(&self) -> impl Iterator<Item = u32> {
        let [first, second, third] = self.packed;
        let fourth = (first >> HASH_BITS) | (second >> HASH_BITS) << 8 | (third >> HASH_BITS) << 16;
        [first & HASH_MASK, second & HASH_MASK, third & HASH_MASK, fourth]
            .into_iter()
            .filter(|&hash| hash != 0)
    }
}

/// Add the keys of the compounds of `selector` an ancestor of its subject matches to `hashes`, from
/// the compound left of the subject's, or from the subject's own where `from_subject`, as for the
/// one selector of a `:is()` standing in a compound an ancestor matches.
fn collect_ancestor_hashes(
    selector: crate::css::selector::Selector<'_>,
    from_subject: bool,
    hashes: &mut SmallVec<[u32; MAX_REQUIRED_HASHES]>,
) {
    use crate::css::selector::Combinator;
    let mut current = selector;
    let mut collects = from_subject;
    loop {
        if collects && !collect_compound_hashes(current, hashes) {
            return;
        }
        let Some((combinator, left)) = current.left() else {
            return;
        };
        current = left;
        collects = match combinator {
            Combinator::Descendant | Combinator::ImmediateChild => true,
            // A sibling's own keys say nothing of the subject's ancestors.
            Combinator::NextSibling | Combinator::SubsequentSibling => false,
            _ => return,
        };
    }
}

/// Add the keys of the first compound of `compound`, one an ancestor matches, to `hashes`, or
/// answer false where the walk goes no further: the compound names the host, which stands above a
/// shadow tree's elements in no tree the filter walks.
fn collect_compound_hashes(
    compound: crate::css::selector::Selector<'_>,
    hashes: &mut SmallVec<[u32; MAX_REQUIRED_HASHES]>,
) -> bool {
    use crate::css::selector::{NamespaceType, PseudoClassType, SimpleSelector};
    use crate::css::selector_arena::Nesting;
    let simple_selectors = compound.first_compound().simple_selectors;
    if simple_selectors.iter().any(|simple| {
        super::super::component_matching::mentions(&simple, &|simple| {
            matches!(simple, SimpleSelector::PseudoClass(pseudo_class) if pseudo_class.pseudo_class == PseudoClassType::Host)
        })
    }) {
        return false;
    }
    let push = |hash: u32, hashes: &mut SmallVec<[u32; MAX_REQUIRED_HASHES]>| {
        if hashes.len() < MAX_REQUIRED_HASHES && !hashes.contains(&hash) {
            hashes.push(hash);
        }
    };
    for simple in simple_selectors.iter() {
        let nested = match &simple {
            SimpleSelector::Id(name) if name.is_ascii_lowercase => {
                push(id_hash(name.name), hashes);
                None
            }
            SimpleSelector::Class(name) if name.is_ascii_lowercase => {
                push(class_hash(name.name), hashes);
                None
            }
            SimpleSelector::TagName(name) if name.name_is_ascii_lowercase => {
                push(tag_hash(name.name), hashes);
                None
            }
            SimpleSelector::Attribute(attribute)
                if attribute.qualified_name.name_is_ascii_lowercase
                    && !matches!(
                        attribute.qualified_name.namespace_type,
                        NamespaceType::Named | NamespaceType::Any
                    ) =>
            {
                push(attribute_hash(attribute.qualified_name.name), hashes);
                None
            }
            SimpleSelector::PseudoClass(pseudo_class)
                if matches!(pseudo_class.pseudo_class, PseudoClassType::Is | PseudoClassType::Where) =>
            {
                pseudo_class.argument_selector_list.single()
            }
            SimpleSelector::Nesting(Nesting::Rule(parent)) => parent.single(),
            _ => None,
        };
        // NB: The one selector of a `:is()` describes the element its compound does, from its own
        //     subject leftwards.
        if let Some(nested) = nested {
            collect_ancestor_hashes(nested, true, hashes);
        }
    }
    true
}

/// A counting filter and the path from a root whose keys it holds.
/// Keep the common part of the path when switching branches.
pub(super) struct AncestorPath {
    pub(super) filter: AncestorFilter,
    ancestors: Vec<(StyleNodeID, SmallVec<[u32; 8]>)>,
}

impl AncestorPath {
    pub(super) fn new() -> Self {
        Self {
            filter: AncestorFilter::new(),
            ancestors: Vec::new(),
        }
    }

    pub(super) fn nodes(&self) -> impl Iterator<Item = StyleNodeID> + '_ {
        self.ancestors.iter().rev().map(|(node, _)| *node)
    }

    /// Make the filter hold exactly the keys of `parent` and its ancestors.
    pub(super) fn enter_parent(&mut self, tree: &super::projection::Projection, parent: Option<StyleNodeID>) {
        self.enter_parent_with(tree, parent, |node| {
            tree.row_of(node).map_or_else(SmallVec::new, super::ancestor_keys_of)
        });
    }

    pub(super) fn enter_parent_with(
        &mut self,
        tree: &super::projection::Projection,
        parent: Option<StyleNodeID>,
        keys_of: impl Fn(StyleNodeID) -> SmallVec<[u32; 8]>,
    ) {
        let held = self.ancestors.last().map(|(node, _)| *node);
        if held == parent {
            return;
        }
        if let Some(node) = parent
            && tree.parent(node) == held
        {
            self.hold_ancestor(node, keys_of(node));
            return;
        }
        // NB: The ancestors held run down from a root, so a parent held among them is held with
        //     all of its own; ascending to it only lets go of those under it.
        if let Some(node) = parent
            && let Some(position) = self.ancestors.iter().rposition(|(held, _)| *held == node)
        {
            self.let_go_of_ancestors_after(position + 1);
            return;
        }
        let mut chain: SmallVec<[StyleNodeID; 32]> = SmallVec::new();
        let mut ancestor = parent;
        let mut held = self.ancestors.iter().rev();
        let mut common = 0;
        while let Some(node) = ancestor {
            // The breadth-first walk often moves between branches of the same depth.
            // Stop as soon as both paths reach the same ancestor.
            if held.next().is_some_and(|(previous, _)| *previous == node) {
                common = held.len() + 1;
                break;
            }
            chain.push(node);
            ancestor = tree.parent(node);
        }
        // At different depths the paths meet only when compared from the root.
        while let Some(&node) = chain.last()
            && self
                .ancestors
                .get(common)
                .is_some_and(|(previous, _)| *previous == node)
        {
            common += 1;
            chain.pop();
        }
        // The next branch can have the same ancestor keys on different nodes.
        // Keep those keys in the filter, but let the path name the actual ancestors.
        for &node in chain.iter().rev() {
            let keys = keys_of(node);
            if let Some((held, previous)) = self.ancestors.get_mut(common)
                && *previous == keys
            {
                *held = node;
            } else {
                self.let_go_of_ancestors_after(common);
                self.hold_ancestor(node, keys);
            }
            common += 1;
        }
        self.let_go_of_ancestors_after(common);
    }

    /// Take the keys of every ancestor held past the first `count` out of the filter.
    fn let_go_of_ancestors_after(&mut self, count: usize) {
        while self.ancestors.len() > count {
            let (_, keys) = self.ancestors.pop().expect("an ancestor was held");
            for key in keys {
                self.filter.remove(key);
            }
        }
    }

    /// Put the keys of `node`, a child of the last ancestor held, into the filter.
    fn hold_ancestor(&mut self, node: StyleNodeID, keys: SmallVec<[u32; 8]>) {
        for &key in &keys {
            self.filter.insert(key);
        }
        self.ancestors.push((node, keys));
    }

    pub(super) fn recycle(&mut self) {
        self.let_go_of_ancestors_after(0);
        super::live::recycle(&mut self.ancestors);
    }

    pub(super) fn heap_size(&self) -> usize {
        self.filter.heap_size()
            + crate::heap_size::vec_bytes(&self.ancestors)
            + self
                .ancestors
                .iter()
                .map(|(_, keys)| crate::heap_size::small_vec_bytes(keys))
                .sum::<usize>()
    }
}

pub(super) type AncestorBits = [u64; SLOT_COUNT / 64];

/// A counting Bloom filter of the keys of the current element's ancestors.
pub(super) struct AncestorFilter {
    /// One bit per slot (512 bytes, 8 cache lines), kept in sync with `counters` so probes stay in L1.
    bits: AncestorBits,
    counters: Box<[u8; SLOT_COUNT]>,
}

impl AncestorFilter {
    pub(super) fn bits(&self) -> &AncestorBits {
        &self.bits
    }

    /// The bytes the filter holds on the heap.
    pub(super) fn heap_size(&self) -> usize {
        size_of_val(&*self.counters)
    }

    pub(super) fn new() -> Self {
        Self {
            bits: [0; SLOT_COUNT / 64],
            counters: Box::new([0; SLOT_COUNT]),
        }
    }

    #[inline(always)]
    fn slots(hash: u32) -> (usize, usize) {
        ((hash & KEY_MASK) as usize, ((hash >> KEY_BITS) & KEY_MASK) as usize)
    }

    #[inline(always)]
    fn has_bit(&self, slot: usize) -> bool {
        self.bits[slot >> 6] & (1_u64 << (slot & 63)) != 0
    }

    /// Hold every key, rejecting nothing.
    pub(super) fn fill(&mut self) {
        self.bits.fill(u64::MAX);
        self.counters.fill(u8::MAX);
    }

    #[inline]
    pub(super) fn insert(&mut self, hash: u32) {
        let (first, second) = Self::slots(hash);
        self.counters[first] = self.counters[first].saturating_add(1);
        self.bits[first >> 6] |= 1_u64 << (first & 63);
        self.counters[second] = self.counters[second].saturating_add(1);
        self.bits[second >> 6] |= 1_u64 << (second & 63);
    }

    /// Removes a hash inserted before. A saturated counter stays saturated, which only costs the
    /// filter some rejections.
    #[inline]
    pub(super) fn remove(&mut self, hash: u32) {
        let (first, second) = Self::slots(hash);
        for slot in [first, second] {
            let count = self.counters[slot];
            if count != u8::MAX {
                let next = count - 1;
                self.counters[slot] = next;
                if next == 0 {
                    self.bits[slot >> 6] &= !(1_u64 << (slot & 63));
                }
            }
        }
    }

    #[inline(always)]
    pub(super) fn might_contain_all(&self, hashes: &AncestorHashes) -> bool {
        let [first_word, second_word, third_word] = hashes.packed;
        let first = first_word & HASH_MASK;
        if first == 0 {
            return true;
        }
        let (first_primary, first_secondary) = Self::slots(first);
        if !self.has_bit(first_primary) {
            return false;
        }
        let second = second_word & HASH_MASK;
        if second == 0 {
            return self.has_bit(first_secondary);
        }
        let (second_primary, second_secondary) = Self::slots(second);
        if !self.has_bit(second_primary) {
            return false;
        }
        let third = third_word & HASH_MASK;
        if third == 0 {
            return self.has_bit(first_secondary) && self.has_bit(second_secondary);
        }
        let (third_primary, third_secondary) = Self::slots(third);
        if !self.has_bit(third_primary) {
            return false;
        }
        let fourth = (first_word >> HASH_BITS) | (second_word >> HASH_BITS) << 8 | (third_word >> HASH_BITS) << 16;
        if fourth != 0 {
            let (primary, secondary) = Self::slots(fourth);
            if !self.has_bit(primary) || !self.has_bit(secondary) {
                return false;
            }
        }
        self.has_bit(first_secondary) && self.has_bit(second_secondary) && self.has_bit(third_secondary)
    }
}

/// A Bloom filter of the keys of the earlier siblings of the element being matched, which a
/// subsequent-sibling combinator rejects on as a descendant combinator does on the ancestor filter.
#[derive(Clone, Copy, Default)]
pub(super) struct SiblingFilter {
    bits: [u64; 4],
}

impl SiblingFilter {
    #[inline(always)]
    fn bits_of(hash: u32) -> [(usize, u64); 2] {
        [hash & 0xff, (hash >> 8) & 0xff].map(|bit| ((bit / 64) as usize, 1_u64 << (bit % 64)))
    }

    /// Hold every key, rejecting nothing.
    pub(super) fn fill(&mut self) {
        self.bits = [u64::MAX; 4];
    }

    #[inline]
    pub(super) fn insert(&mut self, hash: u32) {
        for (word, bit) in Self::bits_of(hash) {
            self.bits[word] |= bit;
        }
    }

    #[inline(always)]
    pub(super) fn might_contain(&self, hash: u32) -> bool {
        let [a, b] = Self::bits_of(hash);
        (self.bits[a.0] & a.1) != 0 && (self.bits[b.0] & b.1) != 0
    }
}

/// What an element matching the subject needs from its siblings. A general sibling
/// selector tests one hash against the filter of all earlier siblings. An adjacent
/// sibling selector can use every required key of the compound just to the left.
pub(super) enum SiblingKey {
    Earlier(u32),
    Previous(u32),
}

impl SiblingKey {
    // The filter hash leaves the high bit of the bucket word free to distinguish the two.
    const PREVIOUS_FLAG: u32 = 1 << 31;

    pub(super) fn required_left_of(subject: crate::css::selector::Selector<'_>) -> Option<Self> {
        use crate::css::selector::Combinator;
        let (combinator, left) = subject.left()?;
        if left.is_relative_anchor() {
            return None;
        }
        match combinator {
            Combinator::NextSibling => {
                let bits = Self::previous_bits(left.required_dispatch_bloom());
                (bits != 0).then_some(Self::Previous(bits))
            }
            Combinator::SubsequentSibling => earlier_sibling_hash(left).map(Self::Earlier),
            _ => None,
        }
    }

    /// Fold the two halves together to fit the bucket word. Collisions only admit extra candidates.
    #[inline]
    pub(super) fn previous_bits(bloom: u64) -> u32 {
        (bloom | (bloom >> 32)) as u32 & !Self::PREVIOUS_FLAG
    }

    pub(super) fn packed(self) -> u32 {
        const { assert!(HASH_MASK & Self::PREVIOUS_FLAG == 0) };
        match self {
            Self::Previous(bits) => bits | Self::PREVIOUS_FLAG,
            Self::Earlier(hash) => hash,
        }
    }

    #[inline]
    pub(super) fn from_packed(word: u32) -> Self {
        if word & Self::PREVIOUS_FLAG == 0 {
            Self::Earlier(word)
        } else {
            Self::Previous(word & !Self::PREVIOUS_FLAG)
        }
    }
}

/// A filter hash a matching earlier sibling must carry. Use only names written in ASCII
/// lowercase, which every document carries as written.
fn earlier_sibling_hash(left: crate::css::selector::Selector<'_>) -> Option<u32> {
    use crate::css::selector::{NamespaceType, SimpleSelector};
    let mut id = None;
    for name in left.ids_and_classes() {
        match name {
            IdOrClass::Class(class) if class.is_ascii_lowercase => return Some(class_hash(class.name)),
            IdOrClass::Id(name) if name.is_ascii_lowercase => id = id.or(Some(id_hash(name.name))),
            _ => {}
        }
    }
    if id.is_some() {
        return id;
    }
    let mut tag = None;
    for simple in left.first_compound().simple_selectors.iter() {
        match &simple {
            SimpleSelector::Attribute(attribute)
                if attribute.qualified_name.name_is_ascii_lowercase
                    && !matches!(
                        attribute.qualified_name.namespace_type,
                        NamespaceType::Named | NamespaceType::Any
                    ) =>
            {
                return Some(attribute_hash(attribute.qualified_name.name));
            }
            SimpleSelector::TagName(name) if name.name_is_ascii_lowercase => {
                tag = tag.or(Some(tag_hash(name.name)));
            }
            _ => {}
        }
    }
    tag
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_required_ancestor_needs_both_bits() {
        let keys = [0x123001, 0x456002, 0x789003, 0xabc004];
        for count in 0..=keys.len() {
            let fourth = if count == 4 { keys[3] } else { 0 };
            let hashes = AncestorHashes {
                packed: std::array::from_fn(|i| {
                    let key = if i < count { keys[i] } else { 0 };
                    key | ((fourth >> (8 * i)) & 0xff) << HASH_BITS
                }),
            };
            let mut filter = AncestorFilter::new();
            for &key in &keys[..count] {
                filter.insert(key);
            }
            assert!(filter.might_contain_all(&hashes));
            for &key in &keys[..count] {
                let (first, second) = AncestorFilter::slots(key);
                for slot in [first, second] {
                    let mask = 1_u64 << (slot & 63);
                    filter.bits[slot >> 6] &= !mask;
                    assert!(!filter.might_contain_all(&hashes));
                    filter.bits[slot >> 6] |= mask;
                }
            }
        }
    }

    fn required_hash_count(text: &str) -> usize {
        let parsed = crate::css::selector_parser::parse_selector_list(
            &text.encode_utf16().collect::<Vec<u16>>()[..],
            &[],
            crate::css::selector_parser::SelectorType::Standalone,
            crate::css::selector_parser::SelectorParsingMode::Standard,
        )
        .expect("a test writes valid selectors");
        let selectors = crate::css::selector::SelectorListRef::pack(&parsed.selectors);
        let selector = selectors.iter().next().expect("a test writes a selector");
        AncestorHashes::required_left_of(selector).hashes().count()
    }

    #[test]
    fn ancestors_are_required_to_carry_attribute_names_and_the_keys_of_a_lone_is() {
        for (selector, count) in [
            ("[data-x] .a", 1),
            ("[data-X] .a", 0),
            ("[*|data-x] .a", 0),
            (".p > [data-x=y] .a", 2),
            (":is(.p .q) .a", 2),
            (":where(.p) > .a", 1),
            (":is(.p, .q) .a", 0),
            (":not(.p) .a", 0),
            (".p :is(.q + .r) .a", 2),
            (".s + .a", 0),
            (":is(.p) .a:is(.q .r)", 1),
        ] {
            assert_eq!(required_hash_count(selector), count, "{selector}");
        }
    }
}
