/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The matched declarations cache: an element that matched the same rules and declares the same
//! declarations as one computed before it, under a parent it inherits the same from, takes that
//! element's record without cascading or computing its own, and likewise for the pseudo-elements
//! of an element, which inherit from it as a child does.
//!
//! An element looks first by what it matched, which saves its cascade, and then by what its cascade
//! picked, which finds elements that matched other rules losing to the same declarations.
//!
//! Keep which SVG presentation attributes won with both entries. Shapes that
//! differ only in absolute geometry can take the same record with those fields
//! replaced, without cascading the same declarations again.
//!
//! The cache is the document's: every thread of a pass reads what any of them stored, and it stays
//! from one pass to the next, which is what finds the elements a small restyle adds to a list. A
//! pass holds it shared and only adds to it, each thread claiming a way of a bucket with one
//! compare-exchange. Only between passes, where the engine holds it exclusively, does it let go of
//! anything: as an input every entry may have read moves, and as it fills. The base URLs move with
//! every `history.pushState()`, so then only the entries whose record read them go. As the rules
//! change, the entries go that matched one of those that changed.
//!
//! What a computation reads beyond the key is in the conditions of the entry, which what the
//! computation recorded it read decides. A computation reading something of the element that
//! neither the key nor the conditions name is not stored at all.

use super::super::animations::DeclarationScope;
use super::super::container_queries::ContainerRecords;
use super::super::input_types::StyleEnvironment;
use super::super::*;
use super::cascade::Winner;
use super::compute::RootFontInputs;
use super::matching::ElementMatch;
use super::records::Record;
use super::rule_changes::RuleIndexChanges;
use crate::css::display::FfiDisplay;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

/// How many entries fit a cache line with their tags.
const WAYS: usize = 5;

/// How many consecutive buckets a key may take a way in.
const MAX_PROBES: usize = 4;

/// The most buckets a cache holds, which bounds what it keeps alive.
const MAX_BUCKETS: usize = 512;

/// The fewest buckets a cache holds.
const MIN_BUCKETS: usize = 16;

/// How many elements of a document a cache makes room for one entry per.
const ELEMENTS_PER_ENTRY: usize = 2;

/// How many lookups the hit counts of elements with declarations of their own cover before they
/// start over.
const COUNT_PERIOD: u32 = 1024;

/// What a computation reads of its parent and of the element, besides what the element matched
/// and declares. The entry holds the parent record to compare its inherited groups and keep
/// the identities of its custom properties alive.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct MatchedContext {
    pub(super) parent_color: u32,
    /// The inherited longhands the parent holds as bits, and its effective zoom.
    pub(super) parent_inherited_values: crate::css::computed_value_types::InheritedSetValues,
    pub(super) parent_dependency_flags: u8,
    /// The display of the parent, which is the box the element would be a child of.
    pub(super) parent_display: FfiDisplay,
    pub(super) parent_in_ruby_context: bool,
    /// The custom properties the parent hands down and the ones it holds.
    pub(super) parent_custom_properties: [usize; 2],
    /// The kind of the pseudo-element styled, or `u8::MAX` for the element itself: only the matches
    /// for it are looked at.
    pub(super) pseudo_kind: u8,
    pub(super) adjustment_facts: u32,
    pub(super) language: StyleAtomID,
    pub(super) directionality: StyleAtomID,
    /// How deeply the tree scope of the element is nested and the rank of its unlayered declarations, which order
    /// the element's own declarations among the rules it matched. The scope itself is not here: the instances of
    /// one component are each in a tree of their own, and compute the same from the same rules.
    pub(super) scope_depth: u32,
    pub(super) scope_unlayered_rank: u64,
    /// The tree scope whose `@font-feature-values` the element's font names features through.
    pub(super) font_feature_values_scope: TreeScopeID,
    /// The identity of the counter-style registry of the element's style scope, which its
    /// `list-style-type` or `content` may resolve counter styles against.
    pub(super) counter_style_environment: u64,
}

/// What an element's declarations are told apart by: what it matched, which is known before its
/// cascade, or what its cascade picked.
#[derive(Clone, Copy)]
pub(super) enum Declared<'d> {
    /// The winners are needed only when storing a record.
    Matched(&'d [ElementMatch], &'d [Winner]),
    Picked {
        winners: &'d [Winner],
        custom_winners: &'d [(CustomDeclaration, RetainedStyleValueData)],
        animation_name_scope: DeclarationScope,
        position_try_fallbacks_scope: Option<crate::css::style::tree::TreeScopeID>,
    },
}

/// What an element is looked for by, beside what it matched and declares.
#[derive(Clone, Copy)]
pub(super) struct MatchedKey<'a> {
    hash: u64,
    /// The hash of everything but what the element matched.
    context_hash: u64,
    context: MatchedContext,
    parent: &'a Arc<Record>,
    declares_own: bool,
}

/// What the computation of a record read beyond its key, which its entry answers only where it
/// holds still.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct MatchedConditions {
    /// The font of the document element, where the computation resolved a length against it.
    pub(super) root_font: Option<Option<RootFontInputs>>,
    /// The container sizes used to resolve lengths, if any. Changes to the viewport already
    /// clear the cache. Installation tracks each subject's own containers, even for a hit.
    pub(super) container_sizes: Option<[Option<f64>; 2]>,
    /// Whether the computation read the parent's value of a property that does not inherit, which
    /// only the same parent's record tells.
    pub(super) reads_parent_reset_values: bool,
}

/// Geometry for which the specified value can go straight into an SVG element's
/// computed style. Pixel lengths on SVG elements compute without zoom.
fn is_reusable_svg_geometry(property: u16, value: &RetainedStyleValueData) -> bool {
    use crate::css::property_metadata::property_id as prop;
    use crate::css::style_value::StyleValueData;
    if property == prop::D {
        return matches!(value.optional_data(), Some(StyleValueData::BasicShape { .. }));
    }
    let Some(StyleValueData::Length { unit, value }) = value.optional_data() else {
        return false;
    };
    *unit == crate::css::style_compute::px_length_unit()
        && value.is_finite()
        && match property {
            prop::X | prop::Y | prop::CX | prop::CY => true,
            prop::R | prop::WIDTH | prop::HEIGHT => *value >= 0.0,
            _ => false,
        }
}

fn can_reuse_geometry(
    kind: ElementDeclarationKind,
    index: usize,
    declared: &DeclarationEntry,
    written: &RetainedStyleValueData,
    winners: &[Winner],
) -> bool {
    use crate::css::property_metadata::property_id as prop;
    let id = declared.property();
    if kind != ElementDeclarationKind::SvgPresentationAttribute
        || declared.operator() != CascadeOperator::Declared
        || winners.is_empty()
        || !is_reusable_svg_geometry(id, written)
    {
        return false;
    }
    if !winners
        .iter()
        .any(|winner| winner.property == id && winner.source == WinnerSource::Element(kind) && winner.index == index)
    {
        // A preliminary winner such as revert-layer can roll back to this attribute.
        return false;
    }
    // Logical sizes may still win over width and height.
    if matches!(id, prop::WIDTH | prop::HEIGHT)
        && winners
            .iter()
            .any(|winner| matches!(winner.property, prop::INLINE_SIZE | prop::BLOCK_SIZE))
    {
        return false;
    }
    true
}

struct OwnDeclaration {
    kind: ElementDeclarationKind,
    declared: DeclarationEntry,
    written: RetainedStyleValueData,
    reusable_geometry: bool,
}

enum EntryDeclarations {
    Matched {
        matches: Box<[ElementMatch]>,
        /// Whether the record names the shadow tree its declarations came from, as one with an `animation-name` of a
        /// shadow tree's sheet does. It then answers for the elements of that tree alone, which the matches of two
        /// trees with the same sheets tell apart only by their scopes. See
        /// https://drafts.csswg.org/css-shadow-1/#tree-scoped-name
        in_one_tree: bool,
    },
    Picked {
        winners: Box<[Winner]>,
        custom_winners: Box<[(CustomDeclaration, RetainedStyleValueData)]>,
        animation_name_scope: DeclarationScope,
        position_try_fallbacks_scope: Option<crate::css::style::tree::TreeScopeID>,
    },
}

struct Entry {
    hash: u64,
    context: MatchedContext,
    conditions: MatchedConditions,
    declarations: EntryDeclarations,
    /// What the element declared. An element declaring values equal to these declares the same, as an inline style
    /// set through script holds values of its own.
    declared: Box<[OwnDeclaration]>,
    custom_declared: Box<[(CustomDeclaration, RetainedStyleValueData)]>,
    record: Arc<Record>,
    /// The parent's record, which holds the groups and custom properties the context names.
    parent: Arc<Record>,
}

const _: fn() = || {
    fn assert_shared_between_threads<T: Send + Sync>() {}
    assert_shared_between_threads::<Entry>();
};

/// What `node` declares itself, in the order the cascade reads the kinds of its declarations.
fn declared_by(
    state: &RetainedState,
    node: StyleNodeID,
) -> impl Iterator<
    Item = (
        ElementDeclarationKind,
        usize,
        &DeclarationEntry,
        &RetainedStyleValueData,
    ),
> {
    ElementDeclarationKind::ALL.into_iter().flat_map(move |kind| {
        state
            .element_declarations
            .declarations(node, kind)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(move |(index, (declared, written))| (kind, index, declared, written))
    })
}

/// The custom properties `node` declares itself.
fn custom_declared_by(
    state: &RetainedState,
    node: StyleNodeID,
) -> impl Iterator<Item = (&CustomDeclaration, &RetainedStyleValueData)> {
    let custom = state.element_declarations.custom(node);
    custom
        .into_iter()
        .flat_map(|custom| custom.declared().iter().zip(custom.written_values()))
}

impl<'a> MatchedKey<'a> {
    pub(super) fn container_sizes(
        &self,
        state: &RetainedState,
        records: &impl ContainerRecords,
        node: StyleNodeID,
    ) -> [Option<f64>; 2] {
        state
            .container_unit_bases_with(records, node, self.context.pseudo_kind != u8::MAX)
            .length_inputs()
    }

    /// The key of `node`, which matched `matches`, under the parent whose record is `parent`.
    pub(super) fn new(
        state: &RetainedState,
        node: StyleNodeID,
        matches: &[ElementMatch],
        context: MatchedContext,
        parent: &'a Arc<Record>,
        declares_own: bool,
    ) -> Self {
        let mut hasher = crate::fast_hash::fast_hasher();
        if declares_own {
            for (kind, _, declared, written) in declared_by(state, node) {
                (kind as u8).hash(&mut hasher);
                declared.hash(&mut hasher);
                // Changing a pixel length or a path cannot change which declaration
                // wins. Check the actual geometry when taking the record.
                if kind == ElementDeclarationKind::SvgPresentationAttribute
                    && is_reusable_svg_geometry(declared.property(), written)
                {
                    continue;
                }
                crate::css::style_value::style_value_content_hash(written.optional_data()).hash(&mut hasher);
            }
            for (declared, written) in custom_declared_by(state, node) {
                declared.hash(&mut hasher);
                crate::css::style_value::style_value_content_hash(written.optional_data()).hash(&mut hasher);
            }
        }
        // Two parents styled independently can hand down the same values. Hash a few common
        // differences and compare the groups themselves on a hit.
        context.parent_inherited_values.hash(&mut hasher);
        parent.computed_values().font().font_size.raw_value().hash(&mut hasher);
        context.parent_color.hash(&mut hasher);
        context.parent_custom_properties.hash(&mut hasher);
        context.adjustment_facts.hash(&mut hasher);
        context.pseudo_kind.hash(&mut hasher);
        let context_hash = hasher.finish();
        for matched in matches
            .iter()
            .filter(|matched| matched.pseudo_kind == context.pseudo_kind)
        {
            hasher.write_u32(matched.entry);
            hasher.write_u32(matched.context_depth);
        }
        Self {
            hash: hasher.finish(),
            context_hash,
            context,
            parent,
            declares_own,
        }
    }

    pub(super) fn declares_own(&self) -> bool {
        self.declares_own
    }

    /// What tells this key from others, short of comparing what it names.
    pub(super) fn hash(&self) -> u64 {
        self.hash
    }

    /// This key, looking for what `winners` and `custom_winners` were picked by a cascade.
    pub(super) fn for_picked(
        &self,
        winners: &[Winner],
        custom_winners: &[(CustomDeclaration, RetainedStyleValueData)],
    ) -> Self {
        let mut hasher = crate::fast_hash::fast_hasher();
        self.context_hash.hash(&mut hasher);
        winners.hash(&mut hasher);
        for (declared, written) in custom_winners {
            declared.hash(&mut hasher);
            written.pointer().hash(&mut hasher);
        }
        Self {
            hash: hasher.finish(),
            ..*self
        }
    }

    /// The tag of the entries of this key, which is never that of an empty way.
    fn tag(&self) -> u32 {
        tag_of(self.hash)
    }
}

fn tag_of(hash: u64) -> u32 {
    (hash >> 32) as u32 | 1
}

/// Track how often this thread finds a match for elements with declarations of their own.
#[derive(Default)]
pub(super) struct OwnDeclarationLookups {
    hits: u32,
    misses: u32,
    lookups: u32,
}

impl OwnDeclarationLookups {
    /// Whether looking for the next element with declarations of its own is worth its cost.
    pub(super) fn worth_looking(&mut self) -> bool {
        self.lookups += 1;
        if self.lookups == COUNT_PERIOD {
            self.lookups = 0;
            self.hits = 0;
            self.misses = 0;
        }
        // A hit saves a cascade and a computation, which cost some twenty lookups that miss.
        // Each miss can now store both a matched and a cascaded entry. Keep the
        // initial sample small when every element has a different inline style.
        self.misses < 16 || self.hits * 20 >= self.misses
    }

    pub(super) fn note_answer(&mut self, found: bool) {
        match found {
            true => self.hits += 1,
            false => self.misses += 1,
        }
    }
}

#[repr(C, align(64))]
struct Bucket {
    tags: [AtomicU32; WAYS],
    entries: [AtomicPtr<Entry>; WAYS],
}

const _: () = assert!(size_of::<Bucket>() == 64);

impl Bucket {
    fn new() -> Self {
        Self {
            tags: [const { AtomicU32::new(0) }; WAYS],
            entries: [const { AtomicPtr::new(std::ptr::null_mut()) }; WAYS],
        }
    }

    /// Take `entry` into a free way, or hand it back where none is.
    fn claim(&self, tag: u32, entry: *mut Entry) -> Result<(), *mut Entry> {
        for way in 0..WAYS {
            if self.entries[way]
                .compare_exchange(std::ptr::null_mut(), entry, Ordering::Release, Ordering::Relaxed)
                .is_ok()
            {
                self.tags[way].store(tag, Ordering::Release);
                return Ok(());
            }
        }
        Err(entry)
    }

    /// The entries in the ways tagged `tag`.
    fn tagged(&self, tag: u32) -> impl Iterator<Item = &Entry> {
        (0..WAYS).filter_map(move |way| {
            if self.tags[way].load(Ordering::Relaxed) != tag {
                return None;
            }
            // SAFETY: A way holds null or an entry nothing frees while the cache is shared, and the
            //         acquire load sees the writes that made it.
            unsafe { self.entries[way].load(Ordering::Acquire).as_ref() }
        })
    }

    fn is_full(&self) -> bool {
        // Writers claim ways in order and nothing leaves a bucket while the table is shared.
        !self.entries[WAYS - 1].load(Ordering::Relaxed).is_null()
    }
}

/// The cache: buckets of ways, a table a pass reads and adds to through shared references. Nothing
/// leaves it but through an exclusive reference, so an entry a thread reads outlives its read.
#[derive(Default)]
pub(super) struct MatchedDeclarationsCache {
    buckets: OnceLock<Box<[Bucket]>>,
    entries: AtomicU32,
}

fn buckets_for(elements: usize) -> usize {
    (elements / ELEMENTS_PER_ENTRY / WAYS)
        .next_power_of_two()
        .clamp(MIN_BUCKETS, MAX_BUCKETS)
}

fn new_buckets(count: usize) -> Box<[Bucket]> {
    (0..count).map(|_| Bucket::new()).collect()
}

fn probe(buckets: &[Bucket], hash: u64) -> impl Iterator<Item = &Bucket> {
    let mask = buckets.len() - 1;
    let first = hash as usize & mask;
    (0..MAX_PROBES).map(move |offset| &buckets[(first + offset) & mask])
}

impl MatchedDeclarationsCache {
    /// The record of the element or pseudo-element of `key` with the declarations `declared`, against
    /// the document element's font `root_font`, with what its computation read, where an entry
    /// answers for it.
    pub(super) fn find(
        &self,
        state: &RetainedState,
        node: StyleNodeID,
        declared: Declared<'_>,
        key: &MatchedKey<'_>,
        root_font: Option<RootFontInputs>,
        records: &impl ContainerRecords,
    ) -> Option<(Arc<Record>, MatchedConditions)> {
        let buckets = self.buckets.get()?;
        let mut container_sizes = None;
        for bucket in probe(buckets, key.hash) {
            for entry in bucket.tagged(key.tag()) {
                if let Some(record) = entry.answer(state, node, declared, key, root_font, || {
                    *container_sizes.get_or_insert_with(|| key.container_sizes(state, records, node))
                }) {
                    return Some((record, entry.conditions));
                }
            }
            if !bucket.is_full() {
                break;
            }
        }
        None
    }

    /// Keep `record` for the elements of `key`, where one of its buckets has room. Styling goes on
    /// without it when the buckets are full or another thread already stored the same result.
    /// Two threads storing at the same time can still each take a way.
    pub(super) fn insert(
        &self,
        state: &RetainedState,
        node: StyleNodeID,
        declared_by_cascade: Declared<'_>,
        key: MatchedKey<'_>,
        conditions: MatchedConditions,
        record: Arc<Record>,
    ) {
        let buckets = self.buckets.get_or_init(|| new_buckets(MIN_BUCKETS));
        let mut candidates = probe(buckets, key.hash);
        let bucket = loop {
            let Some(bucket) = candidates.next() else {
                return;
            };
            if bucket
                .tagged(key.tag())
                .any(|entry| entry.stores(declared_by_cascade, &key, conditions))
            {
                return;
            }
            if !bucket.is_full() {
                break bucket;
            }
        };
        let winners = match declared_by_cascade {
            Declared::Matched(_, winners) | Declared::Picked { winners, .. } => winners,
        };
        let (declared, custom_declared) = match key.declares_own {
            true => (
                declared_by(state, node)
                    .map(|(kind, index, declared, written)| OwnDeclaration {
                        kind,
                        declared: *declared,
                        written: written.clone(),
                        reusable_geometry: can_reuse_geometry(kind, index, declared, written, winners),
                    })
                    .collect(),
                custom_declared_by(state, node)
                    .map(|(declared, written)| (*declared, written.clone()))
                    .collect(),
            ),
            false => (Default::default(), Default::default()),
        };
        let entry = Box::into_raw(Box::new(Entry {
            hash: key.hash,
            context: key.context,
            conditions,
            declarations: match declared_by_cascade {
                Declared::Matched(matches, _) => EntryDeclarations::Matched {
                    matches: matches
                        .iter()
                        .filter(|matched| matched.pseudo_kind == key.context.pseudo_kind)
                        .copied()
                        .collect(),
                    in_one_tree: record.rare().declaration_scopes.name_shadow_tree(),
                },
                Declared::Picked {
                    winners,
                    custom_winners,
                    animation_name_scope,
                    position_try_fallbacks_scope,
                } => EntryDeclarations::Picked {
                    winners: winners.into(),
                    custom_winners: custom_winners.into(),
                    animation_name_scope,
                    position_try_fallbacks_scope,
                },
            },
            declared,
            custom_declared,
            record,
            parent: key.parent.clone(),
        }));
        match bucket.claim(key.tag(), entry) {
            Ok(()) => {
                self.entries.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: The entry was just made, and nothing else names it.
            Err(entry) => drop(unsafe { Box::from_raw(entry) }),
        }
    }

    /// Let go of every entry: an input they may have read moved.
    pub(super) fn forget(&mut self) {
        let Some(buckets) = self.buckets.take() else {
            return;
        };
        for bucket in &buckets {
            for entry in &bucket.entries {
                let entry = entry.load(Ordering::Relaxed);
                if !entry.is_null() {
                    // SAFETY: The cache holds the entry alone, and is held exclusively.
                    drop(unsafe { Box::from_raw(entry) });
                }
            }
        }
        *self.entries.get_mut() = 0;
    }

    /// Make room for the pass over a document of `elements` elements that follows: more buckets
    /// where the document grew or the cache filled, and none of its entries where it is as large
    /// as it goes and filled.
    pub(super) fn prepare(&mut self, elements: usize) {
        let entries = *self.entries.get_mut() as usize;
        let buckets = self.buckets.get_or_init(|| new_buckets(buckets_for(elements)));
        let count = buckets.len();
        if entries * 4 > count * WAYS * 3 && count == MAX_BUCKETS {
            self.forget();
            self.buckets.get_or_init(|| new_buckets(MAX_BUCKETS));
            return;
        }
        let filling = entries * 2 > count * WAYS;
        let wanted = buckets_for(elements)
            .max(if filling { count * 2 } else { count })
            .min(MAX_BUCKETS);
        if wanted != count {
            self.rebuild(wanted, |_| true);
        }
    }

    /// Let go of the entries whose computation read something of `moved`.
    pub(super) fn forget_reading(&mut self, moved: StyleEnvironment) {
        self.retain(|entry| !entry.record.rare().reads.environment_reads.intersects(moved));
    }

    /// Let go of what the update of the rule index that made `changes` moves. An element matching
    /// none of the entries that left, nor any that arrived, keeps its style, and so do the entries
    /// here that name what it matched.
    pub(super) fn note_rule_index_update(&mut self, changes: &RuleIndexChanges) {
        // NB: The entries of another user agent index may stand for other selectors by their numbers.
        if changes.user_agent_moved {
            self.forget();
            return;
        }
        self.retain(|entry| match &entry.declarations {
            EntryDeclarations::Matched { matches, .. } => {
                !matches.iter().any(|matched| changes.entry_left(matched.entry))
            }
            // NB: What a cascade picked names rules, which may declare something else now.
            EntryDeclarations::Picked { .. } => false,
        });
    }

    /// Let go of the entries but those `keep` answers for.
    fn retain(&mut self, keep: impl Fn(&Entry) -> bool) {
        if *self.entries.get_mut() != 0 {
            let count = self.buckets.get().map_or(0, |buckets| buckets.len());
            self.rebuild(count, keep);
        }
    }

    /// Move the entries `keep` answers for to a table of `count` buckets, and let go of the others.
    fn rebuild(&mut self, count: usize, keep: impl Fn(&Entry) -> bool) {
        let Some(buckets) = self.buckets.get_mut() else {
            return;
        };
        let rebuilt = new_buckets(count);
        let mut kept = 0;
        for entry in buckets.iter().flat_map(|bucket| &bucket.entries) {
            let entry = entry.load(Ordering::Relaxed);
            // SAFETY: A way holds null or an entry, and the cache is held exclusively.
            let Some((hash, keeps)) = (unsafe { entry.as_ref() }).map(|entry| (entry.hash, keep(entry))) else {
                continue;
            };
            if keeps && probe(&rebuilt, hash).any(|bucket| bucket.claim(tag_of(hash), entry).is_ok()) {
                kept += 1;
            } else {
                // SAFETY: The entry just left the buckets holding it, which go below.
                drop(unsafe { Box::from_raw(entry) });
            }
        }
        *buckets = rebuilt;
        *self.entries.get_mut() = kept;
    }

    /// Counts the cache's table and entries, and the records only it holds, toward the worker caches.
    pub(super) fn report_memory(&self, report: &mut crate::css::style::memory_report::MemoryReport) {
        use crate::css::style::memory_report::MemoryOwner;
        let Some(buckets) = self.buckets.get() else {
            return;
        };
        report.add(MemoryOwner::WorkerCaches, std::mem::size_of_val(&**buckets));
        for entry in buckets.iter().flat_map(|bucket| &bucket.entries) {
            // SAFETY: A way holds null or an entry nothing frees while the cache is shared.
            let Some(entry) = (unsafe { entry.load(Ordering::Acquire).as_ref() }) else {
                continue;
            };
            let bytes = size_of::<Entry>()
                + match &entry.declarations {
                    EntryDeclarations::Matched { matches, .. } => std::mem::size_of_val(&**matches),
                    EntryDeclarations::Picked {
                        winners,
                        custom_winners,
                        ..
                    } => std::mem::size_of_val(&**winners) + std::mem::size_of_val(&**custom_winners),
                }
                + std::mem::size_of_val(&*entry.declared)
                + std::mem::size_of_val(&*entry.custom_declared);
            report.add(MemoryOwner::WorkerCaches, bytes);
            if report.sizer.first_sight(Arc::as_ptr(&entry.record)) {
                report.add(MemoryOwner::WorkerCaches, size_of::<Record>());
            }
        }
    }
}

impl Drop for MatchedDeclarationsCache {
    fn drop(&mut self) {
        self.forget();
    }
}

impl EntryDeclarations {
    fn are(&self, declared: Declared<'_>, pseudo_kind: u8) -> bool {
        match (self, declared) {
            (
                Self::Matched {
                    matches: held,
                    in_one_tree,
                },
                Declared::Matched(matches, _),
            ) => {
                let in_tree = |matched: &ElementMatch| (matched.in_any_tree(), in_one_tree.then_some(matched.scope));
                held.iter().map(in_tree).eq(matches
                    .iter()
                    .filter(|matched| matched.pseudo_kind == pseudo_kind)
                    .map(in_tree))
            }
            (
                Self::Picked {
                    winners: held_winners,
                    custom_winners: held_custom_winners,
                    animation_name_scope: held_scope,
                    position_try_fallbacks_scope: held_position_try_fallbacks_scope,
                },
                Declared::Picked {
                    winners,
                    custom_winners,
                    animation_name_scope,
                    position_try_fallbacks_scope,
                },
            ) => {
                *held_scope == animation_name_scope
                    && *held_position_try_fallbacks_scope == position_try_fallbacks_scope
                    && **held_winners == *winners
                    && held_custom_winners
                        .iter()
                        .map(|(declared, written)| (*declared, written.pointer()))
                        .eq(custom_winners
                            .iter()
                            .map(|(declared, written)| (*declared, written.pointer())))
            }
            _ => false,
        }
    }
}

impl Entry {
    /// Whether this entry has the key and cascade of the element, before checking its own declarations.
    fn is_of(&self, declared: Declared<'_>, key: &MatchedKey<'_>) -> bool {
        self.hash == key.hash
            && self.context == key.context
            && self.declarations.are(declared, key.context.pseudo_kind)
            && self.inherits_as(key.parent)
    }

    fn inherits_as(&self, parent: &Record) -> bool {
        let held = &self.parent;
        if held.payloads.shares_inherited_groups_with(&parent.payloads) {
            return true;
        }

        // Keep the specified values a child can resolve against its own currentcolor, and
        // check both the payloads and the computed longhands stored beside them.
        held.effective_color_scheme() == parent.effective_color_scheme()
            && held.has_identical_inheritance_sources(parent)
            && crate::css::computed_values::INHERITED_SET_GROUPS
                .into_iter()
                .all(|group| {
                    let first = held.payloads[group].as_ptr();
                    let second = parent.payloads[group].as_ptr();
                    // SAFETY: Each record holds the payload of this group.
                    unsafe { crate::css::computed_values::groups_hold_the_same(group, first, second) }
                })
    }

    /// The record for the element of `key`, if this entry can supply it.
    fn answer(
        &self,
        state: &RetainedState,
        node: StyleNodeID,
        declared: Declared<'_>,
        key: &MatchedKey<'_>,
        root_font: Option<RootFontInputs>,
        container_sizes: impl FnOnce() -> [Option<f64>; 2],
    ) -> Option<Arc<Record>> {
        if !self.is_of(declared, key)
            || self.conditions.root_font.is_some_and(|read| read != root_font)
            || (self.conditions.reads_parent_reset_values && !Arc::ptr_eq(&self.parent, key.parent))
            || self
                .conditions
                .container_sizes
                .is_some_and(|sizes| sizes != container_sizes())
        {
            return None;
        }
        if !key.declares_own {
            return (self.declared.is_empty() && self.custom_declared.is_empty()).then(|| self.record.clone());
        }
        self.record_for_element_declarations(state, node)
    }

    /// Matching declarations in the same order pick the same winners when
    /// only the values of ordinary SVG geometry declarations differ.
    fn record_for_element_declarations(&self, state: &RetainedState, node: StyleNodeID) -> Option<Arc<Record>> {
        let mut changes = smallvec::SmallVec::<[_; 4]>::new();
        let mut own = declared_by(state, node);
        for held in &self.declared {
            let (source, _, property, value) = own.next()?;
            if held.kind != source || &held.declared != property {
                return None;
            }
            if &held.written == value {
                continue;
            }
            let id = held.declared.property();
            if !held.reusable_geometry
                || !is_reusable_svg_geometry(id, value)
                || !self.can_replace_geometry(id, &held.written)
            {
                return None;
            }
            changes.push((id, value));
        }
        if own.next().is_some()
            || !self
                .custom_declared
                .iter()
                .map(|(declared, written)| (*declared, written))
                .eq(custom_declared_by(state, node).map(|(declared, written)| (*declared, written)))
        {
            return None;
        }
        if changes.is_empty() {
            return Some(self.record.clone());
        }
        let mut record = self.record.copy_without_a_name();
        record.payloads.replace_svg_geometry(&changes)?;
        // The new geometry leaves every group holding images unchanged.
        record.settle_view_dependency_flags(self.record.dependency_flags_for_a_slot());
        Some(Arc::new(record))
    }

    /// Only patch a winning attribute when the record holds its value directly in the
    /// group we can replace.
    fn can_replace_geometry(&self, property: u16, old: &RetainedStyleValueData) -> bool {
        let rare = self.record.rare();
        self.context.adjustment_facts & bridge::element_adjustment_fact::IS_SVG_ELEMENT != 0
            && matches!(rare.longhand_home, super::records::LonghandHome::Groups)
            && rare.value_facts.value_read_in_place(property).is_none()
            && self.record.payloads.value(property) == old
    }

    /// Keep a single candidate for a given key and its conditions. In particular, when a rule
    /// overrides geometry, storing each different size would fill the bucket with entries the
    /// next element cannot use. A hit still checks all declarations in answer().
    fn stores(&self, declared: Declared<'_>, key: &MatchedKey<'_>, conditions: MatchedConditions) -> bool {
        self.conditions == conditions
            && (!conditions.reads_parent_reset_values || Arc::ptr_eq(&self.parent, key.parent))
            && self.is_of(declared, key)
    }
}

#[cfg(test)]
impl MatchedDeclarationsCache {
    /// Have the entries of pseudo-elements, or those of elements, answer with `wrong`.
    pub(super) fn poison_with(&self, wrong: &Arc<Record>, pseudo_elements: bool) {
        let buckets = self.buckets.get().expect("the pass kept records");
        for entry in buckets.iter().flat_map(|bucket| &bucket.entries) {
            // SAFETY: A way holds null or an entry nothing frees while the cache is shared, and a
            //         test's pass on one thread reads none of them while this writes.
            let Some(entry) = (unsafe { entry.load(Ordering::Acquire).as_mut() }) else {
                continue;
            };
            if (entry.context.pseudo_kind != u8::MAX) == pseudo_elements {
                entry.record = wrong.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::counters::StyleCounter;
    use super::super::test_support::{
        add_class, add_rules, add_sheet, allocate_nodes, assert_live_matches_cold, document_with_children, live_record,
        records_equal, relations, remove_class, run_style_update, set_tag, start_live, start_live_on,
    };
    use super::*;
    use crate::css::style_value::{RetainedStyleValueData, StyleValueData};

    fn reused(engine: &StyleEngine) -> u64 {
        engine.retained.live_counters.get(StyleCounter::ReusedElements as u32)
    }

    fn matched_declarations(engine: &StyleEngine) -> &MatchedDeclarationsCache {
        engine
            .retained
            .live_style
            .as_ref()
            .expect("the engine runs")
            .matched_declarations()
    }

    impl MatchedDeclarationsCache {
        fn entry_count(&self) -> usize {
            self.buckets.get().map_or(0, |buckets| {
                buckets
                    .iter()
                    .flat_map(|bucket| &bucket.entries)
                    .filter(|entry| !entry.load(Ordering::Relaxed).is_null())
                    .count()
            })
        }
    }

    /// `root -> [first -> child, second -> child]`, with `source` for its rules.
    fn two_parents(source: &str) -> (StyleEngine, Vec<StyleNodeID>) {
        let (mut engine, nodes) = document_with_children(3);
        let children = allocate_nodes(&mut engine, 2);
        for (&child, parent) in children.iter().zip([nodes[1], nodes[2]]) {
            engine.record_tree_delta(child, None, Some(relations(Some(parent), None, None)));
            set_tag(&mut engine, child, "div");
        }
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, source);
        let mut all = nodes;
        all.extend(children);
        (engine, all)
    }

    #[test]
    fn svg_shapes_reuse_the_style_but_keep_their_own_geometry() {
        use crate::css::property_metadata::property_id as prop;
        let (mut engine, nodes) = document_with_children(13);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            sheet,
            ".fixed { width: 1px; } .logical { inline-size: 1px; }",
        );
        for (index, &node) in nodes.iter().enumerate().skip(1) {
            engine.set_element_adjustment_facts(node, bridge::element_adjustment_fact::IS_SVG_ELEMENT);
            set_tag(&mut engine, node, "rect");
            let rules = super::super::test_support::parse_rules(&format!(
                "rect {{ x: {index}px; width: {index}px; fill: red; }}"
            ));
            engine.set_element_declared_properties(
                node,
                ElementDeclarationKind::SvgPresentationAttribute,
                super::super::super::specified_value::element_declared_properties(
                    rules[0].declarations.properties().iter(),
                ),
            );
        }
        start_live(&mut engine, nodes[0]);
        assert!(reused(&engine) > 0);
        // Distinct coordinates should not each leave a matched entry behind.
        assert!(matched_declarations(&engine).entry_count() < nodes.len() - 1);
        let length = |engine: &StyleEngine, node: StyleNodeID, property: u16| {
            let record = live_record(engine, node);
            let Some(StyleValueData::Length { value, .. }) = record.effective_value(property).optional_data() else {
                panic!("expected a length");
            };
            *value
        };
        for (index, &node) in nodes.iter().enumerate().skip(1) {
            assert_eq!(length(&engine, node, prop::X), index as f64);
            assert_eq!(length(&engine, node, prop::WIDTH), index as f64);
            add_class(&mut engine, node, "fixed");
        }
        run_style_update(&mut engine, nodes[0]);
        for (index, &node) in nodes.iter().enumerate().skip(1) {
            assert_eq!(length(&engine, node, prop::X), index as f64);
            assert_eq!(length(&engine, node, prop::WIDTH), 1.0);
            remove_class(&mut engine, node, "fixed");
            add_class(&mut engine, node, "logical");
        }
        run_style_update(&mut engine, nodes[0]);
        for &node in &nodes[1..] {
            assert_eq!(length(&engine, node, prop::WIDTH), 1.0);
        }
        assert_live_matches_cold(&mut engine, nodes[0]);
        let rules = super::super::test_support::parse_rules("rect { width: revert-layer; }");
        for &node in &nodes[1..] {
            remove_class(&mut engine, node, "logical");
            engine.element_declarations.set_inline_for_test(
                node,
                super::super::super::specified_value::element_declared_properties(
                    rules[0].declarations.properties().iter(),
                ),
            );
        }
        run_style_update(&mut engine, nodes[0]);
        for (index, &node) in nodes.iter().enumerate().skip(1) {
            assert_eq!(length(&engine, node, prop::WIDTH), index as f64);
        }
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn an_element_takes_the_record_an_element_of_a_pass_before_it_kept() {
        let (mut engine, nodes) = document_with_children(3);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".item { width: 1px; font-size: 12px; }");
        add_class(&mut engine, nodes[1], "item");
        start_live(&mut engine, nodes[0]);
        let before = reused(&engine);
        add_class(&mut engine, nodes[2], "item");
        run_style_update(&mut engine, nodes[0]);
        assert_eq!(reused(&engine), before + 1);
        assert!(Arc::ptr_eq(
            &live_record(&engine, nodes[1]),
            &live_record(&engine, nodes[2])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn a_rule_change_leaves_no_record_computed_from_the_rules_before_it() {
        let (mut engine, nodes) = document_with_children(3);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".item { width: 1px; }");
        add_class(&mut engine, nodes[1], "item");
        start_live(&mut engine, nodes[0]);
        assert_ne!(matched_declarations(&engine).entry_count(), 0);
        add_rules(&mut engine, sheet, ".item { width: 2px; }");
        add_class(&mut engine, nodes[2], "item");
        run_style_update(&mut engine, nodes[0]);
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn a_rule_change_leaves_the_records_of_elements_it_does_not_reach() {
        let (mut engine, nodes) = document_with_children(9);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        let changed = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".kept { width: 1px; } .reached { width: 2px; }");
        add_rules(&mut engine, changed, ".changed { width: 3px; }");
        for (&node, class) in nodes[1..].iter().zip(["kept", "reached", "changed"]) {
            add_class(&mut engine, node, class);
        }
        start_live(&mut engine, nodes[0]);

        let before = reused(&engine);
        engine.detach_sheet(changed, TreeScopeID::DOCUMENT);
        let arrived = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            arrived,
            ".changed { width: 4px; } .reached { height: 5px; }",
        );
        for (&node, class) in nodes[4..].iter().zip(["kept", "reached", "changed"]) {
            add_class(&mut engine, node, class);
        }
        run_style_update(&mut engine, nodes[0]);
        assert!(reused(&engine) > before);
        assert!(Arc::ptr_eq(
            &live_record(&engine, nodes[1]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn moved_base_urls_leave_only_the_records_that_resolved_no_url() {
        use crate::css::property_metadata::property_id as prop;
        let (mut engine, nodes) = document_with_children(5);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            sheet,
            ".plain { width: 1px; } .painted { fill: url(paint.svg#fill); }",
        );
        let move_base_url = |engine: &mut StyleEngine, base_url: &str| {
            engine.retained.document_resource_contexts.document_base_url = base_url.as_bytes().into();
            engine
                .retained
                .document_style_computation_inputs
                .style_sheet_resource_contexts_version += 1;
        };
        let fill = |engine: &StyleEngine, node: StyleNodeID| {
            let record = live_record(engine, node);
            let value = record.effective_value(prop::FILL).data();
            String::from_utf16(&crate::css::serialize::serialize_style_value_to_utf16(value)).unwrap()
        };
        move_base_url(&mut engine, "https://example.com/first/");
        add_class(&mut engine, nodes[1], "plain");
        add_class(&mut engine, nodes[2], "painted");
        start_live(&mut engine, nodes[0]);
        assert_eq!(
            fill(&engine, nodes[2]),
            r##"url("https://example.com/first/paint.svg#fill")"##
        );

        move_base_url(&mut engine, "https://example.com/second/");
        let before = reused(&engine);
        add_class(&mut engine, nodes[3], "plain");
        add_class(&mut engine, nodes[4], "painted");
        run_style_update(&mut engine, nodes[0]);
        assert_eq!(reused(&engine), before + 1);
        assert!(Arc::ptr_eq(
            &live_record(&engine, nodes[1]),
            &live_record(&engine, nodes[3])
        ));
        assert_eq!(
            fill(&engine, nodes[4]),
            r##"url("https://example.com/second/paint.svg#fill")"##
        );
    }

    #[test]
    fn children_inherit_equal_fonts_built_for_different_parents() {
        let (mut engine, nodes) = two_parents(
            ".one { font-size: 24px; width: 10px; } .two { font-size: 24px; width: 20px; } \
             .child { height: 2em; } .tall { line-height: 3; }",
        );
        add_class(&mut engine, nodes[1], "one");
        add_class(&mut engine, nodes[2], "two");
        add_class(&mut engine, nodes[3], "child");
        start_live(&mut engine, nodes[0]);
        add_class(&mut engine, nodes[4], "child");
        run_style_update(&mut engine, nodes[0]);
        assert!(Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);

        add_class(&mut engine, nodes[2], "tall");
        run_style_update(&mut engine, nodes[0]);
        assert!(!Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn parents_inheriting_otherwise_keep_their_children_apart() {
        let (mut engine, nodes) = two_parents(
            ".small { font-size: 10px; color: rgb(1, 1, 1); } .large { font-size: 20px; color: rgb(2, 2, 2); } \
             .child { width: 2em; background-color: currentcolor; }",
        );
        add_class(&mut engine, nodes[1], "small");
        add_class(&mut engine, nodes[2], "large");
        add_class(&mut engine, nodes[3], "child");
        add_class(&mut engine, nodes[4], "child");
        start_live(&mut engine, nodes[0]);
        assert!(!Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn a_parent_of_the_same_inherited_style_takes_its_children_along() {
        let (mut engine, nodes) = two_parents(".narrow { width: 1px; } .wide { width: 2px; } .child { height: 3px; }");
        add_class(&mut engine, nodes[1], "narrow");
        add_class(&mut engine, nodes[2], "wide");
        add_class(&mut engine, nodes[3], "child");
        start_live(&mut engine, nodes[0]);
        add_class(&mut engine, nodes[4], "child");
        run_style_update(&mut engine, nodes[0]);
        assert!(Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn container_units_reuse_a_record_until_one_container_resizes() {
        use crate::css::css_pixels::CssPixels;
        use crate::layout::style_snapshot::CommittedGeometry;

        let (mut engine, nodes) =
            two_parents(".container { display: block; container-type: inline-size; } .child { width: 50cqw; }");
        let geometry = |node, width| CommittedGeometry {
            node,
            content_width_raw: CssPixels::from_integer(width).raw_value(),
            content_height_raw: 0,
            has_committed_box: true,
        };
        add_class(&mut engine, nodes[1], "container");
        add_class(&mut engine, nodes[2], "container");
        engine.apply_layout_style_snapshot_commit(&[geometry(nodes[1], 200), geometry(nodes[2], 200)]);
        add_class(&mut engine, nodes[3], "child");
        start_live(&mut engine, nodes[0]);
        add_class(&mut engine, nodes[4], "child");
        run_style_update(&mut engine, nodes[0]);
        assert!(Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));

        engine.apply_layout_style_snapshot_commit(&[geometry(nodes[2], 300)]);
        // This test runs the style pass without the host that notifies the container's dependents.
        engine.record_container_query_input(nodes[4]);
        run_style_update(&mut engine, nodes[0]);
        assert!(!Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn an_explicit_inherit_of_a_reset_property_reads_the_very_parent() {
        let (mut engine, nodes) =
            two_parents(".narrow { width: 1px; } .wide { width: 2px; } .child { width: inherit; }");
        add_class(&mut engine, nodes[1], "narrow");
        add_class(&mut engine, nodes[2], "wide");
        add_class(&mut engine, nodes[3], "child");
        start_live(&mut engine, nodes[0]);
        add_class(&mut engine, nodes[4], "child");
        run_style_update(&mut engine, nodes[0]);
        assert!(!Arc::ptr_eq(
            &live_record(&engine, nodes[3]),
            &live_record(&engine, nodes[4])
        ));
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn a_root_font_moving_leaves_no_length_resolved_against_it() {
        let (mut engine, nodes) = document_with_children(3);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            sheet,
            ".small { font-size: 10px; } .large { font-size: 20px; } .item { width: 2rem; }",
        );
        add_class(&mut engine, nodes[0], "small");
        add_class(&mut engine, nodes[1], "item");
        start_live(&mut engine, nodes[0]);
        remove_class(&mut engine, nodes[0], "small");
        add_class(&mut engine, nodes[0], "large");
        add_class(&mut engine, nodes[2], "item");
        run_style_update(&mut engine, nodes[0]);
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn the_cache_holds_no_more_than_its_table_holds() {
        const ELEMENTS: usize = 6000;
        let (mut engine, nodes) = document_with_children(ELEMENTS);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        let source: String = (0..ELEMENTS)
            .map(|index| format!(".class{index} {{ width: {index}px; }} "))
            .collect();
        add_rules(&mut engine, sheet, &source);
        for (index, &node) in nodes.iter().enumerate().skip(1) {
            add_class(&mut engine, node, &format!("class{index}"));
        }
        start_live(&mut engine, nodes[0]);
        let live = engine.retained.live_style.as_ref().expect("the engine runs");
        assert!(!live.has_pending());
        let entries = live.matched_declarations().entry_count();
        assert_ne!(entries, 0);
        assert!(entries <= MAX_BUCKETS * WAYS, "{entries} entries");
        // Compare computed styles without the reference matcher checking every rule against every element.
        let failures = engine.self_check_failures(nodes[0], None);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn elements_with_one_key_resolve_a_font_once() {
        let (mut engine, nodes) = document_with_children(12);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".item { font-size: 13px; }");
        start_live(&mut engine, nodes[0]);
        let requests = |engine: &StyleEngine| engine.retained.counters.get(Counter::FontResolutionRequests);
        let before = requests(&engine);
        for &node in &nodes[1..] {
            add_class(&mut engine, node, "item");
        }
        run_style_update(&mut engine, nodes[0]);
        assert_eq!(requests(&engine), before + 1);
        assert_live_matches_cold(&mut engine, nodes[0]);
    }

    #[test]
    fn a_full_bucket_hands_back_what_it_has_no_way_for() {
        let bucket = Bucket::new();
        let mut entries = [0_usize; WAYS + 1];
        let pointers: Vec<*mut Entry> = entries
            .iter_mut()
            .map(|entry| std::ptr::from_mut(entry).cast::<Entry>())
            .collect();
        for &pointer in &pointers[..WAYS] {
            assert!(bucket.claim(3, pointer).is_ok());
        }
        assert!(bucket.is_full());
        assert_eq!(bucket.claim(3, pointers[WAYS]), Err(pointers[WAYS]));
    }

    #[test]
    fn a_document_decides_how_many_buckets_a_cache_starts_with() {
        assert_eq!(buckets_for(0), MIN_BUCKETS);
        assert_eq!(buckets_for(1000), 128);
        assert_eq!(buckets_for(usize::MAX / 2), MAX_BUCKETS);
    }

    /// What a key of the stress test below is told apart by, and holds its element's parent to.
    fn stress_context(state: &RetainedState, node: StyleNodeID, parent: &Arc<Record>, index: u32) -> MatchedContext {
        let facts = state.projection.facts(node).expect("the node is an element");
        MatchedContext {
            parent_color: parent.payloads.current_color(),
            parent_inherited_values: parent.payloads.inherited_values(),
            parent_dependency_flags: parent.facts().publication_dependency_flags(),
            parent_display: parent.facts().display(),
            parent_in_ruby_context: parent.facts().in_ruby_context(),
            parent_custom_properties: [0, 0],
            pseudo_kind: u8::MAX,
            adjustment_facts: index,
            language: facts.language(),
            directionality: facts.directionality(),
            scope_depth: 0,
            scope_unlayered_rank: 0,
            font_feature_values_scope: TreeScopeID::DOCUMENT,
            counter_style_environment: 0,
        }
    }

    #[test]
    fn threads_adding_and_reading_at_once_find_only_what_was_stored_for_their_key() {
        const RECORDS: usize = 8;
        const KEYS: u32 = 512;
        const ROUNDS: u32 = 32;
        const WRITERS: u32 = 4;
        const READERS: u32 = 4;
        let (mut engine, nodes) = document_with_children(RECORDS + 3);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        let source: String = (0..RECORDS)
            .map(|index| format!(".class{index} {{ width: {}px; }} ", index + 1))
            .collect();
        add_rules(&mut engine, sheet, &source);
        for (index, &node) in nodes[1..=RECORDS].iter().enumerate() {
            add_class(&mut engine, node, &format!("class{index}"));
        }
        // An element with declarations of its own, whose values every entry of its keys retains.
        let declaring = nodes[RECORDS + 1];
        let plain = nodes[RECORDS + 2];
        // NB: A value no other test holds, as tests run side by side and small numbers are shared.
        let written = RetainedStyleValueData::from_owned(StyleValueData::Number { value: 8675309.25 });
        engine.element_declarations.set_inline_for_test(
            declaring,
            vec![(
                DeclarationEntry::new(
                    crate::css::property_metadata::property_id::MARGIN_LEFT,
                    false,
                    CascadeOperator::Declared,
                ),
                written.clone_retained(),
            )],
        );
        start_live_on(&mut engine, nodes[0], 1);
        let parent = live_record(&engine, nodes[0]);
        let records: Vec<Arc<Record>> = nodes[1..=RECORDS]
            .iter()
            .map(|&node| live_record(&engine, node))
            .collect();
        let parent_count = Arc::strong_count(&parent);
        let record_counts: Vec<usize> = records.iter().map(Arc::strong_count).collect();
        let written_count =
            crate::css::style_value_arc::StyleValueArc::strong_count(&written.clone_retained().into_arc());

        let mut cache = MatchedDeclarationsCache::default();
        let state = &engine.retained;
        let key_of = |index: u32| {
            // Every eighth key names the element declaring its own, whose entries retain them.
            let declares_own = index.is_multiple_of(8);
            let node = if declares_own { declaring } else { plain };
            let key = MatchedKey::new(
                state,
                node,
                &[],
                stress_context(state, node, &parent, index),
                &parent,
                declares_own,
            );
            (node, key)
        };
        let record_of = |index: u32| &records[index as usize % RECORDS];
        let mut hits = 0_u64;
        for round in 0..ROUNDS {
            let writing = std::sync::atomic::AtomicU32::new(WRITERS);
            let start = std::sync::Barrier::new((WRITERS + READERS) as usize);
            let table = &cache;
            hits += std::thread::scope(|scope| {
                for writer in 0..WRITERS {
                    let (writing, start, key_of, record_of) = (&writing, &start, &key_of, &record_of);
                    scope.spawn(move || {
                        start.wait();
                        // Give every writer another chance to encounter already stored keys,
                        // starting at a different key in each thread.
                        for index in 0..KEYS * 2 {
                            let index = (index + writer * KEYS / WRITERS) % KEYS;
                            let (node, key) = key_of(index);
                            table.insert(
                                state,
                                node,
                                Declared::Matched(&[], &[]),
                                key,
                                MatchedConditions {
                                    root_font: None,
                                    container_sizes: None,
                                    reads_parent_reset_values: false,
                                },
                                record_of(index).clone(),
                            );
                        }
                        writing.fetch_sub(1, Ordering::Release);
                    });
                }
                let readers: Vec<_> = (0..READERS)
                    .map(|reader| {
                        let (writing, start, key_of, record_of) = (&writing, &start, &key_of, &record_of);
                        scope.spawn(move || {
                            let mut hits = 0_u64;
                            start.wait();
                            let mut index = reader * KEYS / READERS;
                            // One sweep over all keys after the last writer is done, too.
                            let mut left = KEYS;
                            while left != 0 {
                                if writing.load(Ordering::Acquire) == 0 {
                                    left -= 1;
                                }
                                index = (index + 1) % KEYS;
                                let (node, key) = key_of(index);
                                if let Some((record, _)) =
                                    table.find(state, node, Declared::Matched(&[], &[]), &key, None, state)
                                {
                                    assert!(
                                        Arc::ptr_eq(&record, record_of(index)),
                                        "key {index} found another's record"
                                    );
                                    // Have the refcount and the payloads of what was found raced on.
                                    let kept = record.clone();
                                    assert!(records_equal(&kept, record_of(index)));
                                    hits += 1;
                                }
                            }
                            hits
                        })
                    })
                    .collect();
                readers
                    .into_iter()
                    .map(|reader| reader.join().expect("a reader finishes"))
                    .sum::<u64>()
            });

            // What every thread left is whole: the count holds, and a tag names its entry.
            let held = cache.entry_count();
            assert_eq!(*cache.entries.get_mut() as usize, held);
            for bucket in cache.buckets.get().expect("the writers added") {
                for (tag, entry) in bucket.tags.iter().zip(&bucket.entries) {
                    let tag = tag.load(Ordering::Relaxed);
                    let entry = entry.load(Ordering::Relaxed);
                    // SAFETY: A way holds null or an entry, and the threads are done.
                    match unsafe { entry.as_ref() } {
                        Some(entry) => assert_eq!(tag, tag_of(entry.hash)),
                        None => assert_eq!(tag, 0),
                    }
                }
            }
            // Every way between passes: all entries going, more buckets, the largest table filled.
            match round % 4 {
                0 => cache.forget(),
                1 => cache.prepare(KEYS as usize),
                2 => cache.prepare(MAX_BUCKETS * WAYS * ELEMENTS_PER_ENTRY),
                _ => cache.prepare(0),
            }
        }
        assert_ne!(hits, 0);

        // Nothing but the entries held these, and no entry holds them now.
        cache.forget();
        assert_eq!(Arc::strong_count(&parent), parent_count);
        for (record, count) in records.iter().zip(record_counts) {
            assert_eq!(Arc::strong_count(record), count);
        }
        assert_eq!(
            crate::css::style_value_arc::StyleValueArc::strong_count(&written.clone_retained().into_arc()),
            written_count
        );
    }

    #[test]
    fn colliding_keys_survive_a_full_bucket_and_a_resize() {
        let (mut engine, nodes) = document_with_children(2);
        start_live(&mut engine, nodes[0]);
        let parent = live_record(&engine, nodes[0]);
        let record = live_record(&engine, nodes[1]);
        let state = &engine.retained;
        let mut cache = MatchedDeclarationsCache::default();
        let declared = Declared::Matched(&[], &[]);
        let conditions = MatchedConditions {
            root_font: None,
            container_sizes: None,
            reads_parent_reset_values: false,
        };
        let keys = (0..=WAYS)
            .map(|index| MatchedKey {
                hash: u64::MAX,
                context_hash: 0,
                context: stress_context(state, nodes[1], &parent, index as u32),
                parent: &parent,
                declares_own: false,
            })
            .collect::<Vec<_>>();
        for &key in &keys {
            cache.insert(state, nodes[1], declared, key, conditions, record.clone());
        }
        for elements in [0, 1000] {
            cache.prepare(elements);
            for key in &keys {
                assert!(cache.find(state, nodes[1], declared, key, None, state).is_some());
            }
        }
    }

    #[test]
    fn a_key_stored_already_takes_no_other_way() {
        let (mut engine, nodes) = document_with_children(3);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".item { width: 1px; }");
        add_class(&mut engine, nodes[1], "item");
        start_live(&mut engine, nodes[0]);
        let parent = live_record(&engine, nodes[0]);
        let record = live_record(&engine, nodes[1]);
        let cache = MatchedDeclarationsCache::default();
        let state = &engine.retained;
        let insert = |index: u32, root_font: Option<Option<RootFontInputs>>| {
            let key = MatchedKey::new(
                state,
                nodes[2],
                &[],
                stress_context(state, nodes[2], &parent, index),
                &parent,
                false,
            );
            let conditions = MatchedConditions {
                root_font,
                container_sizes: None,
                reads_parent_reset_values: false,
            };
            cache.insert(
                state,
                nodes[2],
                Declared::Matched(&[], &[]),
                key,
                conditions,
                record.clone(),
            );
            cache.entry_count()
        };
        assert_eq!(insert(0, None), 1);
        assert_eq!(insert(0, None), 1);
        // An entry answering under other conditions does not answer for this one.
        assert_eq!(insert(0, Some(None)), 2);
        assert_eq!(insert(1, None), 3);
    }
}
