/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::abspos_inputs::AbsposLayoutInputs;
use super::host_reads::read_arena;
use super::layout_changes::{LayoutChange, queue};
use super::rendered_text::{FfiTextSourceRange, PublishedTextSlot, RenderedTextBoundary, TextContent, TextFragments};
use super::tree_shape::{Chunk, PUBLISHED_ROWS_PER_CHUNK, ShapeWriter, ShapeWrites, TreeShape};
use crate::cow_column::{ColumnSnapshot, CowColumn, CowVec};
use crate::cow_map::{CowMap, CowSet};
use crate::css::computed_values::StyleGroupImageValues;
use crate::css::css_pixels::CssPixelPoint;
use crate::css::style::bridge::{REBUILD_LEVEL, RELAYOUT_LEVEL};
use crate::css::style::element_map::ElementMap;
use crate::css::style::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use crate::css::style::tree::{StyleNodeID, TableSpans};
use crate::css::style::{
    PublishedBoxFacts, PublishedTextSource, StyleEngine, TextStyleParentFacts,
    engine_sample::NeedsHost,
    layout_style::{AnonymousStyleKind, AnonymousStyleOverrides, DerivedStyleRecord, LayoutStyle},
};
use crate::dom::document::KnownLayoutStaleness;
use crate::dom::node_class::NodeClassId;
use crate::fork_vec::ForkVec;
use crate::layout::ComputedValuesView;
use crate::layout::CssPixels;
use crate::layout::node_data::{
    AncestorFact, DomPaintFact, GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE, GENERATED_FOR_FIRST_LETTER,
    GENERATED_FOR_LAST_SYNTHETIC, GENERATED_FOR_MARKER, LayoutStyleRef, MAX_NODE_SLOT_COUNT, NodeData, NodeFlag,
    NodeKind, NodeSlotId, pseudo_kind_of,
};
use crate::layout::node_facts::ReplacedContentFacts;
use crate::layout::tree_mutation::HostCalls;
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintRow};
use crate::painting::record::change_ticks::RowPaintChange;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

crate::render_state::held_node_entries!();

mod installed_styles;
pub(crate) mod main_thread_entries;
mod planned_rows;
mod text_box_trim;

pub(crate) use installed_styles::StyledRows;
pub(crate) use planned_rows::{
    PlannedLinks, PlannedPreOrderLabels, planned_element_row_notes_its_style, planned_record_style_facts,
    planned_style_facts_for_kind, planned_style_flags, planned_style_may_have_facts,
};

pub(crate) use main_thread_entries::MainThreadFfiEntry;

pub(crate) const SLOTS_PER_CHUNK: usize = 256;

/// An entry of the arena's free list: a free slot's index, with the generation of the row it last held in the bits
/// above the index, so that whoever takes the slot names its next row without asking the arena.
pub(crate) fn free_slot_entry(index: u32, generation: u8) -> u32 {
    debug_assert!(index < MAX_NODE_SLOT_COUNT);
    index | (u32::from(generation) << 24)
}

pub(crate) fn free_slot_index(entry: u32) -> u32 {
    entry & ((1 << 24) - 1)
}

/// The slot a free list entry names, for its next row.
pub(crate) fn free_slot_for_next_row(entry: u32) -> NodeSlotId {
    let generation = (entry >> 24) as u8;
    NodeSlotId::new(
        free_slot_index(entry),
        generation.checked_add(1).expect("a reused slot has a generation left"),
    )
}

#[cold]
#[inline(never)]
#[track_caller]
fn invalid_slot_access(id: NodeSlotId) -> ! {
    panic!("invalid layout node arena slot ID {id:?}")
}

#[cold]
#[inline(never)]
#[track_caller]
fn stale_slot_access(id: NodeSlotId, slot_generation: u8, access: &str) -> ! {
    panic!(
        "layout node arena {access} a stale or unused slot: {id:?} has generation {}, the slot {slot_generation}",
        id.generation()
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct IntrinsicSizeCacheKey {
    /// The block size inline sizes were measured at, or the inline size a block size was measured at.
    pub(crate) measured_at_other_axis_size: Option<CssPixels>,
    pub(crate) percentage_basis_inline_size: Option<CssPixels>,
    pub(crate) percentage_basis_block_size: Option<CssPixels>,
    pub(crate) quirks_mode_percentage_basis_block_size: Option<CssPixels>,
    /// Whether the box was measured in a transposed frame, where its sizes are those of the other axes.
    pub(crate) measured_in_transposed_frame: bool,
}

/// An [`IntrinsicSizeCacheKey`] as a cache entry keeps it: the four sizes, zero where absent, and a byte saying which
/// are present and whether the frame was transposed. `CssPixels` has no niche, so four `Option`s take 32 bytes where
/// this takes 20, and every box that was measured keeps a key per measurement.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PackedIntrinsicSizeCacheKey {
    sizes: [CssPixels; 4],
    flags: u8,
}

const _: () = assert!(size_of::<PackedIntrinsicSizeCacheKey>() == 20);

impl PackedIntrinsicSizeCacheKey {
    const TRANSPOSED: u8 = 1 << 4;

    fn new(key: &IntrinsicSizeCacheKey) -> Self {
        let parts = [
            key.measured_at_other_axis_size,
            key.percentage_basis_inline_size,
            key.percentage_basis_block_size,
            key.quirks_mode_percentage_basis_block_size,
        ];
        let mut sizes = [CssPixels::default(); 4];
        let mut flags = if key.measured_in_transposed_frame {
            Self::TRANSPOSED
        } else {
            0
        };
        for (index, part) in parts.into_iter().enumerate() {
            if let Some(size) = part {
                sizes[index] = size;
                flags |= 1 << index;
            }
        }
        Self { sizes, flags }
    }

    /// Whether the parts at `indices` agree, as the `Option`s they were packed from would compare.
    fn parts_agree(&self, other: &Self, indices: &[usize]) -> bool {
        indices
            .iter()
            .all(|&index| (self.flags ^ other.flags) & (1 << index) == 0 && self.sizes[index] == other.sizes[index])
    }

    /// Whether a measurement made under this key answers `probe`: the keys agree on every part the measurement observed.
    fn answers(&self, probe: &Self, observed: ObservedKeyParts) -> bool {
        (self.flags ^ probe.flags) & Self::TRANSPOSED == 0
            && (!observed.other_axis_size || self.parts_agree(probe, &[0]))
            && (!observed.percentage_inline_basis || self.parts_agree(probe, &[1]))
            && (!observed.percentage_block_bases || self.parts_agree(probe, &[2, 3]))
    }
}

/// The parts of its key an intrinsic size measurement read.
#[derive(Clone, Copy)]
struct ObservedKeyParts {
    other_axis_size: bool,
    percentage_inline_basis: bool,
    percentage_block_bases: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct IntrinsicMeasurementDependencies {
    pub(crate) percentage_block_size: bool,
    pub(crate) percentage_inline_basis: bool,
    pub(crate) block_size: bool,
}

impl IntrinsicMeasurementDependencies {
    pub(crate) fn union(self, other: Self) -> Self {
        Self {
            percentage_block_size: self.percentage_block_size || other.percentage_block_size,
            percentage_inline_basis: self.percentage_inline_basis || other.percentage_inline_basis,
            block_size: self.block_size || other.block_size,
        }
    }
}

trait IntrinsicMeasurement: Copy {
    fn observed_key_parts(&self) -> ObservedKeyParts;
}

/// The intrinsic size measurements of one box, each under the key it was measured for, answering every key that agrees
/// with it on the parts it observed. A box is usually measured under one key, so they are kept inline and searched in
/// order, which reads one cache line where a hash map reads several. As a cache it may forget: past a few keys, the
/// oldest goes.
struct IntrinsicMeasurements<V> {
    entries: smallvec::SmallVec<[(PackedIntrinsicSizeCacheKey, V); 1]>,
}

impl<V> Default for IntrinsicMeasurements<V> {
    fn default() -> Self {
        Self {
            entries: smallvec::SmallVec::new(),
        }
    }
}

impl<V> IntrinsicMeasurements<V> {
    const MAXIMUM_ENTRIES: usize = 8;

    fn answer(&self, probe: &IntrinsicSizeCacheKey) -> Option<V>
    where
        V: IntrinsicMeasurement,
    {
        let probe = PackedIntrinsicSizeCacheKey::new(probe);
        self.entries.iter().find_map(|(key, measurement)| {
            key.answers(&probe, measurement.observed_key_parts())
                .then_some(*measurement)
        })
    }

    fn insert(&mut self, key: IntrinsicSizeCacheKey, value: V) {
        let key = PackedIntrinsicSizeCacheKey::new(&key);
        if let Some(entry) = self.entries.iter_mut().find(|(entry_key, _)| *entry_key == key) {
            entry.1 = value;
            return;
        }
        if self.entries.len() == Self::MAXIMUM_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push((key, value));
    }
}

impl IntrinsicMeasurements<IntrinsicInlineSizeMeasurement> {
    /// Whether `probe` finds no answer only because nothing asked yet whether a measurement read its block size.
    fn answer_waits_for_block_size_dependency(&self, probe: &IntrinsicSizeCacheKey) -> bool {
        let probe = PackedIntrinsicSizeCacheKey::new(probe);
        self.entries.iter().any(|(key, measurement)| {
            measurement.depends_on_block_size.is_none()
                && key.answers(
                    &probe,
                    ObservedKeyParts {
                        other_axis_size: false,
                        ..measurement.observed_key_parts()
                    },
                )
        })
    }

    /// Notes for the measurements made in the frame of `probe` whether they read their block size, where that was not
    /// asked yet.
    fn settle_block_size_dependency(&mut self, probe: &IntrinsicSizeCacheKey, depends_on_block_size: bool) {
        let probe = PackedIntrinsicSizeCacheKey::new(probe);
        for (key, measurement) in &mut self.entries {
            if (key.flags ^ probe.flags) & PackedIntrinsicSizeCacheKey::TRANSPOSED == 0 {
                measurement.depends_on_block_size.get_or_insert(depends_on_block_size);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntrinsicSizeCacheKind {
    MinContentInline,
    MaxContentInline,
    MaxContentBlock,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FirstLineMaxContent {
    pub(crate) inline_size_of_content: CssPixels,
    pub(crate) inline_size_of_floats_before_first_clearance: CssPixels,
    pub(crate) clear_of_first_float: u8,
}

impl FirstLineMaxContent {
    pub(crate) fn without_floats(inline_size_of_content: CssPixels) -> Self {
        Self {
            inline_size_of_content,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IntrinsicInlineSizeMeasurement {
    pub(crate) min_content_inline_size: CssPixels,
    pub(crate) max_content_inline_size: CssPixels,
    pub(crate) first_line_max_content: FirstLineMaxContent,
    pub(crate) depends_on_percentage_block_size: bool,
    pub(crate) depends_on_percentage_inline_basis: bool,
    /// Whether the measurement read the block size it was made at, or none where nothing asked that yet.
    pub(crate) depends_on_block_size: Option<bool>,
}

impl IntrinsicInlineSizeMeasurement {
    pub(crate) fn dependencies(&self) -> IntrinsicMeasurementDependencies {
        IntrinsicMeasurementDependencies {
            percentage_block_size: self.depends_on_percentage_block_size,
            percentage_inline_basis: self.depends_on_percentage_inline_basis,
            block_size: self.depends_on_block_size != Some(false),
        }
    }
}

impl IntrinsicMeasurement for IntrinsicInlineSizeMeasurement {
    fn observed_key_parts(&self) -> ObservedKeyParts {
        ObservedKeyParts {
            other_axis_size: self.depends_on_block_size != Some(false),
            percentage_inline_basis: self.depends_on_percentage_inline_basis,
            percentage_block_bases: self.depends_on_percentage_block_size,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IntrinsicBlockSizeMeasurement {
    pub(crate) size: CssPixels,
    pub(crate) depends_on_percentage_block_size: bool,
    pub(crate) depends_on_percentage_inline_basis: bool,
}

impl IntrinsicMeasurement for IntrinsicBlockSizeMeasurement {
    fn observed_key_parts(&self) -> ObservedKeyParts {
        ObservedKeyParts {
            other_axis_size: true,
            percentage_inline_basis: self.depends_on_percentage_inline_basis,
            percentage_block_bases: self.depends_on_percentage_block_size,
        }
    }
}

#[derive(Default)]
struct IntrinsicSizeMaps {
    content_inline_sizes: IntrinsicMeasurements<IntrinsicInlineSizeMeasurement>,
    max_content_block_size: IntrinsicMeasurements<IntrinsicBlockSizeMeasurement>,
}

#[derive(Default)]
struct IntrinsicSizeCacheSlot {
    generation: u8,
    sizes: Option<Box<IntrinsicSizeMaps>>,
}

/// The intrinsic sizes layout measured, kept from one pass to the next. Only layout reads or
/// writes them, so they are the layout stage's scratch; the arena notes the boxes whose sizes
/// went stale in its memo invalidations, which the stage applies before its next run reads any.
#[derive(Default)]
pub(crate) struct IntrinsicSizeCaches {
    slots: super::pass_column::PassColumn<IntrinsicSizeCacheSlot>,
}

impl IntrinsicSizeCaches {
    /// The bytes of the slots and of the maps they hold.
    pub(crate) fn heap_size(&self) -> usize {
        self.slots.heap_size(|slot| {
            slot.sizes.as_ref().map_or(0, |maps| {
                size_of::<IntrinsicSizeMaps>()
                    + crate::heap_size::small_vec_bytes(&maps.content_inline_sizes.entries)
                    + crate::heap_size::small_vec_bytes(&maps.max_content_block_size.entries)
            })
        })
    }

    pub(super) fn cover_slots(&mut self, slot_count: usize) {
        self.slots.cover_slots(slot_count);
    }

    pub(crate) fn drop_entries_of_slot(&mut self, slot: u32) {
        if let Some(slot) = self.slots.row_mut(slot as usize) {
            *slot = IntrinsicSizeCacheSlot::default();
        }
    }

    /// Answers `answer` from the maps of `node`, where they hold what was measured for it.
    fn with_maps<R>(&self, node: NodeSlotId, answer: impl FnOnce(&IntrinsicSizeMaps) -> Option<R>) -> Option<R> {
        self.slots.with_row(node.slot_index() as usize, |slot| {
            let slot = slot?;
            if slot.generation != node.generation() {
                return None;
            }
            answer(slot.sizes.as_ref()?)
        })
    }

    pub(crate) fn max_content_block_size_cache_get(
        &self,
        node: NodeSlotId,
        key: IntrinsicSizeCacheKey,
    ) -> Option<IntrinsicBlockSizeMeasurement> {
        self.with_maps(node, |maps| maps.max_content_block_size.answer(&key))
    }

    fn with_maps_mut(&self, node: NodeSlotId, callback: impl FnOnce(&mut IntrinsicSizeMaps)) {
        self.slots.with_row_mut(node.slot_index() as usize, |slot| {
            if slot.generation != node.generation() {
                *slot = IntrinsicSizeCacheSlot {
                    generation: node.generation(),
                    sizes: None,
                };
            }
            callback(slot.sizes.get_or_insert_with(Box::default));
        });
    }

    pub(crate) fn max_content_block_size_cache_put(
        &self,
        node: NodeSlotId,
        key: IntrinsicSizeCacheKey,
        value: IntrinsicBlockSizeMeasurement,
    ) {
        self.with_maps_mut(node, |maps| maps.max_content_block_size.insert(key, value));
    }

    pub(crate) fn intrinsic_inline_size_measurement_cache_get(
        &self,
        node: NodeSlotId,
        key: IntrinsicSizeCacheKey,
    ) -> Option<IntrinsicInlineSizeMeasurement> {
        self.with_maps(node, |maps| maps.content_inline_sizes.answer(&key))
    }

    /// As `intrinsic_inline_size_measurement_cache_get`, but asks `may_depend_on_block_size` about `node` where a
    /// measurement made at another block size answers `key` unless it read that size.
    // OPTIMIZATION: To answer that takes a walk of the boxes inside `node`, and most boxes are only ever looked up at
    //               the block size they were measured at.
    pub(crate) fn intrinsic_inline_size_measurement_cache_get_at_any_block_size(
        &self,
        node: NodeSlotId,
        key: IntrinsicSizeCacheKey,
        may_depend_on_block_size: impl FnOnce() -> bool,
    ) -> Option<IntrinsicInlineSizeMeasurement> {
        let answer = self.intrinsic_inline_size_measurement_cache_get(node, key);
        if answer.is_some() {
            return answer;
        }
        self.with_maps(node, |maps| {
            maps.content_inline_sizes
                .answer_waits_for_block_size_dependency(&key)
                .then_some(())
        })?;
        let depends_on_block_size = may_depend_on_block_size();
        self.with_maps_mut(node, |maps| {
            maps.content_inline_sizes
                .settle_block_size_dependency(&key, depends_on_block_size);
        });
        self.intrinsic_inline_size_measurement_cache_get(node, key)
    }

    pub(crate) fn intrinsic_inline_size_measurement_cache_put(
        &self,
        node: NodeSlotId,
        key: IntrinsicSizeCacheKey,
        value: IntrinsicInlineSizeMeasurement,
    ) {
        self.with_maps_mut(node, |maps| {
            maps.content_inline_sizes.insert(key, value);
        });
    }
}

#[derive(Clone, Copy, Default)]
struct DefaultScrollShiftAnchorSlot {
    generation: u8,
    anchor: NodeSlotId,
    anchor_is_clipped: bool,
    remembered_scroll_offset: CssPixelPoint,
}

/// A text slot: the generation of the row last using it in the top 8 bits, and where its state is in
/// [`TextSlots::states`] in the low 24, or [`TextNodeSlot::NO_STATE`]. A slot holds at most one state and the arena
/// fewer than 2^24 slots, so the place of a state fits in 24 bits.
#[derive(Clone, Copy)]
struct TextNodeSlot(u32);

const _: () = assert!(size_of::<TextNodeSlot>() == 4);

impl TextNodeSlot {
    const NO_STATE: u32 = (1 << 24) - 1;

    fn generation(self) -> u8 {
        (self.0 >> 24) as u8
    }

    fn state(self) -> u32 {
        self.0 & Self::NO_STATE
    }

    fn set_generation(&mut self, generation: u8) {
        self.0 = (u32::from(generation) << 24) | self.state();
    }

    fn set_state(&mut self, state: u32) {
        assert!(state <= Self::NO_STATE, "text states fit in 24 bits");
        self.0 = (self.0 & !Self::NO_STATE) | state;
    }
}

impl Default for TextNodeSlot {
    fn default() -> Self {
        Self(Self::NO_STATE)
    }
}

/// Each text row's state, and what it publishes for the paint side. A slot is written only through
/// a [`TextStateMut`], which republishes the slot when it drops, or by [`TextSlots::reset`], so
/// the published column cannot fall behind the slots. The states live side by side rather than
/// each in an allocation of its own, in chunks a fork of the arena shares until either side writes
/// one, so forking the arena does not copy every text row's state.
#[derive(Clone, Default)]
struct TextSlots {
    slots: ForkVec<TextNodeSlot>,
    states: CowVec<TextNodeState, TEXT_STATES_PER_CHUNK>,
    /// The places in `states` no slot uses.
    vacant_states: ForkVec<u32>,
    released_states: ForkVec<u32>,
    published: CowColumn<PublishedTextSlot, SLOTS_PER_CHUNK>,
}

impl TextSlots {
    fn state_index(&self, id: NodeSlotId) -> Option<u32> {
        self.slots
            .get(id.slot_index() as usize)
            .filter(|slot| slot.generation() == id.generation() && slot.state() != TextNodeSlot::NO_STATE)
            .map(|slot| slot.state())
    }

    fn state(&self, id: NodeSlotId) -> Option<&TextNodeState> {
        self.state_index(id).map(|state| &self.states[state as usize])
    }

    /// The state of `id`'s slot, for writing. A slot last used by another generation starts over.
    fn state_mut(&mut self, id: NodeSlotId) -> TextStateMut<'_> {
        let index = id.slot_index() as usize;
        if self.slots.len() <= index {
            self.slots.resize_with_default(index + 1);
        }
        if self.slots[index].generation() != id.generation() {
            self.release_state(index);
            self.slots[index].set_generation(id.generation());
        }
        if self.slots[index].state() == TextNodeSlot::NO_STATE {
            let state = match self.vacant_states.pop() {
                Some(state) => state,
                None => {
                    self.states.push(TextNodeState::default());
                    u32::try_from(self.states.len() - 1).expect("text states fit in u32")
                }
            };
            self.slots[index].set_state(state);
        }
        TextStateMut { slots: self, index }
    }

    /// Empties the slot at `index`, if there is one.
    fn reset(&mut self, index: usize) {
        if index < self.slots.len() {
            self.release_state(index);
            self.slots[index] = TextNodeSlot::default();
            self.republish(index);
        }
    }

    /// Lets go of the state of the slot at `index`, if it has one.
    fn release_state(&mut self, index: usize) {
        let state = self.slots[index].state();
        self.slots[index].set_state(TextNodeSlot::NO_STATE);
        if state != TextNodeSlot::NO_STATE {
            self.states[state as usize] = TextNodeState::default();
            self.vacant_states.push(state);
            self.released_states.push(state);
        }
    }

    /// Brings what the slot at `index` publishes in step with it.
    fn republish(&mut self, index: usize) {
        let published = self
            .slots
            .get(index)
            .filter(|slot| slot.state() != TextNodeSlot::NO_STATE)
            .map(|slot| {
                let state = &self.states[slot.state() as usize];
                PublishedTextSlot {
                    generation: slot.generation(),
                    first_letter: state.first_letter,
                    precedes_writing_suggestion: state.precedes_writing_suggestion,
                    rendered: state.content.as_ref().map(|content| content.rendered().clone()),
                }
            })
            .unwrap_or_default();
        if self.published.get(index).is_none() {
            if published.rendered.is_none()
                && published.first_letter.is_invalid()
                && !published.precedes_writing_suggestion
            {
                return;
            }
            self.published.grow_to(index + 1);
        }
        self.published.set(index, published).expect("the column was grown");
    }
}

/// A text slot's state, for writing. Dropping it republishes the slot.
struct TextStateMut<'a> {
    slots: &'a mut TextSlots,
    index: usize,
}

impl Deref for TextStateMut<'_> {
    type Target = TextNodeState;

    fn deref(&self) -> &TextNodeState {
        &self.slots.states[self.slots.slots[self.index].state() as usize]
    }
}

impl DerefMut for TextStateMut<'_> {
    fn deref_mut(&mut self) -> &mut TextNodeState {
        &mut self.slots.states[self.slots.slots[self.index].state() as usize]
    }
}

impl Drop for TextStateMut<'_> {
    fn drop(&mut self) {
        self.slots.republish(self.index);
    }
}

/// How many text states a chunk of [`TextSlots::states`] holds: a write after a fork copies this many.
const TEXT_STATES_PER_CHUNK: usize = 64;

/// The slice of a text node's characters a split box renders, in UTF-16 code units. Text lengths fit in 32 bits
/// (a UTF-16 string counts its code units in a u32), so a text row's state need not spend a pair of usizes on it.
#[derive(Clone, Copy, Default)]
struct TextSourceSlice {
    start: u32,
    length: u32,
}

#[derive(Clone, Default)]
struct TextNodeState {
    source_range: Option<TextSourceSlice>,
    first_letter: NodeSlotId,
    /// Whether the slice ends where a writing suggestion shows. See [`LayoutNodeArena::set_writing_suggestion_slices`].
    precedes_writing_suggestion: bool,
    content: Option<TextContent>,
    /// What a generated text row renders. Generated content has no DOM text node whose characters
    /// the style mirror could hold, so the row keeps the characters it was made with.
    generated_text: Option<ak::Utf16String>,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<TextNodeState>() == 80);

/// How far a document's rows have been written. See [`LayoutNodeArena::rows_version`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct RowsVersion {
    writes: u64,
    /// The part of `writes` that changed what a row is or the row a node is bound to. See
    /// [`LayoutNodeArena::rows_identity_version`].
    identity: u64,
    /// The part of `writes` that gave a row a style record (see [`super::tree_shape::ShapeWrites::style`]).
    style: u64,
    /// The part of `writes` that populated or reset a paintable row.
    population: u64,
    /// The writes to the paint fact tables and the image maps.
    table_writes: u64,
    /// Which copy of the visual context tree the rows are at, which moves when a write copies one a
    /// publication shares or replaces the tree.
    visual_context_tree: u64,
}

impl RowsVersion {
    /// Whether rows published at this version answer what each row is, and the row each node is bound to, as the
    /// arena does at the identity version `identity`.
    pub(crate) fn has_identity_version(&self, identity: u64) -> bool {
        self.identity == identity
    }

    /// See [`LayoutNodeArena::rows_identity_version`].
    pub(crate) fn identity(&self) -> u64 {
        self.identity
    }

    /// Whether rows published at this version answer what each row is and the style record it has as the arena does at
    /// `version`.
    pub(crate) fn has_styles_of(&self, version: RowsVersion) -> bool {
        self.identity == version.identity && self.style == version.style
    }

    /// Whether rows published at this version answer which rows are populated as the arena does at `version`.
    pub(crate) fn has_population_of(&self, version: RowsVersion) -> bool {
        self.identity == version.identity && self.population == version.population
    }

    /// Whether the arena was written past `earlier` at this version, which it never goes back from.
    pub(crate) fn is_past(&self, earlier: RowsVersion) -> bool {
        self.writes > earlier.writes || self.table_writes > earlier.table_writes
    }
}

/// How many slots a chunk of [`LayoutNodeArena::replaced_content_facts`] holds: a write after a fork copies this many.
const REPLACED_CONTENT_FACTS_PER_CHUNK: usize = 128;

#[derive(Clone, Default)]
struct ReplacedContentFactsSlot {
    generation: u8,
    facts: Option<ReplacedContentFacts>,
}

#[derive(Clone, Copy, Default)]
struct SlotMetadata {
    generation: u8,
    /// The [`slot_state`] bits of the slot.
    state: u8,
}

/// What [`SlotMetadata::state`] says of a slot.
mod slot_state {
    /// The slot holds a live row.
    pub(super) const OCCUPIED: u8 = 1 << 0;
    /// The row is in [`super::LayoutNodeArena::nodes_enrolled_for_replaced_content_facts_sync`].
    pub(super) const ENROLLED_FOR_REPLACED_CONTENT_FACTS_SYNC: u8 = 1 << 1;
    /// The kinds of positioned boxes for which the last commit used this slot as a containing block.
    pub(super) const CONTAINS_ABSOLUTE: u8 = 1 << 2;
    pub(super) const CONTAINS_FIXED: u8 = 1 << 3;
}

impl SlotMetadata {
    fn occupied(&self) -> bool {
        self.state & slot_state::OCCUPIED != 0
    }

    /// A slot that becomes live, or is freed, starts with no other state.
    fn set_occupied(&mut self, occupied: bool) {
        self.state = if occupied { slot_state::OCCUPIED } else { 0 };
    }
}

/// What a change does to the boxes above it, the lesser first: line reuse keeps lines across the first, and none across
/// the second.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AncestorInvalidation {
    /// A child list changed, or its box was marked for layout because it did.
    ChildListChange,
    ContentChange,
}

/// Whether a walk up from a change resets the cached intrinsic sizes of the boxes it reaches.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AncestorIntrinsicSizes {
    Kept,
    Reset,
}

/// An ancestor that walks up from changes reached, and the most they did from there up.
#[derive(Clone, Copy)]
struct InvalidatedAncestor {
    node: NodeSlotId,
    invalidation: AncestorInvalidation,
    intrinsic_sizes: AncestorIntrinsicSizes,
}

impl InvalidatedAncestor {
    const NONE: Self = Self {
        node: NodeSlotId::INVALID,
        invalidation: AncestorInvalidation::ChildListChange,
        intrinsic_sizes: AncestorIntrinsicSizes::Kept,
    };
}

/// What boxes a node has, as a change left them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BoxPresence {
    /// The identity of the node, or none for the document.
    pub(crate) style_node: Option<StyleNodeID>,
    /// Whether a row is bound to the node.
    pub(crate) has_layout_box: bool,
    /// Whether the bound row has a committed box.
    pub(crate) has_committed_box: bool,
}

/// Tells the nodes of the document which of them have boxes now.
pub(super) fn tell_nodes_of_boxes(main_thread: &mut MainThread<'_>, nodes: Vec<BoxPresence>) {
    let Some(host) = main_thread.host() else {
        return;
    };
    let Some(document) = host.host_tables().document_told_of_boxes() else {
        return;
    };
    for boxes in nodes {
        let node = match boxes.style_node {
            Some(style_node) => host.engine_memo().style_nodes.node(style_node),
            None => Some(document),
        };
        let Some(node) = node else {
            continue;
        };
        let flags = node.cpp_flags();
        let had_layout_box = flags.has_layout_box();
        flags.set_box_presence(boxes.has_layout_box, boxes.has_committed_box);
        // NB: The documents of the unit tests have no embed elements.
        if !cfg!(test) && had_layout_box != boxes.has_layout_box && node.class_id() == NodeClassId::HTMLEmbedElement {
            crate::html::embed::rendering_changed(main_thread, node);
        }
    }
}

/// The style engine of the arena's document. A shared borrow of the arena reads only the engine's retained state, and
/// changing the engine takes the arena exclusively.
#[derive(Clone, Copy)]
struct ArenaStyleEngine(crate::css::style::StyleEngineHandle);

// SAFETY: Through a shared borrow of the arena, the engine is reached only as its retained state, which is Sync, and a
// mutable borrow of the engine takes the arena exclusively (see [`LayoutNodeArena::with_style_store`] and
// [`LayoutNodeArena::with_style_engine`]). What the handle asks of every borrow of the engine still holds.
unsafe impl Sync for ArenaStyleEngine {}

/// Whether `a` and `b` hold equal payloads in the inherited groups, which are all an anonymous box inherits.
fn style_payloads_equal_in_inherited_groups(a: Option<LayoutStyleRef>, b: Option<LayoutStyleRef>) -> bool {
    style_payloads_equal_in_groups(a, b, |group_index| {
        group_index < crate::css::style::ENGINE_INHERITED_GROUP_COUNT
    })
}

fn style_payloads_equal_in_groups(
    a: Option<LayoutStyleRef>,
    b: Option<LayoutStyleRef>,
    compares: impl Fn(usize) -> bool,
) -> bool {
    if a == b {
        return true;
    }
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    // SAFETY: A row's style is that of the record pinned for it.
    let (a, b) = unsafe { (a.view(), b.view()) };
    crate::css::computed_values::style_groups_equal_in(a, b, compares)
}

/// The image resources a tree build owes the host for a row it stamped, which the host attaches
/// once the layout update the build ran in is over.
#[derive(Clone, Copy)]
pub(crate) enum OwedImageResources {
    /// The row's style resources: the images its style names, and the paint facts that follow,
    /// with whether the row owns the provider of the image its content is replaced with.
    StyleResources { owns_content_replacement_image: bool },
    /// The provider of the image a pseudo-element's generated content names, which the image box
    /// owns, and the box's style resources. The image is named by the style of `style_box`, the
    /// pseudo-element's box or the marker it nests, which the image box inherits from.
    GeneratedImage {
        generator: StyleNodeID,
        style_box: NodeSlotId,
        image: super::tree_plan::GeneratedImage,
    },
}

/// Rows owed image resources, each with what it is owed.
pub(crate) type OwedImageResourcesEntries = Vec<(NodeSlotId, OwedImageResources)>;

/// What the tree builds owe the host in image resources, in the order they came to owe them: stretches the arena
/// listed one row at a time, and stretches of lists the walk of a planned build wrote, which the arena shares with the
/// build rather than copying them.
#[derive(Clone, Default)]
pub(crate) struct OwedImageResourcesList {
    stretches: Vec<OwedImageResourcesStretch>,
}

#[derive(Clone)]
enum OwedImageResourcesStretch {
    Listed(OwedImageResourcesEntries),
    Planned(std::sync::Arc<OwedImageResourcesEntries>, std::ops::Range<usize>),
}

impl OwedImageResourcesList {
    fn push(&mut self, entry: (NodeSlotId, OwedImageResources)) {
        if let Some(OwedImageResourcesStretch::Listed(entries)) = self.stretches.last_mut() {
            entries.push(entry);
            return;
        }
        self.stretches.push(OwedImageResourcesStretch::Listed(vec![entry]));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.stretches.is_empty()
    }

    /// Each row owed image resources, with what it is owed, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (NodeSlotId, OwedImageResources)> + '_ {
        self.stretches.iter().flat_map(|stretch| {
            match stretch {
                OwedImageResourcesStretch::Listed(entries) => entries.as_slice(),
                OwedImageResourcesStretch::Planned(entries, range) => &entries[range.clone()],
            }
            .iter()
            .copied()
        })
    }
}

impl OwedImageResources {
    /// Whether the box owns the provider of the image it shows.
    pub(crate) fn owns_provider(self) -> bool {
        match self {
            Self::StyleResources {
                owns_content_replacement_image,
            } => owns_content_replacement_image,
            Self::GeneratedImage { .. } => true,
        }
    }
}

/// Where an image box that owns the provider of the image it shows stands with it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnedImageProvider {
    /// The host hands the box its provider once the layout update the build ran in is over. Until then the box has no
    /// image.
    Awaited,
    /// The box shows the provider's image, never its element's.
    HandedOver,
}

pub(super) enum SubtreeRemoval {
    AlreadyDetached,
    Detach,
    /// Clear the committed boxes while their enclosing paint order is still known.
    DetachPseudoElement,
}

struct FreedRow {
    slot: NodeSlotId,
    /// The kind the host needs if this removal also detached the row.
    detached_kind: Option<NodeKind>,
}

#[must_use]
pub(crate) struct FreedSubtree {
    /// Each freed row, as it was named before it was freed.
    rows: Vec<FreedRow>,
    /// The style records the rows pinned, which [`LayoutNodeArena::unpin_styles_of`] lets go of.
    pinned_style_records: Vec<u64>,
}

/// The node a layout row can be bound to: an element or text node, named by its identity, a
/// pseudo-element, which has no identity of its own and is named by its generator's identity and
/// its kind, or the document, which is bound to a viewport row.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum BoundNode {
    Identity(StyleNodeID),
    PseudoElement(StyleNodeID, u8),
    Document,
}

impl BoundNode {
    /// The node a row carrying `style_node` can be bound to: the node itself, or the pseudo-element
    /// the row was generated for.
    fn of(style_node: StyleNodeID, generated_for: u8) -> Self {
        if generated_for == 0 {
            BoundNode::Identity(style_node)
        } else {
            BoundNode::PseudoElement(style_node, generated_for)
        }
    }
}

impl FreedSubtree {
    #[cfg(test)]
    pub(crate) fn row_count(&self) -> usize {
        self.rows.len()
    }

    #[cfg(test)]
    pub(crate) fn pinned_style_record_count(&self) -> usize {
        self.pinned_style_records.len()
    }

    /// Delivers all detachment callbacks in tree order, then drops what the host holds for the rows by slot.
    pub(crate) fn tell_host(self, main_thread: &crate::stage::MainThread) {
        if let Some(host_tables) = main_thread.host_tables() {
            for row in &self.rows {
                if let Some(kind) = row.detached_kind {
                    tell_host_of_row_detach(main_thread, row.slot, kind);
                }
            }
            for &FreedRow { slot, .. } in &self.rows {
                host_tables.shown_styles.borrow_mut().remove(&slot);
            }
            // OPTIMIZATION: Most documents have few rows with images or none, so a table without any is not looked at
            //               for each row.
            if !host_tables.rows_with_layer_image_paint_facts.borrow().is_empty() {
                for FreedRow { slot, .. } in &self.rows {
                    host_tables.rows_with_layer_image_paint_facts.borrow_mut().remove(slot);
                }
            }
            if !host_tables.owned_image_providers.borrow().is_empty() {
                for FreedRow { slot, .. } in &self.rows {
                    // NB: The image drops its client set as it goes, which never re-enters the arena.
                    let image = host_tables.owned_image_providers.borrow_mut().remove(slot);
                    drop(image);
                }
            }
            for &FreedRow { slot, .. } in &self.rows {
                host_tables.drop_style_images(slot);
            }
        }
    }
}

/// How many entries of the run cache a sweep drops at least before the pool frees them.
const MINIMUM_ENTRIES_DROPPED_ON_ANOTHER_THREAD: usize = 32;

const MAXIMUM_PRE_ORDER_LABEL_STRIDE: u64 = 1 << 32;

/// How many bound rows a chunk of a published bound row column holds.
const BOUND_ROWS_PER_CHUNK: usize = 64;

/// The row each node is bound to, kept so that the host reads it from published rows: by the dense
/// index of an element or text identity, by generator and kind for a pseudo-element, and the
/// viewport row for the document.
#[derive(Clone, Default)]
pub(crate) struct BoundRows {
    elements: CowColumn<NodeSlotId, BOUND_ROWS_PER_CHUNK>,
    texts: CowColumn<NodeSlotId, BOUND_ROWS_PER_CHUNK>,
    pseudo_elements: CowMap<StyleNodeID, PseudoElementRows>,
    viewport: NodeSlotId,
    /// Advanced by every write to the pseudo-element or viewport rows.
    writes: u64,
}

/// The bound rows as they were published.
pub(crate) struct PublishedBoundRows {
    elements: ColumnSnapshot<NodeSlotId, BOUND_ROWS_PER_CHUNK>,
    texts: ColumnSnapshot<NodeSlotId, BOUND_ROWS_PER_CHUNK>,
    pseudo_elements: CowMap<StyleNodeID, PseudoElementRows>,
    viewport: NodeSlotId,
}

/// The rows an element's pseudo-elements are bound to, by kind. An element is in the map only while one of them is
/// bound, so that one lookup answers for all of its pseudo-elements. Kind `k` is at `k - 1`: kind 0 is no
/// pseudo-element, and has no row here.
#[derive(Clone, Copy)]
struct PseudoElementRows([NodeSlotId; super::node_data::GENERATED_FOR_LAST_SYNTHETIC as usize]);

impl PseudoElementRows {
    fn row(rows: Option<&Self>, generated_for: u8) -> NodeSlotId {
        rows.and_then(|rows| rows.0.get(usize::from(generated_for.checked_sub(1)?)))
            .copied()
            .unwrap_or(NodeSlotId::INVALID)
    }
}

impl BoundRows {
    fn column(&self, style_node: StyleNodeID) -> (&CowColumn<NodeSlotId, BOUND_ROWS_PER_CHUNK>, usize) {
        match style_node.text_index() {
            Some(index) => (&self.texts, index as usize),
            None => (&self.elements, style_node.element_slot()),
        }
    }

    fn row(&self, style_node: StyleNodeID) -> NodeSlotId {
        let (column, index) = self.column(style_node);
        column.get(index).copied().unwrap_or(NodeSlotId::INVALID)
    }

    /// Binds `style_node` to `row`, and answers the row it was bound to.
    fn set_row(&mut self, style_node: StyleNodeID, row: NodeSlotId) -> NodeSlotId {
        let (column, index) = match style_node.text_index() {
            Some(index) => (&mut self.texts, index as usize),
            None => (&mut self.elements, style_node.element_slot()),
        };
        let previous = column.get(index).copied().unwrap_or(NodeSlotId::INVALID);
        if previous != row {
            column.grow_to(index + 1);
            column.set(index, row).expect("the column was grown");
        }
        previous
    }

    fn pseudo_element_row(&self, generator: StyleNodeID, generated_for: u8) -> NodeSlotId {
        PseudoElementRows::row(self.pseudo_elements.get(&generator), generated_for)
    }

    fn has_pseudo_element_rows(&self, generator: StyleNodeID) -> bool {
        self.pseudo_elements.contains_key(&generator)
    }

    /// Binds the pseudo-element to `row`, or unbinds it for an invalid one, and answers the row it was bound to.
    fn set_pseudo_element_row(&mut self, generator: StyleNodeID, generated_for: u8, row: NodeSlotId) -> NodeSlotId {
        let previous = self.pseudo_element_row(generator, generated_for);
        if previous != row {
            self.writes += 1;
            let element_rows = self
                .pseudo_elements
                .entry(generator)
                .or_insert_with(|| PseudoElementRows([NodeSlotId::INVALID; _]));
            let slot = element_rows
                .0
                .get_mut(usize::from(generated_for).wrapping_sub(1))
                .expect("only an element's synthetic pseudo-elements are bound to rows");
            *slot = row;
            if element_rows.0.iter().all(|row| row.is_invalid()) {
                self.pseudo_elements.remove(&generator);
            }
        }
        previous
    }

    fn set_viewport_row(&mut self, row: NodeSlotId) -> NodeSlotId {
        if self.viewport != row {
            self.writes += 1;
        }
        std::mem::replace(&mut self.viewport, row)
    }

    fn version(&self) -> u64 {
        self.elements.version() + self.texts.version() + self.writes
    }

    pub(crate) fn publish(&mut self) -> PublishedBoundRows {
        PublishedBoundRows {
            elements: self.elements.publish(),
            texts: self.texts.publish(),
            pseudo_elements: self.pseudo_elements.clone(),
            viewport: self.viewport,
        }
    }
}

impl PublishedBoundRows {
    /// The row the element or text node with `style_node` was bound to.
    pub(crate) fn row(&self, style_node: StyleNodeID) -> NodeSlotId {
        let row = match style_node.text_index() {
            Some(index) => self.texts.get(index as usize),
            None => self.elements.get(style_node.element_slot()),
        };
        row.copied().unwrap_or(NodeSlotId::INVALID)
    }

    pub(crate) fn pseudo_element_row(&self, generator: StyleNodeID, generated_for: u8) -> NodeSlotId {
        PseudoElementRows::row(self.pseudo_elements.get(&generator), generated_for)
    }

    pub(crate) fn viewport_row(&self) -> NodeSlotId {
        self.viewport
    }
}

/// One row for each StyleNodeID, indexed by the identity's dense index within its kind, so element
/// and text identities each cost one entry per node of their own kind.
#[derive(Clone, Default)]
struct RowsByStyleNode {
    elements: ForkVec<NodeSlotId>,
    texts: ForkVec<NodeSlotId>,
}

impl RowsByStyleNode {
    fn head(&self, style_node: StyleNodeID) -> NodeSlotId {
        let (rows, index) = match style_node.text_index() {
            Some(index) => (&self.texts, index as usize),
            None => (&self.elements, style_node.element_slot()),
        };
        rows.get(index).copied().unwrap_or(NodeSlotId::INVALID)
    }

    fn head_mut(&mut self, style_node: StyleNodeID) -> &mut NodeSlotId {
        let (rows, index) = match style_node.text_index() {
            Some(index) => (&mut self.texts, index as usize),
            None => (&mut self.elements, style_node.element_slot()),
        };
        if rows.len() <= index {
            rows.resize_with_default(index + 1);
        }
        &mut rows[index]
    }
}

/// What one step of the shadow-including walk that clears stale layout boxes needs to know about a
/// node: whether its boxes belong to someone else, and where the walk goes next.
#[derive(Clone, Copy)]
pub(crate) struct StaleWalkFacts {
    pub(crate) rendered_in_top_layer: bool,
    pub(crate) shadow_root: Option<StyleNodeID>,
    pub(crate) first_dom_child: Option<StyleNodeID>,
    pub(crate) next_dom_sibling: Option<StyleNodeID>,
}

/// How many interned names one SVG element's attribute publication can name.
const PUBLISHED_REFERENCE_ATOM_COUNT: usize = 10;

/// The counters sets and the generated content of the elements, while a resolution of counters or generated content
/// holds them apart from the arena.
pub(crate) struct CounterTables {
    pub(crate) counters_sets: super::counters::CountersSets,
    pub(crate) generated_content: super::generated_content::GeneratedContent,
}

/// https://drafts.csswg.org/css-sizing-4/#last-remembered
/// The last remembered size of an element in each logical axis of its own writing mode, of its principal box's
/// content box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LastRememberedSize {
    pub(crate) inline_size: Option<CssPixels>,
    pub(crate) block_size: Option<CssPixels>,
}

impl LastRememberedSize {
    /// The size in the inline and block axes for which `keeps` says yes.
    fn keeping_axes(self, (keeps_inline, keeps_block): (bool, bool)) -> Self {
        Self {
            inline_size: self.inline_size.filter(|_| keeps_inline),
            block_size: self.block_size.filter(|_| keeps_block),
        }
    }

    fn is_empty(self) -> bool {
        self.inline_size.is_none() && self.block_size.is_none()
    }
}

/// Whether a box of `kind` takes nothing but its style from its element.
fn kind_is_plain_box(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Box | NodeKind::BlockContainer | NodeKind::InlineNode)
}

/// The logical axes, inline and block, in which `style` has auto in contain-intrinsic-size.
fn contain_intrinsic_size_auto_axes(style: crate::css::computed_value_views::ComputedValuesView<'_>) -> (bool, bool) {
    let (width, height) = (
        style.contain_intrinsic_width_has_auto(),
        style.contain_intrinsic_height_has_auto(),
    );
    if style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB {
        (width, height)
    } else {
        (height, width)
    }
}

/// An option counts only for the style it was recorded for, which can change while the element has no row.
#[derive(Clone)]
struct LastSuccessfulPositionOption {
    choice: super::abspos_inputs::PositionOptionChoice,
    style_when_recorded: crate::css::computed_values::StyleGroups,
}

/// What the arena keeps under a style node identity, besides the rows carrying it. Identities are
/// reissued, so every table here must let go of a retired one: `LayoutNodeArena::forget_style_node`
/// names each field, and a table added here does not compile until it says how it forgets.
#[derive(Clone, Default)]
struct StyleNodeTables {
    /// The CSS counters set of every element and pseudo-element the tree build resolved one for.
    counters_sets: super::counters::CountersSets,
    /// What the tree build recorded about the generated content of each pseudo-element it built.
    generated_content: super::generated_content::GeneratedContent,
    /// The parsed SVG attributes each SVG element published, keyed by its style node: an
    /// element that draws nothing itself has no row, and a mask, clip or pattern has one row per
    /// element that references it.
    ///
    /// The maps are borrowed for writing only by the publication entry points, which can run while a
    /// tree build is under way: an element styled on the build's behalf replaces its style record,
    /// which republishes the resources its style names. No reader holds a borrow across a host call.
    svg_attribute_facts: ElementMap<super::svg_formatting_context::SvgAttributeFacts>,
    /// The parsed MathML attributes each MathML element published, keyed by its style node.
    math_attribute_facts: CowMap<StyleNodeID, super::math_formatting_context::MathAttributeFacts>,
    /// The `points` list each <polyline> and <polygon> published beside its facts.
    svg_points: CowMap<StyleNodeID, std::sync::Arc<[super::svg_formatting_context::FfiFloatPoint]>>,
    /// One entry per addressable character covered by a text positioning element's attribute lists.
    svg_text_positions: CowMap<StyleNodeID, std::sync::Arc<[super::svg_formatting_context::FfiSvgTextPosition]>>,
    /// The masks the mask layers of a CSS box with more than one mask layer name, one atom per layer, as its style
    /// publication named them.
    css_box_mask_layer_references: CowMap<StyleNodeID, std::sync::Arc<[u32]>>,
    anchor_name_elements: CowMap<Option<StyleNodeID>, AnchorNames>,
    /// The elements whose anchor properties were declared in another tree scope than the one they are in.
    anchor_tree_scopes: CowMap<StyleNodeID, AnchorTreeScopes>,
    implicit_anchor_elements: CowMap<StyleNodeID, StyleNodeID>,
    /// Elements that have served as implicit anchors retain their geometry until their identity is retired.
    implicit_anchor_candidates: CowSet<StyleNodeID>,
    /// The nodes sitting in the user agent shadow tree of the focused text control, which is what
    /// a caret is painted inside. At most one control is focused, so this holds one control's
    /// shadow tree and is empty the rest of the time.
    identities_in_focused_text_control: CowSet<StyleNodeID>,
    /// What each element has scrolled to, held against its identity because the element's box is
    /// replaced whenever its subtree is rebuilt. The element still stores the offset it answers
    /// `scrollTop` with, and publishes it here as it changes, arrives and changes identity. Zero is
    /// the absence of an entry, which is nearly every element.
    element_scroll_offsets: CowMap<StyleNodeID, CssPixelPoint>,
    /// What each element's pseudo-elements have scrolled to, held against the element's identity,
    /// since a pseudo-element has none of its own, and published the way the element's offset is.
    pseudo_element_scroll_offsets: CowMap<StyleNodeID, PseudoElementScrollOffsets>,
    /// https://drafts.csswg.org/css-anchor-position-1/#last-successful-position-option
    last_successful_position_options: CowMap<BoundNode, LastSuccessfulPositionOption>,
    /// https://drafts.csswg.org/css-sizing-4/#last-remembered
    /// The last remembered size of each element that has one. It is state of the element, not of its box, so it
    /// outlives the element's rows, as across display: none.
    last_remembered_sizes: CowMap<StyleNodeID, LastRememberedSize>,
    /// The last remembered sizes of the elements that left the document since sizes were last recorded, by the unique ID
    /// of the element.
    last_remembered_sizes_of_departed_elements: CowMap<i64, LastRememberedSize>,
    /// https://drafts.csswg.org/css-contain-2/#relevant-to-the-user
    /// The elements with content-visibility: auto that the document last found relevant to the user. Any other such
    /// element skips its contents, as one whose proximity to the viewport is not determined yet does.
    elements_relevant_to_the_user: CowSet<StyleNodeID>,
    /// The writing suggestion showing after the caret, if any: at most one per document, held
    /// against the identity of the text node the caret is in.
    writing_suggestion: Option<PublishedWritingSuggestion>,
}

/// A writing suggestion as the document publishes it: the text node the caret is in, where the
/// caret is in it, and the text the suggestion would add there, in UTF-16 code units.
#[derive(Clone)]
pub(crate) struct PublishedWritingSuggestion {
    pub text: StyleNodeID,
    pub offset: usize,
    pub remainder: Vec<u16>,
}

/// What an element's synthetic pseudo-elements have scrolled to, by kind.
type PseudoElementScrollOffsets = [CssPixelPoint; (GENERATED_FOR_LAST_SYNTHETIC - GENERATED_FOR_AFTER + 1) as usize];

/// Where a synthetic pseudo-element of kind `generated_for` keeps its offset among its element's.
fn pseudo_element_scroll_offset_index(generated_for: u8) -> usize {
    assert!(
        (GENERATED_FOR_AFTER..=GENERATED_FOR_LAST_SYNTHETIC).contains(&generated_for),
        "only a synthetic pseudo-element scrolls"
    );
    usize::from(generated_for - GENERATED_FOR_AFTER)
}

/// The shadow hosts of the tree scopes that the anchor properties of an element were declared in, or none for that of the
/// document, where that is not the tree scope the element is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AnchorTreeScopes {
    pub(crate) anchor_scope: Option<Option<StyleNodeID>>,
    pub(crate) position_anchor: Option<Option<StyleNodeID>>,
}

#[derive(Clone, Default)]
struct AnchorElements {
    members: CowSet<StyleNodeID>,
    ordered: std::sync::OnceLock<Arc<Vec<StyleNodeID>>>,
    previous: Option<Arc<Vec<StyleNodeID>>>,
    added: smallvec::SmallVec<[StyleNodeID; 2]>,
}

impl AnchorElements {
    const MAX_INSERTIONS: usize = 8;

    fn changed(&mut self, change: super::layout_changes::AnchorChange) {
        use super::layout_changes::AnchorChange;
        if let Some(ordered) = self.ordered.take() {
            self.previous = Some(ordered);
            self.added.clear();
        }
        if self.members.len() <= 1 {
            self.previous = None;
            self.added.clear();
        }
        if self.previous.is_none() {
            return;
        }
        match change {
            AnchorChange::Add(member) if self.added.len() < Self::MAX_INSERTIONS => self.added.push(member),
            AnchorChange::Add(_) => {
                self.previous = None;
                self.added.clear();
            }
            AnchorChange::Remove(member) => self.added.retain(|id| *id != member),
        }
    }

    fn try_order(&self, mut precedes: impl FnMut(StyleNodeID, StyleNodeID) -> Option<bool>) -> Option<()> {
        if self.previous.is_none() && self.members.len() > Self::MAX_INSERTIONS {
            return None;
        }
        let mut ordered = Vec::with_capacity(self.members.len());
        let mut added = self.added.clone();
        if let Some(previous) = &self.previous {
            // A subtree move removes and adds its members, so even a member still present can have a different place.
            ordered.extend(
                previous
                    .iter()
                    .copied()
                    .filter(|id| self.members.contains(id) && !added.contains(id)),
            );
        } else {
            added.extend(self.members.iter().copied());
        }
        for member in added {
            let (mut low, mut high) = (0, ordered.len());
            while low < high {
                let mid = low + (high - low) / 2;
                #[cfg(test)]
                tests::ANCHOR_COMPARISONS.set(tests::ANCHOR_COMPARISONS.get() + 1);
                if precedes(ordered[mid], member)? {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            ordered.insert(low, member);
        }
        self.ordered.get_or_init(|| Arc::new(ordered));
        Some(())
    }
}

type AnchorNames = CowMap<usize, Arc<AnchorElements>>;

fn order_anchor_names(scopes: &CowMap<Option<StyleNodeID>, AnchorNames>, preorder: impl Iterator<Item = StyleNodeID>) {
    let mut pending = Vec::new();
    let mut by_element = HashMap::<StyleNodeID, smallvec::SmallVec<[usize; 1]>>::default();
    for elements in scopes.values().flat_map(|names| names.values()) {
        if elements.members.len() == 1 || elements.ordered.get().is_some() {
            continue;
        }
        for &member in elements.members.iter() {
            by_element.entry(member).or_default().push(pending.len());
        }
        pending.push((&elements.ordered, Vec::with_capacity(elements.members.len())));
    }
    #[cfg(test)]
    tests::ANCHOR_WALKS.set(tests::ANCHOR_WALKS.get() + 1);
    for member in preorder {
        #[cfg(test)]
        tests::ANCHOR_VISITS.set(tests::ANCHOR_VISITS.get() + 1);
        let Some(indices) = by_element.remove(&member) else {
            continue;
        };
        for index in indices {
            pending[index].1.push(member);
        }
        if by_element.is_empty() {
            break;
        }
    }
    for (cache, ordered) in pending {
        cache.get_or_init(|| Arc::new(ordered));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StyleGroupChange {
    Possible,
    Unchanged,
}

/// Why the arena holds a pin on the style record a row names. A row holds one for as long as it shows the record.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ArenaStylePin {
    /// The row shows no record of the style engine's.
    #[default]
    None,
    /// The host installed the record in the row.
    Installed,
    /// The arena derived the record for the row: an anonymous box's, or a style layout adjusted.
    Derived,
    /// The record the row's node published when the build stamped the row, held until the row
    /// takes another.
    Published,
    /// A sample of the row's element's animations a clock tick installed, held until the style the
    /// host installed is restored.
    Sampled,
}

/// How a box lays out its children, as far as the boxes a build makes for them depend on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutOfChildren {
    pub(crate) display: crate::css::display::FfiDisplay,
    pub(crate) in_columns: bool,
}

impl LayoutOfChildren {
    pub(crate) fn of_style(data: &NodeData, style: ComputedValuesView<'_>) -> Self {
        Self {
            display: style.display(),
            in_columns: super::node_facts::node_lays_out_in_columns(data, style),
        }
    }
}

/// What a sample a clock tick shows in a box samples: the animations the host runs on the box's element, or transitions
/// a hover beside the host started on it, which a box that keeps its style shows too until the host starts the
/// transitions in its turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleKind {
    Animation,
    Transition,
}

/// How a box that shows a style in place of the one it showed decides whether it lays out again: by the damage word of
/// the move, an `FfiStyleInvalidationField` word whose level says so as the host's install of the move would, or, where
/// the caller knows no damage, by whether the style moved any group that affects layout.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StyleRelayout {
    ByDamage(u32),
    ByLayoutAffectingGroups,
}

/// The style a clock tick took from a box to show a sample of its element's animations in its place:
/// the record the host installed for the box, and the pin the arena held it by. Only
/// [`LayoutNodeArena::restore_host_style`] gives it back, so the host never reads a sample.
#[must_use = "the host's style is restored before the host reads the box"]
pub(crate) struct HostStyle {
    record: u64,
    pin: ArenaStylePin,
}

impl HostStyle {
    /// The record the host installed for the box.
    pub(crate) fn record(&self) -> u64 {
        self.record
    }
}

#[derive(Clone, Copy, Default)]
// OPTIMIZATION: Whether a commit met the link is a flag beside the generation, not an Option around the holder, which
//               would take a word of its own: an invalid holder means the top of a pass.
struct CommittedLinkHolder {
    generation: u8,
    was_met: bool,
    holder: NodeSlotId,
    met_at_commit: u32,
}

const _: () = assert!(size_of::<CommittedLinkHolder>() == 12);

#[derive(Clone)]
struct MathLayoutFacts {
    kind: super::math_formatting_context::MathLayoutKind,
    inline_children_support_math_layout: std::sync::OnceLock<bool>,
}

impl MathLayoutFacts {
    fn new(kind: super::math_formatting_context::MathLayoutKind) -> Self {
        Self {
            kind,
            inline_children_support_math_layout: std::sync::OnceLock::new(),
        }
    }
}

/// The flags that tell that a node needs layout, which its commit clears.
const LAYOUT_UPDATE_FLAGS: u32 = NodeFlag::NeedsLayoutUpdate as u32 | NodeFlag::NeedsOwnGeometryUpdate as u32;

#[derive(Clone)]
pub(crate) struct LayoutNodeArena {
    chunks: ForkVec<Box<Chunk>>,
    tree_shape: TreeShape,
    /// Advanced by every write to a node's shape, or to the style record or node kept beside it, which
    /// publication takes into the published rows.
    shape_writes: ShapeWrites,
    slot_metadata: ForkVec<SlotMetadata>,
    style_records: ForkVec<u64>,
    /// How many of `style_records` name a record other than one the engine installed.
    rows_naming_uninstalled_records: u32,
    /// The rows whose style positions them against an implicit anchor element: absolutely positioned, with
    /// position-anchor auto, or normal and a position-area. refresh_style_flags() keeps it, which every pseudo-element
    /// row's style passes through; a row a planned build stamps whole can be missing, but anchor candidate discovery
    /// only asks about pseudo-element rows. Almost every document has none, so an empty set lets that discovery skip
    /// the pseudo-elements of every box it places.
    rows_positioned_against_implicit_anchor: CowSet<NodeSlotId>,
    /// The boxes whose elements skip their contents but whose contents the next layout lays out anyway, so that a
    /// script can read their layout. See [`Self::lay_out_skipped_contents_around`].
    rows_laying_out_skipped_contents: CowSet<NodeSlotId>,
    /// The boxes that skip their contents and whose contents still have the layout a script read. See
    /// [`Self::discard_layout_of_skipped_contents`].
    rows_with_skipped_contents_laid_out: CowSet<NodeSlotId>,
    /// The boxes that skip their contents and had something in them marked for layout since those were last laid out,
    /// so that what a script had laid out there is out of date.
    pub(super) rows_with_changed_skipped_contents: CowSet<NodeSlotId>,
    /// The pseudo-element rows whose style names anchors, which refresh_style_flags() keeps as it keeps
    /// `rows_positioned_against_implicit_anchor`. The anchor name registry holds elements alone, so anchor lookups
    /// find pseudo-elements here.
    pseudo_element_rows_with_anchor_names: CowSet<NodeSlotId>,
    /// The rows whose style has `auto` in contain-intrinsic-size, whose elements record their last remembered size.
    /// The rows a planned build stamps whole enroll as it notes their style, and every other row as its style is
    /// installed.
    rows_remembering_their_size: CowSet<NodeSlotId>,
    /// The rows of `rows_remembering_their_size` that enrolled since sizes were last recorded, or since a rendering
    /// update whose style update flew began.
    rows_enrolled_since_sizes_were_recorded: CowSet<NodeSlotId>,
    /// Whether the host was owed the image resources of each row's current style record. A row whose record has not
    /// changed since holds those resources still, so a build that visits it again owes it nothing. Every change of a
    /// row's record clears it, so it needs no copy of the record it was owed for.
    image_resources_owed: ForkVec<bool>,
    style_record_pins: ForkVec<ArenaStylePin>,
    /// Whether the row keeps the style it shows, whatever its element holds: as the host asked (see
    /// `LayoutChange::SetNodeKeepsStyle`), or because the row left the tree.
    rows_keep_style: ForkVec<bool>,
    derived_styles_shown_before_host_installs: CowMap<NodeSlotId, DerivedStyleRecord>,
    /// How the boxes that took a style laying out their children another way laid them out when a build last planned
    /// them, until one plans them again.
    layouts_children_were_built_for: CowMap<NodeSlotId, LayoutOfChildren>,
    /// The StyleNodeID of the element or text node each row is bound to, or of the element it is
    /// generated for. Rows carrying one identity are chained through `next_rows_with_same_style_node`
    /// from `first_rows_by_style_node`, so retiring an identity reaches every row that carries it,
    /// bound or not, before the identity can be reused.
    style_nodes: ForkVec<Option<StyleNodeID>>,
    next_rows_with_same_style_node: ForkVec<NodeSlotId>,
    first_rows_by_style_node: RowsByStyleNode,
    /// The row each element or text node is bound to. Carrying the
    /// identity does not make a row bound, since first-letter slices and rows awaiting a rebuild
    /// carry it too. The principal box each pseudo-element is bound to is keyed by its generator's
    /// identity and its kind; the generated content inside the box carries the same pair but is
    /// never bound. The document, which has no identity of its own, is bound to the viewport row.
    bound_rows: BoundRows,
    /// What the navigable has scrolled the viewport to, which the viewport's row holds.
    viewport_scroll_offset: CssPixelPoint,
    /// The device pixels per CSS pixel the document is painted with, which decide where its scrolled content snaps to.
    device_pixels_per_css_pixel: f64,
    /// The style node of the document the last layout tree build was for. The style mirror names
    /// the document element as its first DOM child.
    document_style_node: Option<StyleNodeID>,
    /// The style engine the document registered, which owns the records rows are built from;
    /// null when it registered none, as in a layout test.
    style_engine: ArenaStyleEngine,
    /// The nodes whose boxes a running tree build or layout write changed, which the host hears of
    /// once it is over, or `None` while none runs.
    queued_box_presence: Option<Vec<BoundNode>>,
    pub(crate) suppresses_viewport_scrolling: bool,
    pub(crate) force_dark_enabled: bool,
    /// Depth of synchronous layout passes, including their commits, on the stack.
    active_layout_pass_depth: u32,
    /// The viewport the last layout tree build placed, invalid once that box is freed.
    layout_root: NodeSlotId,
    /// The subtree roots the last layout tree build rebuilt, waiting for the partial relayout
    /// plan that follows it. A full layout pass covers every one of them, so its commit clears
    /// them.
    pending_rebuilt_subtree_roots: Vec<NodeSlotId>,
    /// Every box must be recreated by the next layout tree build; set when the tree is torn down
    /// or a build finds a box it cannot place among rebuilt roots, cleared by the full pass.
    needs_full_layout_tree_update: bool,
    /// See [`Self::forces_parallel_layout`].
    forces_parallel_layout: bool,
    /// See [`Self::verifies_reused_layouts`].
    verifies_reused_layouts: bool,
    /// How many layouts were committed, full and partial.
    layout_commit_count: u64,
    /// The last font fill when a layout was last committed. A fork keeps it with the rows it copied.
    font_fill_of_layout: u64,
    /// How many layout passes ended. A partial relayout is one pass, which commits each of its boundaries.
    layout_pass_count: u64,
    /// Per slot, which fragment held the box's committed link when a commit last met it.
    committed_link_holders: ForkVec<CommittedLinkHolder>,
    /// The boxes whose committed links a full commit met at the top of its pass, which no fragment holds.
    pass_level_committed_links: Vec<NodeSlotId>,
    pub(crate) links_held_apart_from_their_containing_blocks:
        super::fragment_overflow::LinksHeldApartFromTheirContainingBlocks,
    /// Whether a node left the document since a layout round last left layout up to date. Its boxes leave the rows at
    /// once, while the committed layout of the boxes around them names them until that round lays those out again.
    boxes_removed_ahead_of_layout: bool,
    /// One bit for each row, by slot index: whether a change marked the box itself to be laid out or built again since
    /// a layout round last left layout up to date. The ancestors that such a mark goes up through do not get the bit.
    pub(crate) rows_marked_for_layout_themselves: Vec<u64>,
    /// One bit for each row, by slot index: whether a change that layout is yet to take in is pending in the row or
    /// in a row below it.
    pub(crate) rows_with_rows_marked_for_layout_inside: Vec<u64>,
    /// One bit for each row, by slot index: whether such a change is a change of the row itself or of its child
    /// list.
    pub(crate) rows_with_changes_of_their_own: Vec<u64>,
    /// The last box whose geometry the committed layout proves while the same changes are pending.
    pub(super) last_proven_geometry: Option<(NodeSlotId, super::committed_layout_reads::GeometryNeeded)>,
    #[cfg(test)]
    pub(super) geometry_proof_walks: u64,
    /// What the marks tell of the pending layout tree build, kept between the reads that leave the build pending.
    pub(crate) pending_build_child_lists: super::tree_builder::PendingBuildChildLists,
    /// Whether a layout tree build changed the tree since a layout round last left layout up to date.
    pub(crate) tree_was_built_ahead_of_layout: bool,
    /// The size of the viewport the last layout round that left layout up to date laid the document out in, in raw CSS
    /// pixels.
    pub(crate) settled_viewport_size: Option<(i32, i32)>,
    pre_order_labels: ForkVec<u64>,
    free_list: ForkVec<u32>,
    /// How many of the slots at the bottom of the free list a build hands out in index order already: those freed or
    /// given back by a build since are put in order before the next build takes them (see [`Self::take_free_slots`]).
    free_slots_in_order: usize,
    /// A row a tree build made already, which the next allocation hands out: see [`Self::allocate_preallocated_row`].
    preallocated_row: Option<NodeSlotId>,
    /// The chunks of rows freed whole since the last publication, whose published rows that publication stops
    /// storing. See [`Self::stop_storing_rows_of_free_chunks`].
    chunks_freed_since_publication: Vec<u32>,
    /// The chunks of slots that rows were freed in a few at a time since the paint tree was last published, which are
    /// looked at for having no live row left when it next is.
    chunks_with_few_rows_freed: Vec<u32>,
    live_count: u32,
    default_scroll_shift_anchors: Vec<DefaultScrollShiftAnchorSlot>,
    /// How many slots of `default_scroll_shift_anchors` hold an anchor.
    default_scroll_shift_anchor_count: usize,
    /// The boxes laid out with anchors that scroll containers move.
    boxes_following_scrolled_anchors: CowMap<NodeSlotId, ()>,
    text_slots: TextSlots,
    pub(super) searchable_text: crate::fork::ForkReset<Option<Vec<super::text_queries::MappedText>>>,
    replaced_content_facts: CowVec<ReplacedContentFactsSlot, REPLACED_CONTENT_FACTS_PER_CHUNK>,
    math_layout_facts: CowMap<NodeSlotId, MathLayoutFacts>,
    replaced_paint_facts: Arc<crate::painting::replaced_paint_facts::ReplacedPaintFactsTable>,
    layer_image_paint_facts: Arc<crate::painting::layer_image_paint_facts::LayerImagePaintFactsTable>,
    svg_paint_resources: crate::painting::svg_paint_resources::SvgPaintResources,
    /// The writes to `replaced_paint_facts` and `layer_image_paint_facts`.
    paint_fact_writes: u64,
    /// The rows built for one DOM node, chained into a ring through the rows themselves; a row that
    /// is the only one built for its node links to nothing. The chain lives on the rows rather than
    /// under a key so that it survives the node's identity being retired and re-issued.
    next_rows_built_for_same_node: ForkVec<NodeSlotId>,
    /// What writes since the layout stage last looked did to the boxes its run memos hold entries of.
    memo_invalidations: super::memo_invalidations::MemoInvalidations,
    /// Some of the ancestors that walks reached since the layout stage last took the memo invalidations, each at the
    /// place its slot gives it.
    recently_invalidated_ancestors: [InvalidatedAncestor; 16],
    /// How many slots the arena held when the layout stage last took the memo invalidations. A box in a slot past
    /// them was made since.
    slots_when_memo_invalidations_were_taken: u32,
    pub(super) layout_trace: super::trace::TraceRecord,
    /// The rows allocated while a traced layout tree build runs.
    tree_build_allocations: Option<Vec<NodeSlotId>>,
    pub(crate) paintable_rows: crate::painting::paintable_rows::PaintableRowStore,
    paint_state: crate::painting::paint_state::PaintState,
    // Hit testing can measure overflow and invalidate painting state while querying this list.
    // Reuse workspace allocations without making recording scratch part of the committed paint state.
    pub(crate) scrollable_overflow: crate::painting::scrollable_overflow::ScrollableOverflowState,
    pub(crate) partial_relayout_boundary_roots: super::partial_relayout::PartialRelayoutBoundaryRoots,
    /// The nodes that got a layout update flag since a commit of the whole tree cleared them. It has all nodes with such
    /// a flag, but may also have nodes that lost theirs or were freed, and nodes more than once.
    nodes_with_layout_update_flags: Vec<NodeSlotId>,
    /// Layout inputs for new absolutely positioned boxes that the build confined to themselves.
    /// They stand in for the committed inputs such a box does not have yet.
    pub(crate) confined_abspos_layout_inputs: CowMap<NodeSlotId, AbsposLayoutInputs>,
    /// Whether a child entered or left the child list of a box since the last layout tree build, whose change of the
    /// list invalidates the layout it reaches.
    pub(crate) child_list_changes_await_build: bool,
    /// Whether a box was marked for layout in the contents of a box that skips them since the last layout, whose marks
    /// stopped there and leave nothing else to lay out for it.
    pub(crate) skipped_contents_changes_await_layout: bool,
    /// A display: contents element has affected counters since the last full build.
    /// Its old style cannot be read from a box when dropping its containing subtree.
    pub(super) may_have_counters_without_boxes: bool,
    /// The position option each box with position options was last laid out with.
    /// https://drafts.csswg.org/css-anchor-position-1/#fallback-apply
    position_options_in_use: CowMap<NodeSlotId, super::abspos_inputs::PositionOptionChoice>,
    /// The style record and custom property environment of the element containing the letter, as each
    /// `::first-letter` box's style was last derived from them.
    first_letter_parent_styles: CowMap<NodeSlotId, (u64, u64)>,
    /// Raised once the arena derives styles for the first letters or the first lines of elements, which the host has it
    /// refresh after each style update from then on.
    pub(super) line_and_letter_styles_derived: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) first_line: super::first_line::FirstLineStyles,
    pub(crate) inline_boxes_lifted_out_of: CowMap<NodeSlotId, NodeSlotId>,
    /// Attribution of pending updates for partial relayout. Invariant: every update recorded
    /// since the last layout pass is either attributed to a boundary in the root set above, or
    /// this escape bit is set. Partial relayout may only run while the bit is clear; a full
    /// layout pass re-derives every fact boundary qualification depends on, so it clears the bit.
    pub(crate) pending_updates_escape_partial_relayout: bool,
    text_nodes_enrolled_for_content_sync: CowSet<NodeSlotId>,
    /// The text rows tree builds made since the last sync, which wait for their text to be rendered for the first time
    /// as if `text_nodes_enrolled_for_content_sync` held them: a row in it is enrolled while it is live and has not
    /// rendered its text yet. See [`Self::enroll_built_text_rows_for_content_sync`].
    built_text_rows_awaiting_sync: ForkVec<NodeSlotId>,
    /// The text rows given new rendered text since paint timing last took them.
    pub(super) first_paint_text_rows: super::first_paint_text::FirstPaintTextRows,
    /// The scroll containers a running tree build gave a style, which may be where scroll
    /// snapping happens once the build is over.
    built_scroll_containers: Vec<NodeSlotId>,
    /// The image resources the tree builds owe the host for the rows they stamped, in the order
    /// the builds came to owe them, until the layout update the builds ran in is over.
    image_resources_owed_to_host: OwedImageResourcesList,
    /// The image boxes among the rows that own the provider of the image they show.
    owned_image_providers: CowMap<NodeSlotId, OwnedImageProvider>,
    /// The text node that each text wrapper box wraps, and the kind of wrapper it is.
    text_wrappers: CowMap<NodeSlotId, (StyleNodeID, super::tree_plan::TextWrapperKind)>,
    /// Removing the last blend or backdrop filter can also change an ancestor's isolation.
    may_have_blending_or_backdrop_filters: bool,
    /// Whether a row has ever been given a style with `content-visibility: auto`.
    may_have_auto_content_visibility: bool,
    may_skip_contents: bool,
    /// Whether some box may have a vertical writing mode.
    may_have_vertical_writing_modes: bool,
    /// Whether a row has ever been given a style with a scroll snap type.
    may_have_scroll_snap_areas: bool,
    /// Whether this arena has ever held an SVG mask, clip path, marker or pattern.
    may_have_svg_resource_boxes: bool,
    /// Boxes that may trim different lines since the last layout.
    pending_text_box_trim: CowSet<NodeSlotId>,
    /// Only the boxes reached by text-box-trim have an entry.
    text_box_trim: CowMap<NodeSlotId, text_box_trim::TrimmedBox>,
    /// The rows whose replaced content facts the next layout derives, each once, since what the facts are derived from
    /// changed: see [`Self::enroll_node_for_replaced_content_facts_sync`].
    nodes_enrolled_for_replaced_content_facts_sync: Vec<NodeSlotId>,
    /// The natural size of the image each image box that owns its image's provider shows
    /// (`content: url(...)`), as the provider publishes it: zero while the image is not available.
    /// Such a box shows an image of its own rather than its element's.
    owned_image_natural_sizes: CowMap<NodeSlotId, crate::css::style::NaturalSize>,
    /// The natural size layout last negotiated for the box of an `<svg>` document element, and that
    /// box. An `<object>` showing the document is sized from it.
    document_svg_root_natural_size: Option<(NodeSlotId, crate::css::style::NaturalSize)>,
    /// The inline size of the document's content as the last full layout measured it, if it was asked to.
    content_inline_size: Option<CssPixels>,
    container_bases_read_by_committed_layout:
        CowMap<NodeSlotId, Vec<(StyleNodeID, crate::css::style::ContainerUnitBases)>>,
    /// The document element's natural size as it was last handed to the `<object>` showing the
    /// document, if it has been.
    handed_over_document_svg_root_natural_size: Option<crate::css::style::NaturalSize>,
    /// What the running pass has to tell the document, waiting for the commit that delivers it.
    /// The rows the layout commit in progress gathers for the style engine's container queries.
    pub(crate) layout_style_snapshot_commit: Vec<super::style_snapshot::CommittedGeometry>,
    /// What the DOM has asked the next layout tree build to rebuild, by style node identity.
    layout_tree_update_marks: super::tree_update_marks::LayoutTreeUpdateMarks,
    /// The counter styles each tree scope registers. The rule cache that settles them is C++'s,
    /// and the document owns the result because a fallback chain is followed from the scope the
    /// counter is used in, not from the scope the style was written in.
    counter_styles: crate::css::counter_representation::CounterStyleRegistry,
    style_node_tables: StyleNodeTables,
}

impl LayoutNodeArena {
    /// Counts what the arena holds for its rows.
    pub(crate) fn report_memory(&self, report: &mut super::memory_report::LayoutMemoryReport) {
        use super::memory_report::LayoutMemoryOwner;
        report.slots = self.slot_metadata.len();
        report.live_rows = self.live_count as usize;
        let bytes = self.chunks.row_bytes()
            + self.chunks.len() * size_of::<Chunk>()
            + self.tree_shape.heap_size(&mut report.sizer)
            + self.slot_metadata.row_bytes();
        report.add(LayoutMemoryOwner::NodeRows, bytes);
        let bytes = self.style_column_heap_size()
            + self.style_nodes.row_bytes()
            + self.next_rows_with_same_style_node.row_bytes()
            + self.first_rows_by_style_node.elements.row_bytes()
            + self.first_rows_by_style_node.texts.row_bytes()
            + self.bound_rows.elements.heap_size(&mut report.sizer, |_, _| 0)
            + self.bound_rows.texts.heap_size(&mut report.sizer, |_, _| 0)
            + self.pending_text_box_trim.heap_size()
            + self.text_box_trim.heap_size()
            + self.committed_link_holders.row_bytes()
            + self.pre_order_labels.row_bytes()
            + self.free_list.row_bytes()
            + self.next_rows_built_for_same_node.row_bytes()
            + self.replaced_content_facts.heap_size(&mut report.sizer, |_, _| 0);
        report.add(LayoutMemoryOwner::ArenaColumns, bytes);
        let rendered_text = |rendered: &Arc<super::rendered_text::RenderedText>,
                             sizer: &mut crate::heap_size::HeapSizer| {
            let shallow = sizer.arc_shallow(rendered);
            if shallow == 0 {
                return 0;
            }
            shallow + rendered.heap_bytes()
        };
        let bytes = self.text_slots.slots.row_bytes()
            + self.text_slots.vacant_states.row_bytes()
            + self.text_slots.released_states.row_bytes()
            + self.text_slots.states.heap_size(&mut report.sizer, |state, sizer| {
                state
                    .content
                    .as_ref()
                    .map_or(0, |content| rendered_text(content.rendered(), sizer))
            })
            + self.text_slots.published.heap_size(&mut report.sizer, |slot, sizer| {
                slot.rendered
                    .as_ref()
                    .map_or(0, |rendered| rendered_text(rendered, sizer))
            });
        report.add(LayoutMemoryOwner::TextRows, bytes);
        self.paintable_rows.report_memory(report);
    }

    /// The bytes of the columns that name the style record each row is built from.
    pub(crate) fn style_column_heap_size(&self) -> usize {
        self.style_records.row_bytes()
            + self.image_resources_owed.row_bytes()
            + self.style_record_pins.row_bytes()
            + self.rows_keep_style.row_bytes()
    }

    pub(crate) fn new() -> Self {
        Self {
            chunks: ForkVec::default(),
            tree_shape: TreeShape::default(),
            shape_writes: ShapeWrites::default(),
            slot_metadata: ForkVec::default(),
            style_records: ForkVec::default(),
            rows_naming_uninstalled_records: 0,
            rows_positioned_against_implicit_anchor: Default::default(),
            rows_laying_out_skipped_contents: Default::default(),
            rows_with_skipped_contents_laid_out: Default::default(),
            rows_with_changed_skipped_contents: Default::default(),
            pseudo_element_rows_with_anchor_names: Default::default(),
            rows_remembering_their_size: Default::default(),
            rows_enrolled_since_sizes_were_recorded: Default::default(),
            image_resources_owed: ForkVec::default(),
            style_record_pins: ForkVec::default(),
            rows_keep_style: ForkVec::default(),
            derived_styles_shown_before_host_installs: Default::default(),
            layouts_children_were_built_for: Default::default(),
            style_nodes: ForkVec::default(),
            next_rows_with_same_style_node: ForkVec::default(),
            first_rows_by_style_node: RowsByStyleNode::default(),
            bound_rows: Default::default(),
            viewport_scroll_offset: CssPixelPoint::default(),
            device_pixels_per_css_pixel: 1.0,
            document_style_node: (None),
            style_engine: ArenaStyleEngine(crate::css::style::StyleEngineHandle::null()),
            queued_box_presence: None,
            suppresses_viewport_scrolling: false,
            force_dark_enabled: false,
            active_layout_pass_depth: 0,
            layout_root: (NodeSlotId::INVALID),
            pending_rebuilt_subtree_roots: Vec::new(),
            needs_full_layout_tree_update: (false),
            forces_parallel_layout: false,
            verifies_reused_layouts: false,
            layout_commit_count: 0,
            font_fill_of_layout: 0,
            layout_pass_count: 0,
            committed_link_holders: ForkVec::default(),
            pass_level_committed_links: Vec::new(),
            links_held_apart_from_their_containing_blocks: Default::default(),
            boxes_removed_ahead_of_layout: false,
            rows_marked_for_layout_themselves: Vec::new(),
            rows_with_rows_marked_for_layout_inside: Vec::new(),
            rows_with_changes_of_their_own: Vec::new(),
            last_proven_geometry: None,
            #[cfg(test)]
            geometry_proof_walks: 0,
            pending_build_child_lists: Default::default(),
            tree_was_built_ahead_of_layout: false,
            settled_viewport_size: None,
            pre_order_labels: ForkVec::default(),
            free_list: ForkVec::default(),
            free_slots_in_order: 0,
            preallocated_row: None,
            chunks_freed_since_publication: Vec::new(),
            chunks_with_few_rows_freed: Vec::new(),
            live_count: 0,
            default_scroll_shift_anchors: Vec::new(),
            default_scroll_shift_anchor_count: 0,
            boxes_following_scrolled_anchors: Default::default(),
            text_slots: TextSlots::default(),
            searchable_text: Default::default(),
            replaced_content_facts: CowVec::default(),
            math_layout_facts: Default::default(),
            replaced_paint_facts: Default::default(),
            layer_image_paint_facts: Default::default(),
            svg_paint_resources: crate::painting::svg_paint_resources::SvgPaintResources::default(),
            paint_fact_writes: 0,
            next_rows_built_for_same_node: ForkVec::default(),
            memo_invalidations: Default::default(),
            recently_invalidated_ancestors: [InvalidatedAncestor::NONE; _],
            slots_when_memo_invalidations_were_taken: 0,
            layout_trace: super::trace::TraceRecord::default(),
            tree_build_allocations: None,
            paintable_rows: crate::painting::paintable_rows::PaintableRowStore::default(),
            paint_state: crate::painting::paint_state::PaintState::default(),
            scrollable_overflow: Default::default(),
            partial_relayout_boundary_roots: Default::default(),
            nodes_with_layout_update_flags: Vec::new(),
            confined_abspos_layout_inputs: Default::default(),
            child_list_changes_await_build: false,
            skipped_contents_changes_await_layout: false,
            may_have_counters_without_boxes: false,
            position_options_in_use: (Default::default()),
            first_letter_parent_styles: Default::default(),
            line_and_letter_styles_derived: std::sync::Arc::default(),
            first_line: Default::default(),
            inline_boxes_lifted_out_of: Default::default(),
            pending_updates_escape_partial_relayout: false,
            text_nodes_enrolled_for_content_sync: Default::default(),
            built_text_rows_awaiting_sync: Default::default(),
            first_paint_text_rows: Default::default(),
            built_scroll_containers: Default::default(),
            image_resources_owed_to_host: Default::default(),
            owned_image_providers: Default::default(),
            text_wrappers: Default::default(),
            may_have_blending_or_backdrop_filters: false,
            may_have_auto_content_visibility: false,
            may_skip_contents: false,
            may_have_vertical_writing_modes: false,
            may_have_scroll_snap_areas: false,
            may_have_svg_resource_boxes: false,
            pending_text_box_trim: CowSet::default(),
            text_box_trim: CowMap::default(),
            nodes_enrolled_for_replaced_content_facts_sync: Vec::new(),
            owned_image_natural_sizes: Default::default(),
            document_svg_root_natural_size: None,
            content_inline_size: None,
            container_bases_read_by_committed_layout: Default::default(),
            handed_over_document_svg_root_natural_size: (None),
            layout_style_snapshot_commit: Vec::new(),
            layout_tree_update_marks: Default::default(),
            counter_styles: Default::default(),
            style_node_tables: StyleNodeTables::default(),
        }
    }

    /// Notes that the commit numbered `commit` met the committed link of `id` in the fragment of `holder`, or at the top
    /// of its pass where `holder` is invalid.
    pub(crate) fn note_committed_link_holder(&mut self, id: NodeSlotId, holder: NodeSlotId, commit: u32) {
        let index = id.slot_index() as usize;
        if self.committed_link_holders.len() <= index {
            self.committed_link_holders.resize_with_default(index + 1);
        }
        self.committed_link_holders[index] = CommittedLinkHolder {
            generation: id.generation(),
            was_met: true,
            holder,
            met_at_commit: commit,
        };
    }

    /// The fragment that held the committed link of `id` when a commit last met it, and that commit's number.
    pub(crate) fn committed_link_holder(&self, id: NodeSlotId) -> Option<(NodeSlotId, u32)> {
        self.committed_link_holders
            .get(id.slot_index() as usize)
            .filter(|holder| holder.generation == id.generation())
            .filter(|holder| holder.was_met)
            .map(|holder| (holder.holder, holder.met_at_commit))
    }

    pub(crate) fn take_pass_level_committed_links(&mut self) -> Vec<NodeSlotId> {
        std::mem::take(&mut self.pass_level_committed_links)
    }

    pub(crate) fn set_pass_level_committed_links(&mut self, links: Vec<NodeSlotId>) {
        self.pass_level_committed_links = links;
    }

    pub(crate) fn layout_commit_count(&self) -> u64 {
        self.layout_commit_count
    }

    pub(crate) fn note_layout_commit(&mut self) {
        self.last_proven_geometry = None;
        self.layout_commit_count += 1;
    }

    /// Notes that the layout being committed used the fonts as the style engine filled them in so far.
    pub(crate) fn note_font_fill_of_layout(&mut self) {
        self.font_fill_of_layout = self.with_style_engine(|engine| engine.last_font_fill());
    }

    /// The last font fill that the committed layout knows. See [`ComputedValuesView::first_available_font_as_of`].
    pub(crate) fn font_fill_of_layout(&self) -> u64 {
        self.font_fill_of_layout
    }

    pub(crate) fn layout_pass_count(&self) -> u64 {
        self.layout_pass_count
    }

    pub(crate) fn note_layout_pass_ended(&mut self) {
        self.layout_pass_count += 1;
    }

    /// What writes did to the boxes the layout stage's run memos hold entries of since the stage last took it.
    pub(crate) fn take_memo_invalidations(&mut self) -> super::memo_invalidations::MemoInvalidations {
        for state in self.text_slots.released_states.take_rows() {
            self.memo_invalidations.note_text_state_dropped(state);
        }
        self.slots_when_memo_invalidations_were_taken =
            u32::try_from(self.slot_metadata.len()).expect("layout node arena exhausted its slot ID space");
        self.forget_recently_invalidated_ancestors();
        std::mem::take(&mut self.memo_invalidations)
    }

    /// Drops the entries of `store` whose slot or epoch no longer matches, keeps the entry whose fragments each box
    /// committed and ages the others. Checks only boxes whose entries were invalidated, stored or used since the
    /// previous sweep, or can still age out. Stale entries survive until commit so inline layout can reuse their
    /// undamaged line prefixes.
    pub(crate) fn sweep_stale_fc_run_cache_entries(&self, store: &mut super::fc_run_cache::FcRunCacheStore) {
        let dropped = store.sweep_pending_entries(
            |slot, validity| {
                let Some(metadata) = self.slot_metadata.get(slot as usize) else {
                    return false;
                };
                if !metadata.occupied() || metadata.generation != validity.slot_generation {
                    return false;
                }
                let id = NodeSlotId::new(slot, metadata.generation);
                self.data(id).fragment_cache_epoch == validity.fragment_cache_epoch
            },
            |box_, entry| entry.holds_committed_fragments(self, box_),
            self.layout_pass_count(),
        );
        // OPTIMIZATION: Freeing the entries takes longer than finding them, and nothing waits for their memory.
        if dropped.len() >= MINIMUM_ENTRIES_DROPPED_ON_ANOTHER_THREAD
            && let Some(pool) = self.with_style_store(crate::css::style::RetainedState::started_style_layout_pool)
        {
            pool.spawn(move || drop(dropped));
        }
    }

    /// Checks that the calling thread may reach the arena: the Render thread, which the arena's render state lives
    /// on, or the host's, while the Render thread waits for its next message.
    // Freshly created chunks are default-initialized and free() resets slots on release, so
    // allocate() always hands out clean NodeData without writing it again.
    #[cfg(test)]
    pub(crate) fn allocate(&mut self, construction_facts: super::node_data::NodeConstructionFacts) -> NodeSlotId {
        let slot = self.allocate_unbound();
        self.construct_row(slot, construction_facts);
        slot
    }

    #[cfg(test)]
    pub(crate) fn construct_row(
        &mut self,
        slot: NodeSlotId,
        construction_facts: super::node_data::NodeConstructionFacts,
    ) {
        assert!(self.slot_is_live(slot), "layout node arena constructed a dead row");
        self.may_have_svg_resource_boxes |= super::node_facts::kind_is_svg_resource_box(construction_facts.kind);
        let mut data = self.write_shape(slot);
        data.set_kind(construction_facts.kind);
        let construction_fact_word = super::node_facts::construction_fact_word(&construction_facts);
        data.set_flags(super::node_facts::construction_flags(
            construction_facts.kind,
            construction_facts.is_anonymous,
            construction_fact_word,
        ));
        data.set_element_facts(super::node_facts::construction_element_facts(construction_fact_word));
        data.set_dom_paint_facts(construction_facts.dom_paint_facts);
        self.set_node_style_node(slot, StyleNodeID::from_raw(construction_facts.style_node));
        self.enroll_node_for_replaced_content_facts_sync_if_eligible(slot);
    }

    #[cfg(test)]
    pub(crate) fn allocate_for_test(&mut self) -> NodeAllocation {
        NodeAllocation {
            slot: self.allocate_unbound(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_style_node_for_test(&mut self, slot: NodeSlotId, style_node: Option<StyleNodeID>) {
        self.set_node_style_node(slot, style_node);
    }

    /// Derives the replaced content facts of every row whose element, style or own image changed what they are derived
    /// from.
    fn sync_enrolled_replaced_content_facts(&mut self) {
        let changed_elements = if self.has_style_engine() {
            self.with_style_engine(|engine| engine.take_changed_replaced_content_inputs())
        } else {
            Vec::new()
        };
        for element in changed_elements {
            let mut row = self.first_rows_by_style_node.head(element);
            while !row.is_invalid() {
                self.enroll_node_for_replaced_content_facts_sync_if_eligible(row);
                row = self.next_rows_with_same_style_node[row.slot_index() as usize];
            }
        }
        for node in std::mem::take(&mut self.nodes_enrolled_for_replaced_content_facts_sync) {
            if !self.slot_is_live(node) {
                continue;
            }
            self.metadata_mut(node.slot_index()).state &= !slot_state::ENROLLED_FOR_REPLACED_CONTENT_FACTS_SYNC;
            let Some(facts) = self.derived_replaced_content_facts(node) else {
                continue;
            };
            // Changed facts invalidate cached formatting-context runs and intrinsic sizes regardless of
            // which channel produced the change, including sources with no invalidation of their own.
            if self.set_replaced_content_facts(node, facts) {
                self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(node);
            }
        }
        #[cfg(debug_assertions)]
        self.assert_replaced_content_facts_are_up_to_date();
    }

    /// The replaced content facts of `node`, from what its element, or the image provider the node owns, published.
    fn derived_replaced_content_facts(&self, node: NodeSlotId) -> Option<ReplacedContentFacts> {
        // A box waiting for the provider it owns shows no image yet, as the provider says while
        // its image is not available.
        let input = if self.owned_image_providers.get(&node) == Some(&OwnedImageProvider::Awaited) {
            crate::css::style::ReplacedContentInput::NaturalSize(crate::css::style::NaturalSize {
                width: Some(0),
                height: Some(0),
                aspect_ratio: None,
            })
        } else if let Some(&natural_size) = self.owned_image_natural_sizes.get(&node) {
            crate::css::style::ReplacedContentInput::NaturalSize(natural_size)
        } else {
            // A row outlives the element it was built for until the host frees it: the rows of a removed
            // subtree, and those of the tree a build replaced, which the layout that follows the build still
            // syncs. Such a row keeps the facts it has.
            self.replaced_content_input(node)?
        };
        Some(super::node_facts::derived_replaced_content_facts(
            self.data(node),
            input,
        ))
    }

    /// Whatever changes what replaced content facts are derived from has to enroll the row for the sync.
    #[cfg(debug_assertions)]
    fn assert_replaced_content_facts_are_up_to_date(&self) {
        for index in 0..self.replaced_content_facts.len() {
            let Some(facts) = self.replaced_content_facts[index].facts else {
                continue;
            };
            let node = self
                .live_slot_at(index as u32)
                .expect("a freed row has no replaced content facts");
            if self.data(node).kind.get() != NodeKind::SVGSVGBox
                && let Some(derived) = self.derived_replaced_content_facts(node)
            {
                assert_eq!(
                    facts,
                    derived,
                    "stale replaced content facts of a {:?}",
                    self.data(node).kind.get()
                );
            }
        }
    }

    /// Enrolls `node`, a live row, if it has replaced content facts or is to get some.
    pub(crate) fn enroll_node_for_replaced_content_facts_sync_if_eligible(&mut self, node: NodeSlotId) {
        let data = self.data(node);
        // The pass negotiates an <svg> root's natural size itself.
        if data.kind.get() == NodeKind::SVGSVGBox {
            return;
        }
        // NB: A box that lost its size containment still has the facts it had with it.
        if super::node_facts::node_may_have_replaced_content_facts_including_size_containment(data)
            || self.has_replaced_content_facts(node)
        {
            self.enroll_node_for_replaced_content_facts_sync(node);
        }
    }

    /// Enrolls `node`, a live row, once: the enrolled bit of its slot stands for its entry in the list, until the next
    /// layout takes it.
    pub(super) fn enroll_node_for_replaced_content_facts_sync(&mut self, node: NodeSlotId) {
        let metadata = self.metadata_mut(node.slot_index());
        if metadata.state & slot_state::ENROLLED_FOR_REPLACED_CONTENT_FACTS_SYNC != 0 {
            return;
        }
        metadata.state |= slot_state::ENROLLED_FOR_REPLACED_CONTENT_FACTS_SYNC;
        self.nodes_enrolled_for_replaced_content_facts_sync.push(node);
    }

    /// Takes the slots the arena may reuse, as [`free_slot_entry`] spells each, for a tree build to fill before it
    /// asks for new chunks. The build gives back those it leaves with [`Self::give_back_free_slots`].
    ///
    /// The slots freed since the last build go first, lowest index first: a removed subtree frees its slots in the
    /// order it is torn down, and a build that took them as they were freed would scatter the rows of its new subtree
    /// over the slots of every subtree removed before, which each pass over the new rows would then pay for.
    pub(crate) fn take_free_slots(&mut self) -> ForkVec<u32> {
        self.free_rest_of_last_chunk();
        let freed_since_last_build = self.free_list.len().saturating_sub(self.free_slots_in_order);
        let first_freed = self.free_list.len() - freed_since_last_build;
        if !(first_freed + 1..self.free_list.len())
            .all(|index| free_slot_index(self.free_list[index - 1]) > free_slot_index(self.free_list[index]))
        {
            let mut freed: Vec<u32> = (0..freed_since_last_build)
                .filter_map(|_| self.free_list.pop())
                .collect();
            // OPTIMIZATION: The slots of each removed subtree are mostly in order, and the stable sort merges such runs.
            freed.sort_by_key(|entry| std::cmp::Reverse(free_slot_index(*entry)));
            self.free_list.extend_from_slice(&freed);
        }
        self.free_slots_in_order = 0;
        std::mem::take(&mut self.free_list)
    }

    /// Frees the slots of the arena's last chunk past those it handed out one at a time, so that a build fills them
    /// before it asks for new chunks. The slots the arena holds then follow from the rows it holds and not from how
    /// earlier builds made them: a first build, whose viewport row came one at a time, would otherwise start its rows
    /// in a new chunk.
    fn free_rest_of_last_chunk(&mut self) {
        let previous_end = self.slot_metadata.len();
        let end = self.chunks.len() * SLOTS_PER_CHUNK;
        if previous_end == end {
            return;
        }
        self.slot_metadata.resize_with_default(end);
        self.style_records.resize_with_default(end);
        self.image_resources_owed.resize_with_default(end);
        self.style_record_pins.resize_with_default(end);
        self.rows_keep_style.resize_with_default(end);
        self.style_nodes.resize_with_default(end);
        self.next_rows_with_same_style_node.resize_with_default(end);
        self.next_rows_built_for_same_node.resize_with_default(end);
        self.pre_order_labels.resize_with_default(end);
        for index in (previous_end..end).rev() {
            self.free_list.push(free_slot_entry(index as u32, 0));
        }
    }

    /// Takes back the free slots a build left, of which the `unclaimed` at the bottom are as the build took them: those
    /// above, which the build claimed and gave back, are put in order with those freed later.
    pub(crate) fn give_back_free_slots(&mut self, (free_slots, unclaimed): (ForkVec<u32>, usize)) {
        assert!(
            self.free_list.len() == 0,
            "no slot was freed while a build held the free ones"
        );
        self.free_slots_in_order = unclaimed;
        self.free_list = free_slots;
    }

    pub(crate) fn allocate_unbound(&mut self) -> NodeSlotId {
        if let Some(slot) = self.preallocated_row.take() {
            return slot;
        }
        let index = if let Some(entry) = self.free_list.pop() {
            self.free_slots_in_order = self.free_slots_in_order.min(self.free_list.len());
            free_slot_index(entry)
        } else {
            let index = u32::try_from(self.slot_metadata.len()).expect("layout node arena exhausted its slot ID space");
            assert!(
                index < MAX_NODE_SLOT_COUNT,
                "layout node arena exhausted its 24-bit slot index space"
            );
            if (index as usize).is_multiple_of(SLOTS_PER_CHUNK) {
                let chunk_index = self.chunks.len();
                self.chunks.resize_with_default(chunk_index + 1);
                self.shape_writes.add_chunk(chunk_index);
            }
            self.slot_metadata.push(SlotMetadata::default());
            self.style_records.push(0);
            self.image_resources_owed.push(false);
            self.style_record_pins.push(ArenaStylePin::None);
            self.rows_keep_style.push(false);
            self.style_nodes.push(None);
            self.next_rows_with_same_style_node.push(NodeSlotId::INVALID);
            self.next_rows_built_for_same_node.push(NodeSlotId::INVALID);
            self.pre_order_labels.push(0);
            index
        };

        self.live_count = self
            .live_count
            .checked_add(1)
            .expect("layout node arena live count overflowed");

        let metadata = self.metadata_mut(index);
        assert!(!metadata.occupied(), "layout node arena allocated a live slot");
        metadata.generation = metadata
            .generation
            .checked_add(1)
            .expect("retired layout node arena slot was reused");
        metadata.set_occupied(true);
        let generation = metadata.generation;
        *self.data_mut(index).slot_generation.get_mut() = generation;

        let slot = NodeSlotId::new(index, generation);
        self.note_tree_build_allocation(slot);
        slot
    }

    /// Notes `slot`, a row a layout tree build just made live, where the build is traced.
    pub(super) fn note_tree_build_allocation(&mut self, slot: NodeSlotId) {
        if let Some(allocations) = &mut self.tree_build_allocations {
            allocations.push(slot);
        }
    }

    /// Starts noting the rows allocated from now on, for a traced layout tree build.
    pub(super) fn begin_noting_tree_build_allocations(&mut self) {
        self.tree_build_allocations = Some(Vec::new());
    }

    /// The rows allocated since noting began that are still live, in the order they were allocated.
    pub(super) fn take_live_tree_build_allocations(&mut self) -> Vec<NodeSlotId> {
        let allocations = self.tree_build_allocations.take().unwrap_or_default();
        allocations
            .into_iter()
            .filter(|&slot| self.slot_is_live(slot))
            .collect()
    }

    #[track_caller]
    pub(crate) fn free_subtree(&mut self, root: NodeSlotId) -> FreedSubtree {
        self.remove_subtree(root, SubtreeRemoval::AlreadyDetached)
    }

    /// Collect the subtree once, while all rows still have their original links.
    /// Detachment, freeing and the host callbacks consume the same rows in tree order.
    #[track_caller]
    pub(super) fn remove_subtree(&mut self, root: NodeSlotId, removal: SubtreeRemoval) -> FreedSubtree {
        assert!(!root.is_invalid(), "invalid layout node arena slot ID");
        let mut rows = Vec::new();
        self.for_each_node_in_layout_subtree_in_pre_order(root, |slot| {
            rows.push(FreedRow {
                slot,
                detached_kind: None,
            });
        });
        if let SubtreeRemoval::DetachPseudoElement = removal {
            for row in &rows {
                crate::painting::ffi::paintable_cleared_from_node(self, row.slot);
            }
        }
        if !matches!(removal, SubtreeRemoval::AlreadyDetached) {
            for row in &mut rows {
                row.detached_kind = Some(self.prepare_detached_row(row.slot));
            }
            self.detach_from_parent(root);
        }
        self.assert_node_is_unlinked_from_parent(root);
        if self.layout_root == root {
            self.layout_root = NodeSlotId::INVALID;
            self.pending_rebuilt_subtree_roots.clear();
            let overflow = &mut self.scrollable_overflow;
            overflow.recalculation_requests.clear();
            overflow.scroll_offset_clamp_candidates.clear();
            overflow.geometry_changed = false;
            overflow.needs_visual_context_update = false;
            self.links_held_apart_from_their_containing_blocks.clear();
        }
        // The root is detached and all remaining links are internal. No one can
        // observe the sibling chains, so clear the links once per row.
        if rows.len() > 1 {
            for row in &rows {
                self.write_shape(row.slot).clear_tree_links();
            }
        }

        let mut pinned_style_records = Vec::new();
        for &FreedRow { slot, .. } in &rows {
            if self.style_record_pins[slot.slot_index() as usize] != ArenaStylePin::None {
                pinned_style_records.push(self.style_records[slot.slot_index() as usize]);
            }
            self.set_node_keeps_style(slot, false);
            if let Some(shown) = self.derived_styles_shown_before_host_installs.remove(&slot) {
                pinned_style_records.push(shown.record);
            }
            pinned_style_records.extend(self.forget_first_line_style(slot));
            self.free_unlinked_slot(slot);
        }
        self.stop_storing_rows_of_free_chunks(&rows);
        FreedSubtree {
            rows,
            pinned_style_records,
        }
    }

    /// Lets go of the style records the rows of `freed` pinned.
    pub(crate) fn unpin_styles_of(&mut self, freed: &mut FreedSubtree) {
        let records = std::mem::take(&mut freed.pinned_style_records);
        // The arenas of some unit tests have no style engine.
        if records.is_empty() || self.style_engine.0.is_null() {
            return;
        }
        self.with_style_engine(|engine| {
            for record in records {
                engine.unpin_layout_style_record(record);
            }
        });
    }

    /// Lets the columns stop storing the rows of each chunk of slots that freeing `freed` left without a live row.
    ///
    /// OPTIMIZATION: A build that replaces a tree makes the new rows before the old ones are freed, so the old rows'
    ///               slots are free from then on, and no later build fills more than a few of them. The columns never
    ///               shrink, but a freed row is the default in each, and a column stores nothing for a chunk of those.
    fn stop_storing_rows_of_free_chunks(&mut self, freed: &[FreedRow]) {
        let chunks = freed.iter().map(|row| row.slot.slot_index() / SLOTS_PER_CHUNK as u32);
        if freed.len() < SLOTS_PER_CHUNK / 4 {
            // OPTIMIZATION: Too few rows to have emptied a chunk that was mostly live, but the last of many such frees
            //               does empty one, as when a list loses its items one by one. Their chunks are noted, and
            //               looked at once, when the paint tree is next published.
            for chunk in chunks {
                if self.chunks_with_few_rows_freed.last() != Some(&chunk) {
                    self.chunks_with_few_rows_freed.push(chunk);
                }
            }
            // NB: A subtree's rows can alternate between chunks, and no paint tree may be published for a long while,
            //     so the notes are kept to one per chunk once they outnumber the chunks twice over.
            if self.chunks_with_few_rows_freed.len() > 2 * self.chunks.len() {
                self.chunks_with_few_rows_freed.sort_unstable();
                self.chunks_with_few_rows_freed.dedup();
            }
            return;
        }
        let chunks: Vec<u32> = chunks.collect();
        self.stop_storing_rows_of_chunks_left_free(chunks);
    }

    fn stop_storing_rows_of_chunks_left_free(&mut self, mut chunks: Vec<u32>) {
        chunks.sort_unstable();
        chunks.dedup();
        for chunk in chunks {
            let first_slot = chunk as usize * SLOTS_PER_CHUNK;
            let holds_live_row = (first_slot..first_slot + SLOTS_PER_CHUNK)
                .any(|index| self.slot_metadata.get(index).is_some_and(SlotMetadata::occupied));
            if holds_live_row {
                continue;
            }
            self.paintable_rows
                .stop_storing_default_rows(first_slot, SLOTS_PER_CHUNK);
            self.text_slots.published.release_chunk_if_default(chunk as usize);
            self.chunks_freed_since_publication.push(chunk);
        }
        // NB: A chunk can be filled and emptied again before the paint tree is next published, and is noted once.
        self.chunks_freed_since_publication.sort_unstable();
        self.chunks_freed_since_publication.dedup();
    }

    fn assert_node_is_unlinked_from_parent(&self, id: NodeSlotId) {
        let data = self.data(id);
        assert!(
            data.parent.get().is_invalid()
                && data.previous_sibling.get().is_invalid()
                && data.next_sibling.get().is_invalid(),
            "layout node arena freed a slot that is still linked under a parent"
        );
    }

    fn prepare_detached_row(&mut self, row: NodeSlotId) -> NodeKind {
        self.keep_style_of_detached_row(row);
        self.note_paint_change(row, RowPaintChange::DRAWING | RowPaintChange::HIT_TESTING);
        self.data(row).kind.get()
    }

    #[track_caller]
    fn free_unlinked_slot(&mut self, id: NodeSlotId) {
        *self.searchable_text = None;
        let index = id.slot_index();
        let id_generation = id.generation();
        let should_reuse = {
            let metadata = self.metadata_mut(index);
            assert!(metadata.occupied(), "layout node arena freed an unused slot");
            assert_eq!(
                metadata.generation, id_generation,
                "layout node arena freed a stale slot generation"
            );
            metadata.generation != u8::MAX
        };

        self.free_paintable_row(id);
        self.inline_boxes_lifted_out_of.remove(&id);
        self.take_layout_children_were_built_for(id);
        if !self.rows_positioned_against_implicit_anchor.is_empty() {
            self.rows_positioned_against_implicit_anchor.remove(&id);
        }
        if !self.rows_laying_out_skipped_contents.is_empty() {
            self.rows_laying_out_skipped_contents.remove(&id);
        }
        if !self.rows_with_skipped_contents_laid_out.is_empty() {
            self.rows_with_skipped_contents_laid_out.remove(&id);
        }
        if !self.rows_with_changed_skipped_contents.is_empty() {
            self.rows_with_changed_skipped_contents.remove(&id);
        }
        if !self.pseudo_element_rows_with_anchor_names.is_empty() {
            self.pseudo_element_rows_with_anchor_names.remove(&id);
        }
        if !self.rows_remembering_their_size.is_empty() {
            self.rows_remembering_their_size.remove(&id);
            self.rows_enrolled_since_sizes_were_recorded.remove(&id);
        }
        self.pre_order_labels[index as usize] = 0;
        if !self.text_box_trim.is_empty() {
            self.forget_text_box_trim(id);
        }
        self.partial_relayout_boundary_roots.note_freed(id);
        self.metadata_mut(index).set_occupied(false);
        self.forget_row_sharing_dom_node(id);
        self.unbind_row(id);
        self.set_node_style_node(id, None);
        self.replace_style_record(index as usize, 0);
        self.image_resources_owed[index as usize] = false;
        self.style_record_pins[index as usize] = ArenaStylePin::None;

        self.clear_default_scroll_shift_anchor(index as usize);
        self.links_held_apart_from_their_containing_blocks.remove(id);
        self.paintable_rows.reset_committed_fragment_link_slot(index);
        self.text_slots.reset(index as usize);
        self.text_nodes_enrolled_for_content_sync.remove(&id);
        if self
            .replaced_content_facts
            .get(index as usize)
            .is_some_and(|slot| slot.facts.is_some())
        {
            self.replaced_content_facts[index as usize] = ReplacedContentFactsSlot::default();
        }
        self.owned_image_natural_sizes.remove(&id);
        self.owned_image_providers.remove(&id);
        self.text_wrappers.remove(&id);
        self.memo_invalidations.note_slot_freed(index);
        self.math_layout_facts.remove(&id);
        if self.replaced_paint_facts.contains_key(&id) {
            Arc::make_mut(&mut self.replaced_paint_facts).remove(&id);
            self.paint_fact_writes += 1;
        }
        if self.layer_image_paint_facts.contains_key(&id) {
            Arc::make_mut(&mut self.layer_image_paint_facts).remove(&id);
            self.paint_fact_writes += 1;
        }
        self.svg_paint_resources.forget_slot(id);
        for highlight in crate::painting::selection::HighlightPseudoElement::ALL {
            let styles = self.paint_state.highlight_pseudo_styles_mut(highlight);
            if styles.contains_key(&id) {
                Arc::make_mut(styles).remove(&id);
            }
        }
        if self
            .paint_state
            .custom_highlight_pseudo_styles
            .values()
            .any(|styles| styles.contains_key(&id))
        {
            let table = Arc::make_mut(&mut self.paint_state.custom_highlight_pseudo_styles);
            for styles in table.values_mut() {
                if styles.contains_key(&id) {
                    Arc::make_mut(styles).remove(&id);
                }
            }
            table.retain(|_, styles| !styles.is_empty());
        }
        if self.paint_state.custom_highlights.covers_row(id) {
            Arc::make_mut(&mut self.paint_state.custom_highlights).forget_row(id);
            self.paint_state.bump_custom_highlight_row_generation();
        }
        let data = self.data_mut(index);
        debug_assert!(
            data.parent.get().is_invalid()
                && data.first_child.get().is_invalid()
                && data.last_child.get().is_invalid()
                && data.previous_sibling.get().is_invalid()
                && data.next_sibling.get().is_invalid(),
            "layout node arena freed a slot that is still linked into a tree"
        );
        *data = NodeData::default();

        self.live_count = self
            .live_count
            .checked_sub(1)
            .expect("layout node arena live count underflowed");
        if should_reuse {
            let generation = self.slot_metadata[index as usize].generation;
            self.free_list.push(free_slot_entry(index, generation));
        }
    }

    #[inline]
    fn slot_data(&self, id: NodeSlotId) -> Option<&NodeData> {
        let index = id.slot_index() as usize;
        let chunk = self.chunks.get(index / SLOTS_PER_CHUNK)?;
        Some(chunk.slot(index % SLOTS_PER_CHUNK))
    }

    // NB: The invalid ID names a slot past every chunk the arena can hold, or one whose generation never matches, so
    //     the chunk lookup and the generation check reject it too.
    #[inline]
    pub(crate) fn data(&self, id: NodeSlotId) -> &NodeData {
        let Some(data) = self.slot_data(id) else {
            invalid_slot_access(id)
        };
        if data.slot_generation.get() != id.generation() {
            stale_slot_access(id, data.slot_generation.get(), "read")
        }
        data
    }

    /// The node's shape, for writing. See [`ShapeWriter`].
    pub(crate) fn write_shape(&mut self, id: NodeSlotId) -> ShapeWriter<'_> {
        let index = id.slot_index() as usize;
        let Some(chunk) = self.chunks.get_mut(index / SLOTS_PER_CHUNK) else {
            invalid_slot_access(id)
        };
        let shape = chunk.write_shape(index / SLOTS_PER_CHUNK, index % SLOTS_PER_CHUNK, &mut self.shape_writes);
        if shape.slot_generation.get() != id.generation() {
            stale_slot_access(id, shape.slot_generation.get(), "wrote")
        }
        shape
    }

    /// What the paint side reads of every node, as it is now. The arena's nodes go on being written,
    /// and the next publication copies only the nodes written since this one.
    pub(crate) fn publish_paint_tree(
        &mut self,
    ) -> crate::cow_column::ColumnSnapshot<super::node_data::PaintNode, PUBLISHED_ROWS_PER_CHUNK> {
        let chunks_with_few_rows_freed = std::mem::take(&mut self.chunks_with_few_rows_freed);
        if !chunks_with_few_rows_freed.is_empty() {
            self.stop_storing_rows_of_chunks_left_free(chunks_with_few_rows_freed);
        }
        let chunks_freed = std::mem::take(&mut self.chunks_freed_since_publication);
        self.tree_shape.publish(
            &chunks_freed,
            &mut self.chunks,
            &self.style_records,
            &self.style_nodes,
            |index| {
                self.style_record_pins
                    .get(index)
                    .is_some_and(|&pin| pin == ArenaStylePin::Derived)
            },
            &mut self.shape_writes,
        )
    }

    /// The facts of `id` that no publication carries, to write: writing them marks nothing for the paint side.
    pub(crate) fn unpublished_facts_mut(&mut self, id: NodeSlotId) -> super::node_data::UnpublishedNodeFactsMut<'_> {
        self.write_shape(id).into_unpublished_facts()
    }

    pub(crate) fn set_node_generated_for(&mut self, id: NodeSlotId, generated_for: u8, generator: Option<StyleNodeID>) {
        self.write_shape(id).set_generated_for(generated_for);
        self.set_node_style_node(id, generator);
        // A row generated for a pseudo-element answers by its generator's name. Reading it from
        // the generator's own box would answer nothing for a `display: contents` element, which
        // has no box and still has pseudo-elements.
        if let Some(generator) = generator.filter(|_| generated_for != 0) {
            let unique_node_id = self.with_style_store(|engine| engine.element_unique_node_id(generator));
            self.unique_node_ids_mut().publish(id, unique_node_id);
        }
    }

    pub(crate) fn node_style_node(&self, id: NodeSlotId) -> Option<StyleNodeID> {
        if !self.slot_is_live(id) {
            return None;
        }
        self.style_nodes[id.slot_index() as usize]
    }

    /// The style node of the DOM node a row stands for. An anonymous row, which includes a
    /// pseudo-element's, stands for no DOM node, even though it carries its generator's style node.
    pub(crate) fn dom_node_style_node(&self, id: NodeSlotId) -> Option<StyleNodeID> {
        if !self.slot_is_live(id) || super::node_facts::has_flag(self.data(id), NodeFlag::Anonymous) {
            return None;
        }
        self.node_style_node(id)
    }

    /// Names the DOM node a row stands for the way a commit message does: by its style node, or by
    /// 0 for the document, which the viewport row stands for. An anonymous row stands for no DOM
    /// node, and there is nothing to tell the document about it.
    pub(crate) fn commit_message_style_node(&self, id: NodeSlotId) -> Option<u32> {
        if self.slot_is_live(id) && self.data(id).kind.get() == NodeKind::Viewport {
            return Some(0);
        }
        self.dom_node_style_node(id).map(StyleNodeID::raw)
    }

    pub(crate) fn layout_tree_update_marks(&self) -> &super::tree_update_marks::LayoutTreeUpdateMarks {
        &self.layout_tree_update_marks
    }

    pub(crate) fn layout_tree_update_marks_mut(&mut self) -> &mut super::tree_update_marks::LayoutTreeUpdateMarks {
        &mut self.layout_tree_update_marks
    }

    /// Retires the layout tree update marks of a node whose stale box was cleared: its own, and its
    /// host's when the node is a shadow root whose own mark was what marked the host, as clearing a
    /// mark through the DOM does, and its children's summary.
    pub(crate) fn retire_layout_tree_update_marks_of_cleared_node(&mut self, node: StyleNodeID) {
        let mut current = node;
        while self.layout_tree_update_marks.merge(current, false, 0) {
            let Some(host) = self.with_style_store(|engine| engine.host_of(current)) else {
                break;
            };
            current = host;
        }
    }

    /// Retire the layout tree update marks `style_node` holds, own and child alike.
    pub(crate) fn clear_layout_tree_update_marks(&mut self, style_node: Option<StyleNodeID>) {
        if let Some(style_node) = style_node {
            self.layout_tree_update_marks.clear(style_node);
        }
    }

    /// Whether `style_node` holds any layout tree update mark, own or child, which
    /// [`Self::clear_layout_tree_update_marks`] would retire.
    pub(crate) fn holds_layout_tree_update_marks(&self, style_node: StyleNodeID) -> bool {
        self.layout_tree_update_marks.holds_any(style_node)
    }

    /// Whether `style_node` itself holds a layout tree update mark.
    pub(crate) fn needs_layout_tree_update(&self, style_node: StyleNodeID) -> bool {
        self.layout_tree_update_marks.needs(style_node)
    }

    /// Which narrower rebuilds the layout tree update marks `style_node` collected still permit.
    pub(crate) fn layout_tree_update_reuse_reasons(&self, style_node: StyleNodeID) -> u8 {
        self.layout_tree_update_marks.reuse_reasons(style_node)
    }

    fn set_node_style_node(&mut self, id: NodeSlotId, style_node: Option<StyleNodeID>) {
        let index = id.slot_index() as usize;
        let previous = self.style_nodes[index];
        if previous == style_node {
            return;
        }
        let generated_for = self.data(id).generated_for.get();
        let was_bound = previous.is_some_and(|previous| {
            self.replace_bound_row(BoundNode::of(previous, generated_for), id, NodeSlotId::INVALID)
        });
        if let Some(previous) = previous {
            let next = std::mem::replace(&mut self.next_rows_with_same_style_node[index], NodeSlotId::INVALID);
            let head = self.first_rows_by_style_node.head_mut(previous);
            if *head == id {
                *head = next;
            } else {
                let mut row = *head;
                loop {
                    let link = &mut self.next_rows_with_same_style_node[row.slot_index() as usize];
                    if *link == id {
                        *link = next;
                        break;
                    }
                    row = *link;
                }
            }
        }
        self.style_nodes[index] = style_node;
        self.write_shape(id).mark_identity();
        if let Some(style_node) = style_node {
            let head = self.first_rows_by_style_node.head_mut(style_node);
            self.next_rows_with_same_style_node[index] = *head;
            *head = id;
            if was_bound {
                self.set_bound_row(BoundNode::of(style_node, generated_for), id);
            }
        }
    }

    /// The row the element or text node with `style_node` is bound to, if any.
    pub(crate) fn bound_row(&self, style_node: StyleNodeID) -> NodeSlotId {
        self.bound_rows.row(style_node)
    }

    pub(crate) fn bound_rows_mut(&mut self) -> &mut BoundRows {
        &mut self.bound_rows
    }

    pub(crate) fn bound_viewport_row(&self) -> NodeSlotId {
        self.bound_rows.viewport
    }

    /// The style node of the document the last layout tree build was for.
    pub(crate) fn document_style_node(&self) -> Option<StyleNodeID> {
        self.document_style_node
    }

    pub(crate) fn set_document_style_node(&mut self, document_style_node: StyleNodeID) {
        self.document_style_node = Some(document_style_node);
    }

    /// The row the pseudo-element of kind `generated_for` on the element with `generator` is bound
    /// to, if any.
    pub(crate) fn bound_pseudo_element_row(&self, generator: StyleNodeID, generated_for: u8) -> NodeSlotId {
        self.bound_rows.pseudo_element_row(generator, generated_for)
    }

    /// Whether any pseudo-element of the element `generator` is bound to a row.
    pub(crate) fn has_bound_pseudo_element_rows(&self, generator: StyleNodeID) -> bool {
        self.bound_rows.has_pseudo_element_rows(generator)
    }

    /// The node a row can be bound to, if any.
    fn bound_node_of(&self, id: NodeSlotId) -> Option<BoundNode> {
        if let Some(style_node) = self.style_nodes[id.slot_index() as usize] {
            return Some(BoundNode::of(style_node, self.data(id).generated_for.get()));
        }
        if self.data(id).kind.get() == NodeKind::Viewport {
            return Some(BoundNode::Document);
        }
        None
    }

    /// Makes `id` the row `node` is bound to. Every change to a binding goes through here or
    /// `replace_bound_row`, which tell the host when the bound row changes.
    fn set_bound_row(&mut self, node: BoundNode, id: NodeSlotId) {
        let bound_rows = &mut self.bound_rows;
        let previous = match node {
            BoundNode::Identity(style_node) => bound_rows.set_row(style_node, id),
            BoundNode::PseudoElement(generator, generated_for) => {
                bound_rows.set_pseudo_element_row(generator, generated_for, id)
            }
            BoundNode::Document => bound_rows.set_viewport_row(id),
        };
        if previous != id {
            self.notify_box_presence(node);
        }
    }

    /// Rebinds `node` to `replacement` if it is bound to `id`, and returns whether it was.
    fn replace_bound_row(&mut self, node: BoundNode, id: NodeSlotId, replacement: NodeSlotId) -> bool {
        if id.is_invalid() || self.bound_row_of(node) != id {
            return false;
        }
        let bound_rows = &mut self.bound_rows;
        match node {
            BoundNode::Identity(style_node) => bound_rows.set_row(style_node, replacement),
            BoundNode::PseudoElement(generator, generated_for) => {
                bound_rows.set_pseudo_element_row(generator, generated_for, replacement)
            }
            BoundNode::Document => bound_rows.set_viewport_row(replacement),
        };
        if replacement.is_invalid()
            && let BoundNode::Identity(style_node) = node
        {
            self.gather_layout_style_snapshot_box_loss(style_node);
        }
        if replacement != id {
            self.notify_box_presence(node);
        }
        true
    }

    /// The row `node` is bound to, if any.
    fn bound_row_of(&self, node: BoundNode) -> NodeSlotId {
        match node {
            BoundNode::Identity(style_node) => self.bound_row(style_node),
            BoundNode::PseudoElement(generator, generated_for) => {
                self.bound_pseudo_element_row(generator, generated_for)
            }
            BoundNode::Document => self.bound_viewport_row(),
        }
    }

    /// What a row the build stamped for a DOM node owes the node's other rows, and the node itself.
    /// The row bound before joins the ring of rows built for the same node and keeps its style
    /// readable for as long as the host holds it; the stamped row becomes the node's.
    pub(crate) fn take_over_rows_of_bound_node(&mut self, slot: NodeSlotId) {
        let Some(node) = self.bound_node_of(slot) else {
            return;
        };
        let previously_bound = self.bound_row_of(node);
        if !previously_bound.is_invalid() {
            self.note_rows_share_dom_node(previously_bound, slot);
            self.keep_style_of_detached_row(previously_bound);
        }
        self.bind_row(slot);
    }

    /// Binds the node `id` belongs to to `id`, replacing any row bound to it before.
    pub(crate) fn bind_row(&mut self, id: NodeSlotId) {
        if let Some(node) = self.bound_node_of(id) {
            self.set_bound_row(node, id);
        }
    }

    /// Leaves the node `id` is bound to without a bound row.
    pub(crate) fn unbind_row(&mut self, id: NodeSlotId) {
        if let Some(node) = self.bound_node_of(id) {
            self.replace_bound_row(node, id, NodeSlotId::INVALID);
        }
    }

    pub(crate) fn set_implicit_anchor_element(&mut self, element: StyleNodeID, anchor: Option<StyleNodeID>) {
        if let Some(anchor) = anchor {
            self.style_node_tables.implicit_anchor_elements.insert(element, anchor);
            self.style_node_tables.implicit_anchor_candidates.insert(anchor);
        } else {
            self.style_node_tables.implicit_anchor_elements.remove(&element);
        }
    }

    pub(crate) fn implicit_anchor_element(&self, node: NodeSlotId) -> Option<StyleNodeID> {
        if self.node_is_generated_for_pseudo_element(node) {
            return self.node_style_node(node);
        }
        let element = self.dom_node_style_node(node)?;
        self.style_node_tables.implicit_anchor_elements.get(&element).copied()
    }

    pub(super) fn may_have_anchor_candidates(&self) -> bool {
        !self.style_node_tables.anchor_name_elements.is_empty()
            || !self.style_node_tables.implicit_anchor_candidates.is_empty()
            || !self.rows_positioned_against_implicit_anchor.is_empty()
            || !self.pseudo_element_rows_with_anchor_names.is_empty()
    }

    /// The boxes of pseudo-elements whose anchor-name holds `anchor_name`, with their generators.
    /// NB: The generated content inside a pseudo-element's box can share its style and `generated_for`, so only the
    ///     row bound to the pseudo-element counts.
    pub(crate) fn pseudo_element_rows_with_anchor_name(
        &self,
        anchor_name: usize,
    ) -> impl Iterator<Item = (StyleNodeID, NodeSlotId)> {
        self.pseudo_element_rows_with_anchor_names
            .iter()
            .copied()
            .filter_map(move |row| {
                let generator = self.node_style_node(row)?;
                (self
                    .bound_rows
                    .pseudo_element_row(generator, self.data(row).generated_for.get())
                    == row
                    && self
                        .node_style_if_live(row)
                        .is_some_and(|style| style.anchor().anchor_names.raws().contains(&anchor_name)))
                .then_some((generator, row))
            })
    }

    pub(crate) fn node_is_anchor_candidate(&self, node: NodeSlotId, data: &NodeData) -> bool {
        if super::node_facts::has_flag(data, NodeFlag::HasAnchorNames) {
            return true;
        }
        let implicit_anchors = &self.style_node_tables.implicit_anchor_candidates;
        let implicitly_anchored_rows = &self.rows_positioned_against_implicit_anchor;
        if (implicit_anchors.is_empty() && implicitly_anchored_rows.is_empty())
            || super::node_facts::has_flag(data, NodeFlag::Anonymous)
        {
            return false;
        }
        self.node_style_node(node).is_some_and(|element| {
            implicit_anchors.contains(&element)
                || (!implicitly_anchored_rows.is_empty()
                    && self
                        .bound_rows
                        .pseudo_elements
                        .get(&element)
                        .is_some_and(|rows| rows.0.iter().any(|row| implicitly_anchored_rows.contains(row))))
        })
    }

    pub(crate) fn change_anchor_name(
        &mut self,
        scope_host: Option<StyleNodeID>,
        anchor_name: usize,
        change: super::layout_changes::AnchorChange,
    ) {
        use super::layout_changes::AnchorChange;
        let scopes = &mut self.style_node_tables.anchor_name_elements;
        let names = scopes.entry(scope_host).or_default();
        let entry = Arc::make_mut(names.entry(anchor_name).or_default());
        let changed = match change {
            AnchorChange::Add(element) => entry.members.insert(element),
            AnchorChange::Remove(element) => entry.members.remove(&element),
        };
        if changed {
            entry.changed(change);
        }
        if entry.members.is_empty() {
            names.remove(&anchor_name);
            if names.is_empty() {
                scopes.remove(&scope_host);
            }
        }
    }

    pub(crate) fn set_anchor_tree_scopes(&mut self, element: StyleNodeID, scopes: AnchorTreeScopes) {
        let old_scopes = if scopes == AnchorTreeScopes::default() {
            self.style_node_tables.anchor_tree_scopes.remove(&element)
        } else {
            self.style_node_tables.anchor_tree_scopes.insert(element, scopes)
        };
        // NB: The same name can come from another style sheet with a change of style that affects no layout.
        let row = self.bound_row(element);
        let old_scopes = old_scopes.unwrap_or_default();
        if old_scopes.anchor_scope != scopes.anchor_scope && self.slot_is_live(row) {
            self.record_partial_relayout_escape();
            self.set_needs_layout_update(row, true);
        }
        if old_scopes.position_anchor != scopes.position_anchor && self.slot_is_live(row) {
            self.mark_positioned_box_for_layout(row);
        }
    }

    /// Marks the box that the contents of `element`, which has no box itself, are laid out in for relayout.
    pub(crate) fn relayout_box_around(&mut self, element: StyleNodeID) {
        let row = std::iter::successors(Some(element), |&element| self.style_node_flat_tree_parent(element))
            .map(|element| self.bound_row(element))
            .find(|&row| self.slot_is_live(row));
        if let Some(row) = row {
            self.record_partial_relayout_escape();
            self.set_needs_layout_update(row, true);
        }
    }

    /// The shadow host of the tree scope that the anchor-scope of `element` was declared in, or none for the document.
    pub(crate) fn tree_scope_host_of_anchor_scope(&self, element: StyleNodeID) -> Option<StyleNodeID> {
        let scopes = self.style_node_tables.anchor_tree_scopes.get(&element);
        scopes
            .and_then(|scopes| scopes.anchor_scope)
            .unwrap_or_else(|| self.tree_scope_host(element))
    }

    /// The shadow host of the tree scope that the position-anchor of `element` was declared in, or none for the
    /// document.
    pub(crate) fn tree_scope_host_of_position_anchor(&self, element: StyleNodeID) -> Option<StyleNodeID> {
        let scopes = self.style_node_tables.anchor_tree_scopes.get(&element);
        scopes
            .and_then(|scopes| scopes.position_anchor)
            .unwrap_or_else(|| self.tree_scope_host(element))
    }

    /// The last element in tree order registered under `anchor_name` in the tree scope hosted by
    /// `scope_host` that `is_acceptable` accepts.
    pub(crate) fn last_element_with_anchor_name(
        &self,
        scope_host: Option<StyleNodeID>,
        anchor_name: usize,
        is_acceptable: impl FnMut(&StyleNodeID) -> bool,
    ) -> Option<StyleNodeID> {
        let names = self.style_node_tables.anchor_name_elements.get(&scope_host)?;
        let elements = names.get(&anchor_name)?;
        if elements.members.len() == 1 {
            return elements.members.iter().copied().find(is_acceptable);
        }
        if elements.ordered.get().is_none() {
            // Share the limit across all comparisons so distant siblings cost at most one document walk.
            let mut remaining = 128;
            let precedes =
                |a, b| self.with_style_store(|engine| engine.precedes_in_shadow_including_order(a, b, &mut remaining));
            if elements.try_order(precedes).is_none() {
                let first = *elements.members.iter().next().expect("an empty name is removed");
                self.with_style_store(|engine| {
                    order_anchor_names(
                        &self.style_node_tables.anchor_name_elements,
                        engine.shadow_including_preorder(first),
                    );
                });
            }
        }
        elements
            .ordered
            .get()
            .expect("the lookup ordered the members")
            .iter()
            .rev()
            .copied()
            .find(is_acceptable)
    }

    /// The parent of `element` in the flat tree, where it is in that.
    pub(crate) fn style_node_flat_tree_parent(&self, element: StyleNodeID) -> Option<StyleNodeID> {
        self.with_style_store(|engine| engine.inheritance_parent(element))
    }

    /// The shadow host of the shadow tree `element` is in, or none in the document tree. A shadow
    /// root has no layout row, so the tree scope is named by its host.
    pub(crate) fn tree_scope_host(&self, element: StyleNodeID) -> Option<StyleNodeID> {
        self.with_style_store(|engine| engine.shadow_host_of(element))
    }

    /// What the row is scrolled to: the viewport's row holds the navigable's offset, a pseudo-element's box the
    /// pseudo-element's, and a row built for an element the element's. A fieldset's anonymous content box scrolls
    /// in place of the fieldset, so it holds the fieldset's offset, and the fieldset's own row then holds none. Every
    /// other row holds none, including the generated content inside a pseudo-element's box and a pseudo-element's
    /// box that has been replaced by another.
    pub(crate) fn row_scroll_offset(&self, slot: NodeSlotId) -> CssPixelPoint {
        if !self.slot_is_live(slot) {
            return CssPixelPoint::default();
        }
        if self.data(slot).kind.get() == NodeKind::FieldSetBox && self.fieldset_scroll_box(slot).is_some() {
            return CssPixelPoint::default();
        }
        let slot = self.scroll_owner(slot);
        let data = self.data(slot);
        if data.kind.get() == NodeKind::Viewport {
            return self.viewport_scroll_offset;
        }
        let Some(style_node) = self.node_style_node(slot) else {
            return CssPixelPoint::default();
        };
        let generated_for = data.generated_for.get();
        let offset = if generated_for != 0 {
            if self.bound_pseudo_element_row(style_node, generated_for) != slot {
                return CssPixelPoint::default();
            }
            self.style_node_tables
                .pseudo_element_scroll_offsets
                .get(&style_node)
                .map(|offsets| offsets[pseudo_element_scroll_offset_index(generated_for)])
        } else if super::node_facts::has_flag(data, NodeFlag::Anonymous) {
            None
        } else {
            self.style_node_tables.element_scroll_offsets.get(&style_node).copied()
        };
        offset.unwrap_or_default()
    }

    /// Sets the row's `HasScrollOffset` flag from what it is scrolled to, as a row is stamped,
    /// bound or unbound, and as the offset it holds changes. The viewport's row is measured eagerly
    /// anyway, so it never carries the flag.
    pub(super) fn refresh_has_scroll_offset_flag(&mut self, slot: NodeSlotId) {
        let has_scroll_offset = self.data(slot).kind.get() != NodeKind::Viewport
            && self.row_scroll_offset(slot) != CssPixelPoint::default();
        self.set_node_flag(slot, NodeFlag::HasScrollOffset, has_scroll_offset);
    }

    fn refresh_fieldset_scroll_flags(&mut self, parent: NodeSlotId, child: NodeSlotId) {
        if self.node_kind_if_live(parent) == Some(NodeKind::FieldSetBox)
            && self
                .node_data_if_live(child)
                .is_some_and(|row| row.is_anonymous_scroll_box())
        {
            self.refresh_has_scroll_offset_flag(child);
            self.refresh_has_scroll_offset_flag(parent);
        }
    }

    pub(crate) fn set_writing_suggestion(&mut self, suggestion: Option<PublishedWritingSuggestion>) {
        self.style_node_tables.writing_suggestion = suggestion;
    }

    pub(crate) fn writing_suggestion(&self) -> Option<PublishedWritingSuggestion> {
        self.style_node_tables.writing_suggestion.clone()
    }

    /// Records what the element has scrolled to, for every row built for it. A rebuild can leave
    /// an old row and its replacement both built for the element until the commit that retires the
    /// old one, and both answer for the element meanwhile.
    pub(crate) fn set_element_scroll_offset(&mut self, element: StyleNodeID, offset: CssPixelPoint) {
        let previous_offset = {
            let offsets = &mut self.style_node_tables.element_scroll_offsets;
            if offset == CssPixelPoint::default() {
                offsets.remove(&element)
            } else {
                offsets.insert(element, offset)
            }
        };
        if previous_offset.unwrap_or_default() != offset {
            self.note_scroll_offsets_moved();
        }
        let bound_row = self.bound_row(element);
        let mut cursor = (!bound_row.is_invalid()).then_some(bound_row);
        while let Some(row) = cursor {
            cursor = self.next_row_sharing_dom_node_with(bound_row, row);
            self.refresh_has_scroll_offset_flag(row);
            if let Some(inner) = self.fieldset_scroll_box(row) {
                self.refresh_has_scroll_offset_flag(inner);
            }
        }
    }

    /// Records what the pseudo-element of kind `generated_for` on `generator` has scrolled to.
    pub(crate) fn set_pseudo_element_scroll_offset(
        &mut self,
        generator: StyleNodeID,
        generated_for: u8,
        offset: CssPixelPoint,
    ) {
        let previous_offset = {
            let index = pseudo_element_scroll_offset_index(generated_for);
            let offsets = &mut self.style_node_tables.pseudo_element_scroll_offsets;
            if offset != CssPixelPoint::default() {
                std::mem::replace(&mut offsets.entry(generator).or_default()[index], offset)
            } else if let Some(element_offsets) = offsets.get_mut(&generator) {
                let previous_offset = std::mem::replace(&mut element_offsets[index], offset);
                if element_offsets.iter().all(|&offset| offset == CssPixelPoint::default()) {
                    offsets.remove(&generator);
                }
                previous_offset
            } else {
                CssPixelPoint::default()
            }
        };
        if previous_offset != offset {
            self.note_scroll_offsets_moved();
        }
        let bound_row = self.bound_pseudo_element_row(generator, generated_for);
        if !bound_row.is_invalid() {
            self.refresh_has_scroll_offset_flag(bound_row);
        }
    }

    /// Records what the navigable has scrolled the viewport to.
    pub(crate) fn set_viewport_scroll_offset(&mut self, offset: CssPixelPoint) {
        if std::mem::replace(&mut self.viewport_scroll_offset, offset) != offset {
            self.note_scroll_offsets_moved();
        }
    }

    /// Records the device pixels per CSS pixel the document is painted with.
    pub(crate) fn set_device_pixels_per_css_pixel(&mut self, device_pixels_per_css_pixel: f64) {
        self.device_pixels_per_css_pixel = device_pixels_per_css_pixel;
        self.mark_boxes_laid_out_by_scrolled_anchors_for_layout();
    }

    /// The scroll offset of the box `slot` as painting applies it, which moves scrolled content by whole device pixels.
    pub(crate) fn painted_row_scroll_offset(&self, slot: NodeSlotId) -> CssPixelPoint {
        let offset = self.row_scroll_offset(slot);
        let scale = self.device_pixels_per_css_pixel;
        let snap = |offset: CssPixels| CssPixels::nearest_value_for((offset.to_double() * scale).round() / scale);
        CssPixelPoint::new(snap(offset.x), snap(offset.y))
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#determine-position-fallback-styles
    /// Marks the boxes laid out with position options for relayout, as whether an option fits depends on where its
    /// anchors are scrolled to, and which option a name refers to can depend on the cascade layer order. Their boxes stay,
    /// so each keeps its last successful position option. The other boxes whose anchors scroll are marked as well.
    /// NB: Each option can read other anchors, through anchor() or a position-anchor of its own, so any scroll may change
    ///     which of them fits.
    pub(crate) fn mark_boxes_laid_out_by_scrolled_anchors_for_layout(&mut self) {
        let mut following = std::mem::take(&mut self.boxes_following_scrolled_anchors);
        following.retain(|&node, _| self.slot_is_live(node));
        let scrolled: Vec<NodeSlotId> = self
            .position_options_in_use
            .keys()
            .chain(following.keys())
            .copied()
            .filter(|&node| self.slot_is_live(node))
            .collect();
        self.boxes_following_scrolled_anchors = following;
        for node in scrolled {
            self.mark_positioned_box_for_layout(node);
        }
    }

    /// Marks an absolutely positioned box for relayout, which its containing block places anew.
    fn mark_positioned_box_for_layout(&mut self, node: NodeSlotId) {
        let confined = self.node_is_partial_relayout_boundary(node);
        if confined {
            self.set_node_flag(node, NodeFlag::NeedsOwnGeometryUpdate, true);
        }
        self.set_needs_layout_update(node, !confined);
    }

    /// The scroll state reads the offsets the rows hold, so it is read again before it is published next whenever one
    /// of them moves.
    fn note_scroll_offsets_moved(&mut self) {
        self.paint_state_mut().visual_context.needs_to_refresh_scroll_state = true;
    }

    /// Record whether the node sits in the user agent shadow tree of the focused text control.
    pub(crate) fn set_identity_in_focused_text_control(&mut self, node: StyleNodeID, value: bool) {
        let identities = &mut self.style_node_tables.identities_in_focused_text_control;
        let changed = if value {
            identities.insert(node)
        } else {
            identities.remove(&node)
        };
        if !changed {
            return;
        }
        let mut row = self.first_rows_by_style_node.head(node);
        while !row.is_invalid() {
            if let Some(line_root) = self.node_containing_block_if_live(row)
                && self.paintable_row_is_populated(line_root)
            {
                self.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(line_root);
                self.request_fragment_overflow_recalculation(line_root);
            }
            row = self.next_rows_with_same_style_node[row.slot_index() as usize];
        }
    }

    /// Whether the row's node sits in the user agent shadow tree of a text control that is focused
    /// right now. Only a row in a user agent shadow tree can be, which its construction flags
    /// answer, so the published set is asked about almost no row at all.
    pub(crate) fn node_is_in_focused_text_control(&self, id: NodeSlotId) -> bool {
        self.node_flags_if_live(id) & NodeFlag::IsInUserAgentShadowTree as u32 != 0
            && self.dom_node_style_node(id).is_some_and(|style_node| {
                self.style_node_tables
                    .identities_in_focused_text_control
                    .contains(&style_node)
            })
    }

    /// Clears a retired identity from every row still carrying it, and from every table keyed by
    /// it, including rows of a removed subtree that outlive the element's disconnection.
    pub(crate) fn forget_style_node(&mut self, style_node: StyleNodeID) {
        let StyleNodeTables {
            counters_sets,
            generated_content,
            svg_attribute_facts,
            math_attribute_facts,
            svg_points,
            svg_text_positions,
            css_box_mask_layer_references,
            anchor_name_elements,
            anchor_tree_scopes,
            implicit_anchor_elements,
            implicit_anchor_candidates,
            identities_in_focused_text_control,
            element_scroll_offsets,
            pseudo_element_scroll_offsets,
            last_successful_position_options,
            last_remembered_sizes,
            last_remembered_sizes_of_departed_elements: _,
            elements_relevant_to_the_user,
            writing_suggestion,
        } = &mut self.style_node_tables;
        // A text node can belong to the focused control and carry a writing suggestion,
        // but only elements and their pseudo-elements have entries in the other tables.
        identities_in_focused_text_control.remove(&style_node);
        if style_node.element_index().is_some() {
            counters_sets.forget(style_node);
            generated_content.forget(style_node);
            let removed_svg_attribute_facts = svg_attribute_facts.remove(&style_node);
            svg_points.remove(&style_node);
            svg_text_positions.remove(&style_node);
            let removed_mask_layer_references = css_box_mask_layer_references.remove(&style_node);
            math_attribute_facts.remove(&style_node);
            anchor_tree_scopes.remove(&style_node);
            implicit_anchor_elements.retain(|element, anchor| *element != style_node && *anchor != style_node);
            let removed_implicit_anchor = implicit_anchor_candidates.remove(&style_node);
            element_scroll_offsets.remove(&style_node);
            pseudo_element_scroll_offsets.remove(&style_node);
            last_successful_position_options.retain(|node, _| {
                !matches!(*node, BoundNode::Identity(id) | BoundNode::PseudoElement(id, _) if id == style_node)
            });
            last_remembered_sizes.remove(&style_node);
            elements_relevant_to_the_user.remove(&style_node);
            anchor_name_elements.remove(&Some(style_node));
            if removed_implicit_anchor {
                self.record_partial_relayout_escape();
            }
            // The SVG facts let go of the reference atoms they hold as they leave.
            if let Some(removed) = removed_svg_attribute_facts {
                self.retain_published_reference_atoms(
                    [0; PUBLISHED_REFERENCE_ATOM_COUNT],
                    Self::published_reference_atoms(&removed),
                );
            }
            if let Some(removed) = removed_mask_layer_references {
                self.retain_published_reference_atom_list(&[], &removed);
            }
        } else if writing_suggestion
            .as_ref()
            .is_some_and(|suggestion| suggestion.text == style_node)
        {
            *writing_suggestion = None;
        }
        loop {
            let row = self.first_rows_by_style_node.head(style_node);
            if row.is_invalid() {
                return;
            }
            self.set_node_style_node(row, None);
        }
    }

    pub(crate) fn set_node_style(
        &mut self,
        id: NodeSlotId,
        style_record: u64,
        payloads: Option<LayoutStyleRef>,
    ) -> bool {
        self.replace_node_style(id, style_record, payloads, StyleGroupChange::Possible)
    }

    /// Shows `payloads`, the style of `style_record`, in the row `id`, which pins the record.
    fn replace_node_style(
        &mut self,
        id: NodeSlotId,
        style_record: u64,
        payloads: Option<LayoutStyleRef>,
        groups: StyleGroupChange,
    ) -> bool {
        let pin = if style_record != 0 && payloads.is_some() {
            self.with_style_engine(|engine| engine.pin_layout_style_record(style_record));
            ArenaStylePin::Installed
        } else {
            ArenaStylePin::None
        };
        let mut shape = self.write_shape(id);
        let previous_payloads = shape.style.get();
        shape.install_style_record(payloads);
        let mut ends_or_starts_propagating_text_decorations = false;
        if groups == StyleGroupChange::Possible
            && let (Some(previous), Some(new)) = (previous_payloads, payloads)
        {
            // SAFETY: The previous style record stays pinned until we replace it below, and the new one is live.
            let (previous, new) = unsafe { (previous.view(), new.view()) };
            let data = self.data(id);
            let built_for = LayoutOfChildren::of_style(data, previous);
            if built_for != LayoutOfChildren::of_style(data, new)
                && !self.layouts_children_were_built_for.contains_key(&id)
            {
                self.layouts_children_were_built_for.insert(id, built_for);
            }
            // NB: Text decorations are not propagated to the contents of a box that is out of flow or an atomic inline.
            let data = self.data(id);
            let propagates_text_decorations = |style| {
                !super::node_facts::node_is_out_of_flow(data, Some(style))
                    && !super::node_facts::node_is_atomic_inline(data, Some(style))
            };
            ends_or_starts_propagating_text_decorations =
                propagates_text_decorations(previous) != propagates_text_decorations(new);
        }
        self.note_row_style(id);
        self.set_node_flag(id, NodeFlag::FollowsPrincipalStyle, false);
        if groups == StyleGroupChange::Possible {
            self.invalidate_overflow_after_style_change(id, previous_payloads);
            // SAFETY: The previous style record stays pinned until we replace it below.
            let previous_user_select =
                previous_payloads.map(|previous| unsafe { previous.view() }.misc_interaction().user_select);
            let user_select = self.style_view(id).map(|style| style.misc_interaction().user_select);
            if previous_user_select.is_some() && previous_user_select != user_select {
                self.paint_state.user_select_generation += 1;
            }
            if !self.data(id).first_child.get().is_invalid()
                && previous_payloads
                    .zip(self.node_style_if_live(id))
                    .is_none_or(|(previous, style)| {
                        // SAFETY: The previous style record stays pinned until we replace it below.
                        !super::rendered_text::same_text_rendering_inputs(unsafe { previous.view() }, style)
                    })
            {
                self.enroll_text_children_for_content_sync(id);
            }
        }
        let previous = self.replace_style_record(id.slot_index() as usize, style_record);
        if std::mem::replace(&mut self.style_record_pins[id.slot_index() as usize], pin) != ArenaStylePin::None {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(previous));
        }
        self.enroll_node_for_replaced_content_facts_sync_if_eligible(id);
        if ends_or_starts_propagating_text_decorations {
            self.push_propagated_text_decoration_damage(id);
        }
        self.note_first_line_rules(id);
        previous != style_record
    }

    /// Installs `payloads`, the style of `style_record`, in `slot` as the host publishes it. Unless the box keeps its
    /// layout inputs, this also drops the layout cached for `previous_payloads`, the style the box showed. `None`
    /// keeps that layout.
    pub(crate) fn install_style_record(
        &mut self,
        slot: NodeSlotId,
        style_record: u64,
        payloads: Option<LayoutStyleRef>,
        previous_payloads: Option<Option<LayoutStyleRef>>,
    ) {
        let keeps_layout_inputs = match previous_payloads {
            Some(previous) => {
                self.forget_last_successful_position_option_after_fallback_sensitive_change(slot, previous, payloads);
                self.style_move_keeps_layout_inputs(slot, previous, payloads)
            }
            None => true,
        };
        if self.set_node_style(slot, style_record, payloads) {
            self.refresh_style_flags(slot);
        }
        self.publish_new_size_container_geometry(slot);
        self.enroll_node_for_svg_paint_resources_sync(slot);
        if !keeps_layout_inputs {
            self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(slot);
        }
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#last-successful-position-option
    fn forget_last_successful_position_option_after_fallback_sensitive_change(
        &mut self,
        slot: NodeSlotId,
        previous: Option<LayoutStyleRef>,
        new: Option<LayoutStyleRef>,
    ) {
        if previous == new || !self.may_have_position_options() {
            return;
        }
        let node = self.bound_node_of(slot);
        if !self.position_options_in_use.contains_key(&slot)
            && !node.is_some_and(|node| {
                self.style_node_tables
                    .last_successful_position_options
                    .contains_key(&node)
            })
        {
            return;
        }
        let made_fallback_sensitive_change = match (previous, new) {
            (Some(previous), Some(new)) => {
                // SAFETY: A row's style is that of the record pinned for it.
                let (previous, new) = unsafe { (previous.view(), new.view()) };
                !crate::css::computed_values::style_payloads_position_fallback_inputs_equal(previous, new)
            }
            _ => true,
        };
        if made_fallback_sensitive_change {
            if let Some(node) = node {
                self.style_node_tables.last_successful_position_options.remove(&node);
            }
            self.position_options_in_use.remove(&slot);
        }
    }

    pub(crate) fn install_style_record_in_place_of_derived_style(
        &mut self,
        slot: NodeSlotId,
        style_record: u64,
        payloads: Option<LayoutStyleRef>,
    ) {
        let index = slot.slot_index() as usize;
        debug_assert!(self.style_record_pins[index] == ArenaStylePin::Derived);
        let shown = DerivedStyleRecord {
            record: self.style_records[index],
            payloads: self
                .data(slot)
                .style
                .get()
                .expect("a derived style row holds its style"),
        };
        self.style_record_pins[index] = ArenaStylePin::None;
        // Keep the style the box shows through the overflow comparison. Only the first
        // such style stays pinned for the later decision about relayout.
        let already_held = self.derived_styles_shown_before_host_installs.contains_key(&slot);
        if !already_held {
            self.derived_styles_shown_before_host_installs.insert(slot, shown);
        }
        self.install_style_record(slot, style_record, payloads, None);
        if already_held {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(shown.record));
        }
    }

    fn holds_derived_style_shown_before_host_install(&self, slot: NodeSlotId) -> bool {
        !self.derived_styles_shown_before_host_installs.is_empty()
            && self.derived_styles_shown_before_host_installs.contains_key(&slot)
    }

    fn decide_relayout_against_derived_style_shown_before_host_install(&mut self, slot: NodeSlotId) {
        if self.derived_styles_shown_before_host_installs.is_empty() {
            return;
        }
        let Some(shown) = self.derived_styles_shown_before_host_installs.remove(&slot) else {
            return;
        };
        if !self.style_move_keeps_layout_inputs(slot, Some(shown.payloads), self.data(slot).style.get()) {
            self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(slot);
            self.set_needs_layout_update(slot, true);
        }
        self.with_style_engine(|engine| engine.unpin_layout_style_record(shown.record));
    }

    /// Whether the box `slot` keeps the layout it cached when it shows `new` in place of `previous` (see
    /// [`crate::css::computed_values::style_payloads_layout_inputs_equal`]).
    pub(crate) fn style_move_keeps_layout_inputs(
        &self,
        slot: NodeSlotId,
        previous: Option<LayoutStyleRef>,
        new: Option<LayoutStyleRef>,
    ) -> bool {
        if previous == new {
            return true;
        }
        let (Some(previous), Some(new)) = (previous, new) else {
            return false;
        };
        // SAFETY: A row's style is that of the record pinned for it.
        let (previous, new) = unsafe { (previous.view(), new.view()) };
        let is_svg_box = super::node_facts::kind_is_svg_box(self.data(slot).kind.get());
        crate::css::computed_values::style_payloads_layout_inputs_equal(previous, new, is_svg_box)
    }

    /// Whether the box `slot` is one the host has work for as its style moves. The host styles the boxes the render side
    /// does not (see [`Self::box_takes_style_moves`]), and publishes the paint facts that images and media take from
    /// their element. A box that holds a style of the arena's or keeps the one it shows is styled in a way of its own. So
    /// is a table box, whose wrapper may take properties of it and so give it a style of the arena's, which the host
    /// hears of only as it installs the record of the box.
    fn box_is_styled_by_host(&self, slot: NodeSlotId) -> bool {
        let parent = self.data(slot).parent.get();
        !self.box_takes_style_moves(slot)
            || super::node_facts::kind_takes_paint_facts_from_element(self.data(slot).kind.get())
            || self.node_style_record_is_derived(slot)
            || self.node_keeps_style(slot)
            || (!parent.is_invalid() && self.data(parent).kind.get() == NodeKind::TableWrapper)
    }

    /// The box of the element or pseudo-element `row` of a hover's style update styles, `generated_for` naming the
    /// pseudo-element, or 0 for the element.
    fn hover_row_box(&self, row: &crate::css::style::bridge::FfiStyleDelta, generated_for: u8) -> NodeSlotId {
        let Some(node) = StyleNodeID::from_raw(row.style_node) else {
            return NodeSlotId::INVALID;
        };
        match generated_for {
            0 => self.bound_row(node),
            generated_for => self.bound_pseudo_element_row(node, generated_for),
        }
    }

    /// Whether the render side installs the style moves of the box `slot` ahead of the host. The host moves the content
    /// of an SVG resource, which has a box under every reference to it.
    fn box_takes_style_moves(&self, slot: NodeSlotId) -> bool {
        let kind = self.data(slot).kind.get();
        let takes_kind = kind_is_plain_box(kind)
            || matches!(
                kind,
                NodeKind::ListItemBox
                    | NodeKind::ListItemMarkerBox
                    | NodeKind::ImageBox
                    | NodeKind::VideoBox
                    | NodeKind::SVGSVGBox
                    | NodeKind::SVGGeometryBox
                    | NodeKind::SVGGraphicsBox
                    | NodeKind::SVGTextBox
            );
        takes_kind && self.next_rows_built_for_same_node[slot.slot_index() as usize].is_invalid()
    }

    /// Whether the move of `row` builds boxes again, which the box takes only from a build.
    pub(crate) fn hover_row_builds_boxes_again(&self, row: &crate::css::style::bridge::FfiStyleDelta) -> bool {
        row.record_damage & crate::css::style::bridge::FfiStyleInvalidationField::LevelMask as u32 >= REBUILD_LEVEL
    }

    /// Whether the box of the element or pseudo-element `row` of a hover's style update moves takes the row's
    /// record as the host's install of it would, without the host: the move rebuilds no box, and a box it styles is
    /// one that takes such moves (see [`Self::box_takes_style_moves`]) and shows the record the row moves from. List
    /// items, images and SVG boxes, which take facts from their element as the host styles them, take a move that only
    /// repaints them.
    pub(crate) fn takes_hover_row(&self, row: &crate::css::style::bridge::FfiStyleDelta, generated_for: u8) -> bool {
        self.hover_row_box_refusal(row, generated_for).is_none()
    }

    /// Why the box of the element or pseudo-element `row` of a hover's style update moves cannot take the row's
    /// record without the host, or none where it can (see [`Self::takes_hover_row`]).
    pub(crate) fn hover_row_box_refusal(
        &self,
        row: &crate::css::style::bridge::FfiStyleDelta,
        generated_for: u8,
    ) -> Option<String> {
        use crate::css::style::bridge::FfiStyleInvalidationField;
        let level = row.record_damage & FfiStyleInvalidationField::LevelMask as u32;
        if level >= REBUILD_LEVEL {
            return Some("a move that builds boxes again".into());
        }
        let slot = self.hover_row_box(row, generated_for);
        // The anonymous boxes that give the text of a `display: contents` element its style take it from the host.
        if slot.is_invalid()
            && generated_for == 0
            && row.old_style_record != row.new_style_record
            && StyleNodeID::from_raw(row.style_node)
                .is_some_and(|element| !self.display_contents_text_wrappers(element).is_empty())
        {
            return Some("an element without a box, whose text has one".into());
        }
        // A row without a new record moves only what its element's children inherit.
        if slot.is_invalid() || row.old_style_record == row.new_style_record || row.new_style_record == 0 {
            return None;
        }
        let kind = self.data(slot).kind.get();
        // A hover lays out before the host publishes the facts boxes other than plain ones take from their element.
        if !self.box_takes_style_moves(slot) || (level >= RELAYOUT_LEVEL && !kind_is_plain_box(kind)) {
            return Some(format!("a {kind:?} box at damage level {level}"));
        }
        if self.style_records[slot.slot_index() as usize] != row.old_style_record {
            return Some("a box that shows another record".into());
        }
        if self.style_record_pins[slot.slot_index() as usize] == ArenaStylePin::Sampled {
            return Some("a box that shows an animation sample".into());
        }
        if self.node_style_record_is_derived(slot) {
            return Some("a box whose record the arena derived".into());
        }
        // What a first line shows there derives from the style of the row, which only an update of the host's refreshes.
        if self.first_line_styles().contains_key(&slot) {
            return Some("a box on a first line with a style of its own".into());
        }
        let parent = self.data(slot).parent.get();
        (!parent.is_invalid() && self.data(parent).kind.get() == NodeKind::TableWrapper).then(|| "a table box".into())
    }

    /// Whether the box of the element or pseudo-element `row` of a hover's style update styles shows the record the
    /// row moves to already, or there is no box.
    pub(crate) fn hover_row_box_shows_its_record(
        &self,
        row: &crate::css::style::bridge::FfiStyleDelta,
        generated_for: u8,
    ) -> bool {
        let slot = self.hover_row_box(row, generated_for);
        slot.is_invalid() || self.style_records[slot.slot_index() as usize] == row.new_style_record
    }

    /// Installs the record `row` of a hover's style update moves to in the box of its element or pseudo-element,
    /// which [`Self::takes_hover_row`] took, as the host's install of the row does: the style, the styles the box's
    /// anonymous descendants inherit, and the relayout, the visual contexts and the repaint the move asks for.
    pub(crate) fn install_hover_row(
        &mut self,
        host_calls: HostCalls<'_>,
        row: &crate::css::style::bridge::FfiStyleDelta,
        generated_for: u8,
    ) {
        use crate::css::style::bridge::FfiStyleInvalidationField;
        let slot = self.hover_row_box(row, generated_for);
        if slot.is_invalid() || row.old_style_record == row.new_style_record || row.new_style_record == 0 {
            return;
        }
        let previous_payloads = self.data(slot).style.get();
        let payloads = self.with_style_engine(|engine| {
            engine
                .style_record_payloads(row.new_style_record)
                .map(LayoutStyleRef::of_groups)
        });
        let implicit_anchor_changed_visibility =
            self.implicit_anchor_changed_visibility(slot, previous_payloads, payloads);
        self.install_style_record(slot, row.new_style_record, payloads, Some(previous_payloads));
        self.reinherit_anonymous_descendants(HostCalls(host_calls.0), slot);
        let level = row.record_damage & FfiStyleInvalidationField::LevelMask as u32;
        if (level >= RELAYOUT_LEVEL || implicit_anchor_changed_visibility)
            && let Some(style_node) = self.node_style_node(slot)
        {
            self.mark_row_for_relayout_after_style_change(style_node, slot);
        }
        self.note_style_visual_context_moves(slot, row.record_damage);
        self.note_paint_change_for_repaint(slot, RowPaintChange::EVERYTHING_IT_PAINTS);
    }

    /// Notes the visual contexts a style move with `damage`, an `FfiStyleInvalidationField` word, moves for `slot`'s
    /// box, which the next recording builds again: those up to the level the word carries, and the nodes of the box's
    /// stacking context where the move rebuilds it, as a z-index change does alone.
    pub(crate) fn note_style_visual_context_moves(&mut self, slot: NodeSlotId, damage: u32) {
        use crate::css::style::bridge::FfiStyleInvalidationField;
        use crate::painting::visual_context::dirty::VisualContextBoxDirtyKind;
        let visual_contexts = (damage >> FfiStyleInvalidationField::VisualContextShift as u32)
            & FfiStyleInvalidationField::LevelMask as u32;
        let rebuilds_stacking_context = damage & FfiStyleInvalidationField::RebuildStackingContext as u32 != 0;
        if (visual_contexts == 0 && !rebuilds_stacking_context)
            || !crate::painting::paint_read::GeometryRead::paintable_row_is_populated(self, slot)
        {
            return;
        }
        let kind = match (visual_contexts, rebuilds_stacking_context) {
            (1, false) => VisualContextBoxDirtyKind::StyleValueChange,
            _ => VisualContextBoxDirtyKind::StyleStructuralChange,
        };
        self.note_visual_context_box_dirty(slot, kind);
    }

    /// Whether the box `row` shows `sample`, a sample of `kind` of the effects of its element, where
    /// [`Self::install_sample`] would. A box the host styles in a way of its own shows no sample, and neither does one
    /// whose sample moves the style of an anonymous box: the host would have to hear of a style it does not read.
    pub(crate) fn takes_sample(&self, row: NodeSlotId, sample: &DerivedStyleRecord, kind: SampleKind) -> bool {
        self.takes_sample_beside_anonymous_boxes(row, kind)
            && !self.sample_moves_anonymous_box_style(row, Some(sample.payloads))
    }

    /// Whether the box `row` shows a sample of `kind` of the effects of its element where the anonymous boxes below it
    /// show what they inherit of the sample beside it (see [`Self::anonymous_child_samples`]). A table box shows none,
    /// as its table wrapper takes properties of its own from it.
    pub(crate) fn takes_sample_beside_anonymous_boxes(&self, row: NodeSlotId, kind: SampleKind) -> bool {
        let parent = self.data(row).parent.get();
        matches!(
            self.data(row).kind.get(),
            NodeKind::Box | NodeKind::BlockContainer | NodeKind::InlineNode
        ) && self.style_record_pins[row.slot_index() as usize] != ArenaStylePin::Derived
            && (kind == SampleKind::Transition || !self.node_keeps_style(row))
            && self.node_style_node(row).is_some()
            && (parent.is_invalid() || self.data(parent).kind.get() != NodeKind::TableWrapper)
            // NB: What the content of a first line shows there derives from the style of the row, which only an update
            //     of the host's refreshes.
            && !self.first_line_styles().contains_key(&row)
    }

    /// The anonymous boxes below the box `row` that inherit what they show from it, as the host reinherits them (see
    /// [`Self::reinherit_anonymous_descendants`]): the anonymous wrappers among its children, and theirs.
    pub(crate) fn anonymous_descendants(&self, row: NodeSlotId) -> smallvec::SmallVec<[NodeSlotId; 2]> {
        let mut descendants = smallvec::SmallVec::new();
        let mut parents: smallvec::SmallVec<[NodeSlotId; 2]> = smallvec::smallvec![row];
        while let Some(parent) = parents.pop() {
            let mut child = self.data(parent).first_child.get();
            while !child.is_invalid() {
                let flags = self.data(child).flags.get();
                if flags & NodeFlag::Anonymous as u32 != 0 && flags & NodeFlag::HasStyle as u32 != 0 {
                    descendants.push(child);
                    parents.push(child);
                }
                child = self.data(child).next_sibling.get();
            }
        }
        descendants
    }

    /// What the anonymous boxes below the box `row` show where it shows `sample`: each inherits what it inherits of
    /// its parent's again over `host_record` of it, the record the host installed in it. The boxes of `::before`,
    /// `::after` and `::marker`, which inherit from their element rather than their parent, show their own samples, and
    /// so do the boxes below them. Answers none where one of them follows another pseudo-element or styles a table
    /// wrapper, which only the host restyles.
    pub(crate) fn anonymous_child_samples(
        &mut self,
        row: NodeSlotId,
        sample: &DerivedStyleRecord,
        host_record: impl Fn(&Self, NodeSlotId) -> u64,
    ) -> Option<smallvec::SmallVec<[(NodeSlotId, DerivedStyleRecord); 2]>> {
        let mut samples: smallvec::SmallVec<[(NodeSlotId, DerivedStyleRecord); 2]> = smallvec::SmallVec::new();
        let mut parents: smallvec::SmallVec<[(NodeSlotId, u64); 2]> = smallvec::smallvec![(row, sample.record)];
        while let Some((parent, parent_record)) = parents.pop() {
            let mut child = self.data(parent).first_child.get();
            while !child.is_invalid() {
                let data = self.data(child);
                let flags = data.flags.get();
                let shows_own_sample = flags & NodeFlag::IsPseudoElementPrincipalBox as u32 != 0
                    && matches!(
                        data.generated_for.get(),
                        GENERATED_FOR_BEFORE | GENERATED_FOR_AFTER | GENERATED_FOR_MARKER
                    );
                if flags & NodeFlag::Anonymous as u32 != 0
                    && flags & NodeFlag::HasStyle as u32 != 0
                    && !shows_own_sample
                {
                    let wraps = matches!(data.kind.get(), NodeKind::BlockContainer | NodeKind::InlineNode)
                        && flags & NodeFlag::IsPseudoElementPrincipalBox as u32 == 0
                        && data.generated_for.get() == 0
                        && matches!(
                            self.style_record_pins[child.slot_index() as usize],
                            ArenaStylePin::Derived | ArenaStylePin::Sampled
                        );
                    if !wraps {
                        self.with_style_engine(|engine| {
                            for (_, sample) in &samples {
                                engine.unpin_layout_style_record(sample.record);
                            }
                        });
                        return None;
                    }
                    let column_source = self
                        .anonymous_box_column_source(child)
                        .filter(|source| *source == row)
                        .map(|_| sample.record);
                    let child_host_record = host_record(self, child);
                    // NB: A composition is derived from its parent again, so it keeps the style it is laid out in.
                    let derived =
                        if self.text_wrapper_kind(child) == Some(super::tree_plan::TextWrapperKind::TextCombine) {
                            self.derive_anonymous_style_record(
                                parent_record,
                                AnonymousStyleKind::TextCombine,
                                AnonymousStyleOverrides::default(),
                            )
                        } else {
                            self.reinherit_anonymous_style_record(child_host_record, parent_record, column_source)
                        };
                    parents.push((child, derived.record));
                    samples.push((child, derived));
                }
                child = self.data(child).next_sibling.get();
            }
        }
        Some(samples)
    }

    /// Shows `sample`, a sample of `kind` of the effects of the element whose box `row` is, in the box in place of the
    /// record the host installed, with the relayout the move asks for, where the box takes it (see
    /// [`Self::takes_sample`]). Answers the host's style where the box held it, or nothing where it held a sample
    /// already, which `sample` replaces.
    pub(crate) fn install_sample(
        &mut self,
        row: NodeSlotId,
        sample: DerivedStyleRecord,
        kind: SampleKind,
    ) -> Result<Option<HostStyle>, NeedsHost> {
        if !self.takes_sample(row, &sample, kind) {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(sample.record));
            return Err(NeedsHost);
        }
        Ok(self.install_sample_beside_anonymous_boxes(row, sample, StyleRelayout::ByLayoutAffectingGroups))
    }

    /// Shows `sample` in the box `row`, which [`Self::takes_sample_beside_anonymous_boxes`] answers for, or in one of
    /// the anonymous boxes below such a box, which shows what it inherits of the sample (see
    /// [`Self::anonymous_child_samples`]), in place of the record the host installed. Answers the host's style where
    /// the box held it, or nothing where it held a sample already, which `sample` replaces. The box lays out again as
    /// `relayout` decides.
    pub(crate) fn install_sample_beside_anonymous_boxes(
        &mut self,
        row: NodeSlotId,
        sample: DerivedStyleRecord,
        relayout: StyleRelayout,
    ) -> Option<HostStyle> {
        let index = row.slot_index() as usize;
        let previous = self.style_records[index];
        let host_style = match self.style_record_pins[index] {
            ArenaStylePin::Sampled => None,
            pin => Some(HostStyle { record: previous, pin }),
        };
        self.style_record_pins[index] = ArenaStylePin::Sampled;
        self.show_style(row, self.node_style_node(row), sample, relayout);
        if host_style.is_none() {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(previous));
        }
        host_style
    }

    /// Whether showing a style with `payloads` in `row` moves the style of an anonymous box: the table wrapper's, which
    /// takes properties of its table box of its own, or an anonymous child's, which inherits the inherited groups.
    fn sample_moves_anonymous_box_style(&self, row: NodeSlotId, payloads: Option<LayoutStyleRef>) -> bool {
        let parent = self.data(row).parent.get();
        if !parent.is_invalid() && self.data(parent).kind.get() == NodeKind::TableWrapper {
            return true;
        }
        let anonymous_with_style = NodeFlag::Anonymous as u32 | NodeFlag::HasStyle as u32;
        let mut child = self.data(row).first_child.get();
        while !child.is_invalid() {
            if self.data(child).flags.get() & anonymous_with_style == anonymous_with_style {
                return !style_payloads_equal_in_inherited_groups(self.data(row).style.get(), payloads);
            }
            child = self.data(child).next_sibling.get();
        }
        false
    }

    /// Whether the style the box `row` shows differs from the record `host_record`, which the host installed for it, in
    /// what its children inherit.
    pub(crate) fn shows_other_inherited_style_than(&self, row: NodeSlotId, host_record: u64) -> bool {
        let Some(host_payloads) =
            self.with_style_store(|engine| engine.style_record_payloads(host_record).map(LayoutStyleRef::of_groups))
        else {
            return true;
        };
        !style_payloads_equal_in_inherited_groups(self.data(row).style.get(), Some(host_payloads))
    }

    /// Gives `row` back the style the host installed for it, which a clock tick took to show a sample in its place. The
    /// box lays out again as `relayout` decides.
    pub(crate) fn restore_host_style(&mut self, row: NodeSlotId, host_style: HostStyle, relayout: StyleRelayout) {
        let index = row.slot_index() as usize;
        assert!(
            self.style_record_pins[index] == ArenaStylePin::Sampled,
            "a box shows a sample until its host's style is restored"
        );
        let sample = self.style_records[index];
        let HostStyle { record, pin } = host_style;
        let payloads = self.with_style_store(|engine| {
            LayoutStyleRef::of_groups(
                engine
                    .style_record_payloads(record)
                    .expect("the host's style record is live while a box shows a sample"),
            )
        });
        self.style_record_pins[index] = pin;
        self.show_style(
            row,
            self.node_style_node(row),
            DerivedStyleRecord { record, payloads },
            relayout,
        );
        self.with_style_engine(|engine| engine.unpin_layout_style_record(sample));
    }

    /// Shows `style` in `row`, whose pin the caller set, as the host's install of a row of a box that styles no anonymous
    /// box does, laying the box out again as `relayout` decides. A move whose damage only repaints, such as one of
    /// `color`, lays out nothing again.
    fn show_style(
        &mut self,
        row: NodeSlotId,
        style_node: Option<StyleNodeID>,
        style: DerivedStyleRecord,
        relayout: StyleRelayout,
    ) {
        let previous_payloads = self.data(row).style.get();
        self.replace_style_record(row.slot_index() as usize, style.record);
        let mut shape = self.write_shape(row);
        shape.set_style(Some(style.payloads));
        shape.mark();
        self.note_row_style(row);
        self.refresh_style_flags(row);
        self.invalidate_overflow_after_style_change(row, previous_payloads);
        self.enroll_text_children_for_content_sync(row);
        self.enroll_node_for_replaced_content_facts_sync_if_eligible(row);
        self.enroll_node_for_svg_paint_resources_sync(row);
        self.note_first_line_rules(row);
        if self.style_move_keeps_layout_inputs(row, previous_payloads, Some(style.payloads)) {
            return;
        }
        if let StyleRelayout::ByDamage(damage) = relayout
            && (damage & crate::css::style::bridge::FfiStyleInvalidationField::LevelMask as u32) < RELAYOUT_LEVEL
        {
            self.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(row);
            return;
        }
        self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(row);
        if let Some(style_node) = style_node {
            self.mark_row_for_relayout_after_style_change(style_node, row);
        }
    }

    /// Marks the box of the element `element` names for the relayout a style change asks for. Only a full layout pass
    /// propagates the viewport's overflow, writing mode and direction from their elements again, so the relayout of one
    /// of them does not finish as a partial relayout, even where the element has no box.
    pub(crate) fn mark_element_for_relayout_after_style_change(
        &mut self,
        element: StyleNodeID,
        rebuilds_layout_tree: bool,
    ) {
        let viewport_propagation_source =
            super::viewport_propagation::element_is_viewport_propagation_source(self, element);
        if viewport_propagation_source {
            self.record_partial_relayout_escape();
        }
        let slot = self.bound_row(element);
        if !slot.is_invalid() {
            self.mark_row_for_relayout(element, slot, !viewport_propagation_source && !rebuilds_layout_tree);
        }
    }

    /// Marks `slot`, the box of the element `style_node` names or of one of its pseudo-elements, for the relayout a style
    /// change that builds no box again asks for.
    pub(crate) fn mark_row_for_relayout_after_style_change(&mut self, style_node: StyleNodeID, slot: NodeSlotId) {
        if slot == self.bound_row(style_node) {
            self.mark_element_for_relayout_after_style_change(style_node, false);
        } else {
            self.mark_row_for_relayout(style_node, slot, true);
        }
    }

    /// A relayout of an absolutely positioned partial relayout boundary stays confined to it, as the box contributes
    /// nothing to ancestor layout; a rendered ::backdrop keeps it from being confined, as its box is the element box's
    /// sibling.
    fn mark_row_for_relayout(&mut self, style_node: StyleNodeID, slot: NodeSlotId, may_be_confined_to_boundary: bool) {
        let confined = may_be_confined_to_boundary
            && super::node_facts::kind_is_box(self.data(slot).kind.get())
            && self
                .style_view(slot)
                .is_some_and(|payloads| payloads.is_absolutely_positioned())
            && self.node_is_partial_relayout_boundary(slot)
            && self
                .bound_pseudo_element_row(style_node, super::node_data::GENERATED_FOR_BACKDROP)
                .is_invalid();
        if confined {
            self.set_node_flag(slot, NodeFlag::NeedsOwnGeometryUpdate, true);
        }
        self.set_needs_layout_update(slot, !confined);
    }

    pub(crate) fn enroll_node_for_svg_paint_resources_sync(&mut self, id: NodeSlotId) {
        use crate::painting::svg_paint_resources::SvgPaintResourceKind;
        let Some(style) = self.node_style_if_live(id) else {
            return;
        };
        let effects = style.effects();
        let mut kinds = 0;
        if crate::painting::css_filter::contains_url(&effects.filter) {
            kinds |= SvgPaintResourceKind::Filter.bit();
        }
        if crate::painting::css_filter::contains_url(&effects.backdrop_filter) {
            kinds |= SvgPaintResourceKind::BackdropFilter.bit();
        }
        if crate::painting::node_painting::is_svg_path(self.data(id).kind.get()) {
            let svg = style.inherited_svg();
            if svg.fill.kind == crate::css::computed_value_types::SVG_PAINT_URL {
                kinds |= SvgPaintResourceKind::Fill.bit();
            }
            if svg.stroke.kind == crate::css::computed_value_types::SVG_PAINT_URL {
                kinds |= SvgPaintResourceKind::Stroke.bit();
            }
        }
        self.svg_paint_resources.set_enrolled_kinds(id, kinds);
    }

    pub(crate) fn svg_paint_resources(&self) -> &crate::painting::svg_paint_resources::SvgPaintResources {
        &self.svg_paint_resources
    }

    pub(crate) fn svg_paint_resources_mut(&mut self) -> &mut crate::painting::svg_paint_resources::SvgPaintResources {
        &mut self.svg_paint_resources
    }

    /// A fork of the arena, linked to `engine`, the fork of its style engine: the flags the arena shares with the host
    /// are its own. See [`crate::fork`].
    pub(crate) fn fork(&self, engine: crate::css::style::StyleEngineHandle) -> Self {
        let mut fork = self.clone();
        fork.style_engine = ArenaStyleEngine(engine);
        fork.svg_paint_resources.detach_enrolled_flag_for_fork();
        fork.first_paint_text_rows.detach_any_noted_flag_for_fork();
        fork.line_and_letter_styles_derived = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            self.line_and_letter_styles_derived
                .load(std::sync::atomic::Ordering::Relaxed),
        ));
        fork
    }

    /// See [`crate::painting::svg_paint_resources::SvgPaintResources::share_enrolled_flag`].
    pub(crate) fn share_svg_paint_resources_enrolled(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.svg_paint_resources.share_enrolled_flag(flag);
    }

    pub(crate) fn share_line_and_letter_styles_derived(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.line_and_letter_styles_derived = flag;
    }

    /// Shares with the host the flag raised while any text row waits for paint timing to look at it.
    pub(crate) fn share_text_rows_noted_for_first_paint(
        &mut self,
        flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.first_paint_text_rows.share_any_noted_flag(flag);
    }

    /// Gives the row at `index` the style record `record`, answering the one it held. A row whose record changes no
    /// longer holds the image resources it was owed for the old one.
    fn replace_style_record(&mut self, index: usize, record: u64) -> u64 {
        let previous = std::mem::replace(&mut self.style_records[index], record);
        if previous != record {
            self.image_resources_owed[index] = false;
            self.rows_naming_uninstalled_records += u32::from(crate::css::style::names_an_uninstalled_record(record));
            self.rows_naming_uninstalled_records -= u32::from(crate::css::style::names_an_uninstalled_record(previous));
        }
        previous
    }

    /// Whether the host has to attach the image resources of `id`'s current style record, noting that it is owed them
    /// if so. The host attached them already where it was owed them for the record the row still holds. Boxes whose
    /// paint facts also follow their element's own state, such as a form control's or a media element's, are owed
    /// them on every visit.
    pub(crate) fn owe_style_image_resources_once(&mut self, id: NodeSlotId) -> bool {
        if super::node_facts::kind_takes_paint_facts_from_element(self.data(id).kind.get()) {
            return true;
        }
        let index = id.slot_index() as usize;
        let record = self.style_records[index];
        record == 0 || !std::mem::replace(&mut self.image_resources_owed[index], true)
    }

    pub(crate) fn node_style_record(&self, id: NodeSlotId) -> u64 {
        assert!(
            self.slot_is_live(id),
            "layout node arena read the style record of a dead slot"
        );
        self.style_records[id.slot_index() as usize]
    }

    /// Whether the row's record is one the arena derived for it rather than one its node published.
    pub(crate) fn node_style_record_is_derived(&self, id: NodeSlotId) -> bool {
        assert!(
            self.slot_is_live(id),
            "layout node arena read the style pin of a dead slot"
        );
        self.style_record_pins[id.slot_index() as usize] == ArenaStylePin::Derived
    }

    /// Whether the row shows the record its node published when the layout tree build stamped the row, which no style
    /// the host installed since replaced.
    pub(crate) fn node_style_record_is_stamped(&self, id: NodeSlotId) -> bool {
        self.style_record_pins[id.slot_index() as usize] == ArenaStylePin::Published
    }

    /// How the box `id` laid out its children when a build last planned them, which the style it shows does not say where
    /// the box took another since.
    pub(crate) fn layout_children_were_built_for(&self, id: NodeSlotId) -> Option<LayoutOfChildren> {
        self.layouts_children_were_built_for.get(&id).copied().or_else(|| {
            self.style_view(id)
                .map(|style| LayoutOfChildren::of_style(self.data(id), style))
        })
    }

    fn take_layout_children_were_built_for(&mut self, id: NodeSlotId) {
        if !self.layouts_children_were_built_for.is_empty() {
            self.layouts_children_were_built_for.remove(&id);
        }
    }

    /// Whether the row shows a style the arena derived for it, or an animation sample, rather than one its node published.
    pub(crate) fn node_shows_style_of_arena(&self, id: NodeSlotId) -> bool {
        matches!(
            self.style_record_pins[id.slot_index() as usize],
            ArenaStylePin::Derived | ArenaStylePin::Sampled
        )
    }

    /// Has a row that is leaving the layout tree keep its style. A text row has no record of its own.
    pub(crate) fn keep_style_of_detached_row(&mut self, row: NodeSlotId) {
        if super::tree_builder::node_kind_is_node_with_style(self.data(row).kind.get())
            && self.style_records[row.slot_index() as usize] != 0
        {
            self.set_node_keeps_style(row, true);
        }
    }

    pub(crate) fn set_node_keeps_style(&mut self, id: NodeSlotId, keeps_style: bool) {
        if self.node_keeps_style(id) != keeps_style {
            self.rows_keep_style[id.slot_index() as usize] = keeps_style;
        }
    }

    /// Whether the row keeps the style it shows, whatever its element holds.
    fn node_keeps_style(&self, id: NodeSlotId) -> bool {
        self.rows_keep_style[id.slot_index() as usize]
    }

    /// The style the row shows, for the host to hold.
    pub(crate) fn held_node_style(
        &self,
        id: NodeSlotId,
    ) -> Option<std::sync::Arc<crate::css::style::pipeline::Record>> {
        // The arenas of some unit tests have no style engine.
        if self.style_engine.0.is_null() {
            return None;
        }
        let record = self.node_style_record(id);
        self.with_style_store(|engine| engine.host_record(record).cloned())
    }

    pub(crate) fn set_style_engine(&mut self, style_engine: crate::css::style::StyleEngineHandle) {
        self.style_engine = ArenaStyleEngine(style_engine);
    }

    /// True while a synchronous layout pass, including its commit, is on the stack. Computed
    /// values must never be replaced in that window: the pass caches decoded style and borrows
    /// payload pointers that a replacement would invalidate under it.
    pub(crate) fn layout_pass_is_running(&self) -> bool {
        self.active_layout_pass_depth > 0
    }

    pub(crate) fn begin_active_layout_pass(&mut self) {
        self.active_layout_pass_depth += 1;
    }

    /// Leaves a pass, and answers whether it was the outermost one.
    pub(crate) fn leave_active_layout_pass(&mut self) -> bool {
        let depth = self.active_layout_pass_depth;
        assert!(depth > 0, "layout pass depth underflow");
        self.active_layout_pass_depth = depth - 1;
        depth == 1
    }

    pub(crate) fn set_layout_root(&mut self, viewport: NodeSlotId) {
        self.layout_root = viewport;
    }

    pub(crate) fn layout_root(&self) -> NodeSlotId {
        self.layout_root
    }

    /// Whether `id` is the live box of an `<svg>` document element.
    pub(crate) fn is_document_svg_root_box(&self, id: NodeSlotId) -> bool {
        let layout_root = self.layout_root();
        self.slot_is_live(id)
            && !layout_root.is_invalid()
            && self.data(id).kind.get() == NodeKind::SVGSVGBox
            && self.data(id).parent.get() == layout_root
    }

    /// Note the natural size layout negotiated for the box of an `<svg>` document element.
    pub(crate) fn note_document_svg_root_natural_size(
        &mut self,
        root_box: NodeSlotId,
        natural_size: crate::css::style::NaturalSize,
    ) {
        self.document_svg_root_natural_size = Some((root_box, natural_size));
    }

    pub(crate) fn note_content_inline_size(&mut self, size: Option<CssPixels>) {
        self.content_inline_size = size;
    }

    pub(crate) fn content_inline_size(&self) -> Option<CssPixels> {
        self.content_inline_size
    }

    pub(crate) fn note_container_bases_read_by_committed_layout(
        &mut self,
        reads: Vec<super::run_state::ContainerLengthRead>,
    ) {
        let mut readers_noted = HashSet::default();
        for read in reads {
            let bases_read = self
                .container_bases_read_by_committed_layout
                .entry(read.reader)
                .or_default();
            if readers_noted.insert(read.reader) {
                bases_read.clear();
            }
            bases_read.push((read.element, read.bases));
        }
    }

    pub(crate) fn mark_container_length_readers_whose_bases_moved_for_layout(&mut self) {
        if self.container_bases_read_by_committed_layout.is_empty() {
            return;
        }
        let mut readers_whose_bases_moved = Vec::new();
        for (&reader, bases_read) in self.container_bases_read_by_committed_layout.iter() {
            if !self.slot_is_live(reader) {
                readers_whose_bases_moved.push(reader);
                continue;
            }
            let bases_moved = bases_read.iter().any(|&(element, bases)| {
                self.dom_node_style_node(reader) != Some(element)
                    || self.with_style_store(|engine| engine.container_unit_bases(element, false)) != bases
            });
            if bases_moved {
                readers_whose_bases_moved.push(reader);
            }
        }
        for reader in readers_whose_bases_moved {
            self.container_bases_read_by_committed_layout.remove(&reader);
            if self.slot_is_live(reader) {
                self.set_needs_layout_update(reader, true);
            }
        }
    }

    /// The natural size of the document's `<svg>` document element as its last layout negotiated
    /// it, unless it is what the last call handed over. The size is all absent if the document
    /// element is no `<svg>` with a box.
    pub(crate) fn take_changed_document_svg_root_natural_size(&mut self) -> Option<crate::css::style::NaturalSize> {
        let current = self
            .document_svg_root_natural_size
            .filter(|&(root_box, _)| self.is_document_svg_root_box(root_box))
            .map(|(_, natural_size)| natural_size)
            .unwrap_or_default();
        (self.handed_over_document_svg_root_natural_size.replace(current) != Some(current)).then_some(current)
    }

    /// Publish the natural size of the image the image box `id` owns the provider of, which the
    /// box's replaced content facts are derived from.
    pub(crate) fn set_owned_image_natural_size(
        &mut self,
        id: NodeSlotId,
        natural_size: crate::css::style::NaturalSize,
    ) {
        assert_eq!(self.data(id).kind.get(), NodeKind::ImageBox);
        self.owned_image_natural_sizes.insert(id, natural_size);
        self.enroll_node_for_replaced_content_facts_sync(id);
    }

    /// Whether the tree the arena holds already reflects every pending update. A document without
    /// a layout root needs one built, so it is never up to date; the DOM-side half of the answer
    /// comes in as `document_needs_layout_tree_build`.
    pub(crate) fn layout_is_up_to_date(&self, document_needs_layout_tree_build: bool) -> bool {
        let layout_root = self.layout_root();
        if layout_root.is_invalid() {
            return false;
        }
        !self.node_needs_layout_update(layout_root)
            && !document_needs_layout_tree_build
            && !self.layout_tree_update_marks_need_build()
            && !self.needs_full_layout_tree_update()
            && !self.has_partial_relayout_boundary_roots()
    }

    /// Whether the rows may hold boxes of nodes that left the document, which the committed layout of the boxes around
    /// them still names: only a layout round that leaves layout up to date takes them out of it.
    pub(crate) fn has_boxes_removed_ahead_of_layout(&self) -> bool {
        self.boxes_removed_ahead_of_layout
    }

    pub(crate) fn note_boxes_removed_ahead_of_layout(&mut self) {
        self.last_proven_geometry = None;
        self.boxes_removed_ahead_of_layout = true;
    }

    /// Notes that a layout round ended, which took the boxes of the nodes that left the document out of the committed
    /// layout where it left layout up to date.
    pub(crate) fn note_layout_round_ended(&mut self, viewport_size: (i32, i32)) {
        if self.layout_is_up_to_date(false) {
            self.boxes_removed_ahead_of_layout = false;
            self.forget_rows_marked_for_layout_themselves();
            self.settled_viewport_size = Some(viewport_size);
        }
    }

    /// Marks the boxes that establish an orthogonal flow for relayout where the viewport moved since the last layout, as
    /// the size of the initial containing block limits their inline size, which neither the runs nor the intrinsic sizes
    /// kept for them and the boxes around them tell.
    /// https://drafts.csswg.org/css-writing-modes-4/#orthogonal-auto
    pub(crate) fn mark_orthogonal_flows_for_layout_if_viewport_moved(&mut self, viewport_size: (i32, i32)) {
        if self
            .settled_viewport_size
            .is_none_or(|settled| settled == viewport_size)
        {
            return;
        }
        // OPTIMIZATION: Few documents have a box with a vertical writing mode, without which no flow is orthogonal to
        //               another.
        if !self.may_have_vertical_writing_modes {
            return;
        }
        let frame_of = |node: NodeSlotId| {
            self.style_view(node)
                .map(|style| super::geometry::Frame::of(style.writing_mode()))
        };
        let mut has_vertical_writing_modes = false;
        let orthogonal_flows: Vec<NodeSlotId> = (0..self.slot_metadata.len() as u32)
            .filter_map(|index| self.live_slot_at(index))
            .filter(|&node| {
                let Some(own) = frame_of(node) else {
                    return false;
                };
                has_vertical_writing_modes |= own.is_transposed();
                let data = self.data(node);
                let parent = data.parent.get();
                super::node_facts::kind_is_box(data.kind.get())
                    && !parent.is_invalid()
                    && frame_of(parent).is_some_and(|around| own.is_orthogonal_to(around))
            })
            .collect();
        self.may_have_vertical_writing_modes = has_vertical_writing_modes;
        for node in orthogonal_flows {
            self.set_needs_layout_update(node, true);
        }
    }

    pub(crate) fn layout_tree_update_marks_need_build(&self) -> bool {
        self.layout_tree_update_marks().need_build()
    }

    pub(crate) fn set_pending_rebuilt_subtree_roots(&mut self, roots: Vec<NodeSlotId>) {
        self.tree_was_built_ahead_of_layout = true;
        self.pending_rebuilt_subtree_roots = roots;
    }

    pub(crate) fn take_pending_rebuilt_subtree_roots(&mut self) -> Vec<NodeSlotId> {
        std::mem::take(&mut self.pending_rebuilt_subtree_roots)
    }

    pub(crate) fn clear_pending_rebuilt_subtree_roots(&mut self) {
        self.pending_rebuilt_subtree_roots.clear();
    }

    pub(crate) fn needs_full_layout_tree_update(&self) -> bool {
        self.needs_full_layout_tree_update
    }

    pub(crate) fn set_needs_full_layout_tree_update(&mut self, value: bool) {
        self.needs_full_layout_tree_update = value;
    }

    /// Whether the layout tree builds and layouts of the document split their work for the style layout threads however
    /// little of it there is, as `internals.forceParallelLayout()` asks, so that tests of a few dozen elements reach
    /// every parallel path.
    pub(crate) fn forces_parallel_layout(&self) -> bool {
        self.forces_parallel_layout
    }

    pub(crate) fn force_parallel_layout(&mut self) {
        self.forces_parallel_layout = true;
    }

    /// Whether the layouts of the document check each clean box whose stored layout they would reuse against laying it
    /// out and placing it again, as debug builds always do and `internals.verifyReusedLayouts()` asks.
    pub(crate) fn verifies_reused_layouts(&self) -> bool {
        self.verifies_reused_layouts
    }

    pub(crate) fn verify_reused_layouts(&mut self) {
        self.verifies_reused_layouts = true;
    }

    fn style_engine(&self) -> crate::css::style::StyleEngineHandle {
        let style_engine = self.style_engine.0;
        assert!(!style_engine.is_null(), "layout node arena has no style engine");
        style_engine
    }

    /// Reads the style mirror. As with `with_style_engine`, no host callback runs while the borrow
    /// is active.
    /// Replace what one tree scope registers. C++ rebuilds a scope's counter styles whole, so the
    /// publication does too.
    pub(crate) fn publish_counter_styles(
        &mut self,
        tree_scope: u32,
        scope: crate::css::counter_representation::CounterStyleScope,
    ) {
        self.counter_styles.publish_scope(tree_scope, scope);
    }

    pub(crate) fn generated_content(&self) -> &super::generated_content::GeneratedContent {
        &self.style_node_tables.generated_content
    }

    /// Records what the content of `owner`, whose box a build just made, resolved to, see
    /// [`super::generated_content::GeneratedContent::note_content`].
    pub(crate) fn note_generated_content(
        &mut self,
        owner: super::counters::CounterOwner,
        record: super::generated_content::ContentRecord,
    ) {
        self.style_node_tables.generated_content.note_content(owner, record);
    }

    /// Lends the counters sets and the generated content out of the arena to `resolve`, which reads the rest of the
    /// arena beside them: resolving counters and generated content writes the two tables while it reads styles the
    /// arena holds.
    /// Whether no element or pseudo-element has a counter, which resolving the counters of one that changes none keeps.
    pub(crate) fn has_no_counters(&self) -> bool {
        self.style_node_tables.counters_sets.is_empty()
    }

    /// The counters sets the builds before resolved, which a build reads for the owners it keeps.
    pub(crate) fn counters_sets(&self) -> &super::counters::CountersSets {
        &self.style_node_tables.counters_sets
    }

    /// Stores the counters sets a build resolved.
    pub(crate) fn store_resolved_counters(&mut self, resolved: &super::tree_plan::counter_walk::ResolvedCounters) {
        let sets = &mut self.style_node_tables.counters_sets;
        if resolved.forgets_every_set {
            sets.forget_every_set();
        }
        for (owner, set) in &resolved.sets {
            sets.store_resolved(*owner, set.clone());
        }
    }

    pub(crate) fn with_counter_tables_lent<T>(&mut self, resolve: impl FnOnce(&Self, &mut CounterTables) -> T) -> T {
        let mut tables = CounterTables {
            counters_sets: std::mem::take(&mut self.style_node_tables.counters_sets),
            generated_content: std::mem::take(&mut self.style_node_tables.generated_content),
        };
        let answer = resolve(self, &mut tables);
        self.style_node_tables.counters_sets = tables.counters_sets;
        self.style_node_tables.generated_content = tables.generated_content;
        answer
    }

    pub(crate) fn svg_attribute_facts(&self, id: NodeSlotId) -> &super::svg_formatting_context::SvgAttributeFacts {
        match self.node_style_node(id) {
            Some(style_node) => self.style_node_svg_attribute_facts(style_node),
            None => &super::svg_formatting_context::DEFAULT_SVG_ATTRIBUTE_FACTS,
        }
    }

    /// The parsed SVG attributes an element published, named by its style node. An element
    /// the document never published for, anything that is not an SVG element, answers with the
    /// default facts.
    pub(crate) fn style_node_svg_attribute_facts(
        &self,
        style_node: StyleNodeID,
    ) -> &super::svg_formatting_context::SvgAttributeFacts {
        self.style_node_tables
            .svg_attribute_facts
            .get(&style_node)
            .unwrap_or(&super::svg_formatting_context::DEFAULT_SVG_ATTRIBUTE_FACTS)
    }

    /// The parsed MathML attributes of the element a row is built for. A row built for no MathML element answers
    /// with the default facts, in which every attribute is absent.
    pub(crate) fn math_attribute_facts(&self, id: NodeSlotId) -> super::math_formatting_context::MathAttributeFacts {
        self.dom_node_style_node(id)
            .and_then(|style_node| self.style_node_tables.math_attribute_facts.get(&style_node).copied())
            .unwrap_or_default()
    }

    pub(crate) fn set_style_node_math_attribute_facts(
        &mut self,
        style_node: StyleNodeID,
        facts: super::math_formatting_context::MathAttributeFacts,
    ) {
        self.style_node_tables.math_attribute_facts.insert(style_node, facts);
    }

    /// The `points` list a <polyline> or <polygon> parsed, shared rather than borrowed: a
    /// publication can replace it while a reader still uses it.
    pub(crate) fn svg_points(
        &self,
        id: NodeSlotId,
    ) -> Option<std::sync::Arc<[super::svg_formatting_context::FfiFloatPoint]>> {
        self.style_node_svg_points(self.node_style_node(id)?)
    }

    pub(crate) fn style_node_svg_points(
        &self,
        style_node: StyleNodeID,
    ) -> Option<std::sync::Arc<[super::svg_formatting_context::FfiFloatPoint]>> {
        self.style_node_tables.svg_points.get(&style_node).cloned()
    }

    pub(crate) fn svg_text_positions(
        &self,
        id: NodeSlotId,
    ) -> Option<std::sync::Arc<[super::svg_formatting_context::FfiSvgTextPosition]>> {
        self.style_node_tables
            .svg_text_positions
            .get(&self.node_style_node(id)?)
            .cloned()
    }

    /// The element an SVG reference resolves to, named by the atom its URL fragment interned to.
    /// The document is asked first and the shadow tree the referring element sits in second.
    pub(crate) fn element_by_svg_reference(&self, referrer: StyleNodeID, name: u32) -> Option<StyleNodeID> {
        let name = crate::css::style::index::StyleAtomID(name);
        if name.is_none() {
            return None;
        }
        self.with_style_store(|engine| {
            let scope = engine.element_tree_scope(referrer);
            engine
                .element_by_id(crate::css::style::tree::TreeScopeID::DOCUMENT, name)
                .or_else(|| {
                    (scope != crate::css::style::tree::TreeScopeID::DOCUMENT)
                        .then(|| engine.element_by_id(scope, name))
                        .flatten()
                })
        })
    }

    /// The published computed style of an element the style tree names, which a box's own style
    /// pointer cannot reach: a `<defs>` builds no box, so nothing under it has a row.
    ///
    /// The group pointers are copied out rather than borrowed, since the style store's borrow ends
    /// with the query while the record they address is retained for the pass.
    pub(crate) fn style_node_style(&self, style_node: StyleNodeID) -> Option<LayoutStyleRef> {
        self.with_style_store(|engine| {
            engine
                .element_published_style(style_node)
                .map(|style| LayoutStyleRef::of(style.record_groups()))
        })
    }

    pub(crate) fn set_style_node_svg_attribute_facts(
        &mut self,
        style_node: StyleNodeID,
        facts: super::svg_formatting_context::SvgAttributeFacts,
        points: &[super::svg_formatting_context::FfiFloatPoint],
        text_positions: &[super::svg_formatting_context::FfiSvgTextPosition],
    ) {
        let retained = Self::published_reference_atoms(&facts);
        let published = &mut self.style_node_tables.svg_attribute_facts;
        // NB: An element with no entry answers with the default facts.
        let replaced = if facts == super::svg_formatting_context::DEFAULT_SVG_ATTRIBUTE_FACTS {
            published.remove(&style_node)
        } else {
            published.insert(style_node, facts)
        };
        let replaced = replaced.map_or([0; PUBLISHED_REFERENCE_ATOM_COUNT], |published| {
            Self::published_reference_atoms(&published)
        });
        self.retain_published_reference_atoms(retained, replaced);
        let published_points = &mut self.style_node_tables.svg_points;
        if points.is_empty() {
            published_points.remove(&style_node);
        } else {
            published_points.insert(style_node, points.into());
        }
        let published_positions = &mut self.style_node_tables.svg_text_positions;
        if text_positions.is_empty() {
            published_positions.remove(&style_node);
        } else {
            published_positions.insert(style_node, text_positions.into());
        }
    }

    /// Replace only the resource names a graphics element's style carries.
    pub(crate) fn set_style_node_svg_style_references(&mut self, style_node: StyleNodeID, references: [u32; 7]) {
        let published = &mut self.style_node_tables.svg_attribute_facts;
        if references == [0; 7] && !published.contains_key(&style_node) {
            return;
        }
        let facts = published.get_or_insert_with(style_node, Default::default);
        let replaced = Self::published_reference_atoms(facts);
        let mut style_references = *facts.style_references();
        [
            style_references.mask_reference_atom,
            style_references.clip_path_reference_atom,
            style_references.fill_reference_atom,
            style_references.stroke_reference_atom,
            style_references.marker_start_reference_atom,
            style_references.marker_mid_reference_atom,
            style_references.marker_end_reference_atom,
        ] = references;
        facts.set_style_references(style_references);
        let retained = Self::published_reference_atoms(facts);
        self.retain_published_reference_atoms(retained, replaced);
    }

    /// Replace the masks the mask layers of a CSS box with more than one mask layer name.
    pub(crate) fn set_style_node_css_box_mask_layer_references(
        &mut self,
        style_node: StyleNodeID,
        references: Box<[u32]>,
    ) {
        let published = &mut self.style_node_tables.css_box_mask_layer_references;
        let replaced = if references.iter().all(|&atom| atom == 0) {
            published.remove(&style_node)
        } else {
            published.insert(style_node, references.clone().into())
        };
        self.retain_published_reference_atom_list(&references, replaced.as_deref().unwrap_or_default());
    }

    /// The masks the mask layers of a CSS box with more than one mask layer name, one atom per layer, or none where the
    /// box has no such layers.
    pub(crate) fn style_node_css_box_mask_layer_references(&self, style_node: StyleNodeID) -> &[u32] {
        self.style_node_tables
            .css_box_mask_layer_references
            .get(&style_node)
            .map_or(&[], |references| references)
    }

    /// Replace only the clip paths the styles of an element's `::before` and `::after` name.
    pub(crate) fn set_style_node_pseudo_element_clip_path_references(
        &mut self,
        style_node: StyleNodeID,
        references: [u32; 2],
    ) {
        let published = &mut self.style_node_tables.svg_attribute_facts;
        if references == [0; 2] && !published.contains_key(&style_node) {
            return;
        }
        let facts = published.get_or_insert_with(style_node, Default::default);
        let replaced = Self::published_reference_atoms(facts);
        let mut style_references = *facts.style_references();
        [
            style_references.before_clip_path_reference_atom,
            style_references.after_clip_path_reference_atom,
        ] = references;
        facts.set_style_references(style_references);
        let retained = Self::published_reference_atoms(facts);
        self.retain_published_reference_atoms(retained, replaced);
    }

    /// The element the document's id index holds for the atom `name`, which is what
    /// `Document::get_element_by_id` answers with. A reference that resolves in the document scope
    /// alone, an SVG `href` chain, asks for this rather than for `element_by_svg_reference`.
    pub(crate) fn element_by_document_id(&self, name: u32) -> Option<StyleNodeID> {
        let name = crate::css::style::index::StyleAtomID(name);
        if name.is_none() {
            return None;
        }
        self.with_style_store(|engine| engine.element_by_id(crate::css::style::tree::TreeScopeID::DOCUMENT, name))
    }

    /// Whether the element has an element child, which is what `childElementCount` counts.
    pub(crate) fn has_dom_element_children(&self, style_node: StyleNodeID) -> bool {
        style_node.element_index().is_some()
            && self.with_style_store(|engine| engine.first_element_child(style_node).is_some())
    }

    /// The names a publication holds a sweep retention on: the one an `href` names, the seven
    /// a graphics element's style names, and the two the styles of its `::before` and `::after` name.
    fn published_reference_atoms(
        facts: &super::svg_formatting_context::SvgAttributeFacts,
    ) -> [u32; PUBLISHED_REFERENCE_ATOM_COUNT] {
        let references = facts.style_references();
        [
            facts.reference_fragment_atom,
            references.mask_reference_atom,
            references.clip_path_reference_atom,
            references.fill_reference_atom,
            references.stroke_reference_atom,
            references.marker_start_reference_atom,
            references.marker_mid_reference_atom,
            references.marker_end_reference_atom,
            references.before_clip_path_reference_atom,
            references.after_clip_path_reference_atom,
        ]
    }

    /// Hand the retention a publication's SVG references hold from the names they used to carry to
    /// the names they carry now, so the style engine's atom sweep cannot reissue either number
    /// while a publication still reads it. The atom an id names is otherwise rooted only by the
    /// element answering to it, and a reference to an id that is in no document has no such
    /// element.
    fn retain_published_reference_atoms(
        &mut self,
        retained: [u32; PUBLISHED_REFERENCE_ATOM_COUNT],
        released: [u32; PUBLISHED_REFERENCE_ATOM_COUNT],
    ) {
        if retained == released {
            return;
        }
        // A document being torn down drops its style record host before the last publication is
        // cleared. The engine it named is going with it, so there is nothing left to retain for.
        if !self.has_style_engine() {
            return;
        }
        self.with_style_engine(|engine| {
            for atom in retained {
                engine.retain_published_atom(crate::css::style::index::StyleAtomID(atom));
            }
            for atom in released {
                engine.release_published_atom(crate::css::style::index::StyleAtomID(atom));
            }
        });
    }

    /// As [`Self::retain_published_reference_atoms`], for a list of atoms of any length.
    fn retain_published_reference_atom_list(&mut self, retained: &[u32], released: &[u32]) {
        if retained == released || !self.has_style_engine() {
            return;
        }
        self.with_style_engine(|engine| {
            for &atom in retained {
                engine.retain_published_atom(crate::css::style::index::StyleAtomID(atom));
            }
            for &atom in released {
                engine.release_published_atom(crate::css::style::index::StyleAtomID(atom));
            }
        });
    }

    pub(crate) fn with_counter_style_registry<T>(
        &self,
        callback: impl FnOnce(&crate::css::counter_representation::CounterStyleRegistry) -> T,
    ) -> T {
        callback(&self.counter_styles)
    }

    /// Reads the style engine's retained state, the part of the engine a shared arena reaches.
    pub(crate) fn with_style_store<T>(&self, query: impl FnOnce(&crate::css::style::RetainedState) -> T) -> T {
        // SAFETY: The engine outlives the arena's live nodes, and a mutable borrow of it needs the arena exclusively.
        query(unsafe { self.style_engine().get() })
    }

    /// The first child the style mirror's DOM child sequence holds for `style_node`, text nodes
    /// included. Only an element, a shadow root and the document own a sequence; a text node owns
    /// none. Nodes that can never have a box (a comment, a doctype, a processing instruction) hold
    /// no place in it.
    pub(crate) fn first_dom_child(&self, style_node: StyleNodeID) -> Option<StyleNodeID> {
        self.with_style_store(|engine| engine.first_dom_child(style_node))
    }

    /// Everything one step of the stale-subtree walk reads out of the style mirror, in one borrow.
    pub(crate) fn stale_walk_facts(&self, style_node: StyleNodeID) -> StaleWalkFacts {
        self.with_style_store(|engine| {
            let owns_children = style_node.text_index().is_none();
            StaleWalkFacts {
                rendered_in_top_layer: owns_children
                    && engine.element_adjustment_facts(style_node)
                        & crate::css::style::bridge::element_adjustment_fact::RENDERED_IN_TOP_LAYER
                        != 0,
                shadow_root: owns_children.then(|| engine.shadow_root_of(style_node)).flatten(),
                first_dom_child: owns_children.then(|| engine.first_dom_child(style_node)).flatten(),
                next_dom_sibling: engine.next_sibling_in_dom_order(style_node),
            }
        })
    }

    /// The shadow root the element `host` hosts, if any. The style mirror names a root the moment it
    /// is attached to a host in the document.
    pub(crate) fn shadow_root_of(&self, host: StyleNodeID) -> Option<StyleNodeID> {
        self.with_style_store(|engine| engine.shadow_root_of(host))
    }

    /// The node after `style_node` in its parent's DOM child sequence.
    pub(crate) fn next_dom_sibling(&self, style_node: StyleNodeID) -> Option<StyleNodeID> {
        self.with_style_store(|engine| engine.next_sibling_in_dom_order(style_node))
    }

    /// The element facts the style mirror holds for `style_node`, as
    /// `bridge::element_adjustment_fact` names them. A text node, an anonymous row and the document
    /// hold none, and answer zero.
    pub(crate) fn element_adjustment_facts(&self, style_node: Option<StyleNodeID>) -> u32 {
        style_node.map_or(0, |style_node| {
            self.with_style_store(|engine| engine.element_adjustment_facts(style_node))
        })
    }

    /// The box facts the element's published style record holds. A text node, an anonymous row and
    /// the document have no record and answer nothing.
    pub(crate) fn published_box_facts(&self, style_node: Option<StyleNodeID>) -> Option<PublishedBoxFacts> {
        let style_node = style_node?;
        self.with_style_store(|engine| engine.element_published_box_facts(style_node))
    }

    /// The record an element's box is built from, the one [`Self::stamp_published_style`] gives its
    /// row, with the box facts the record holds. A text node, an anonymous row and the document have
    /// no record and answer nothing.
    pub(crate) fn element_box_style_record(&self, style_node: Option<StyleNodeID>) -> Option<(u64, PublishedBoxFacts)> {
        let style_node = style_node?;
        self.with_style_store(|engine| {
            let record = engine.element_published_style_record(style_node)?;
            Some((record, engine.style_record_box_facts(record)?))
        })
    }

    /// Whether the element's published style record holds a `::first-letter`. A text node, an
    /// anonymous row that names no element and the document have no record and answer no.
    pub(crate) fn has_published_first_letter_style(&self, style_node: Option<StyleNodeID>) -> bool {
        style_node.is_some_and(|style_node| {
            self.with_style_store(|engine| engine.has_published_first_letter_style(style_node))
        })
    }

    /// What the element a row is built for gives the natural size of its replaced content, as the
    /// style mirror publishes it, and nothing for an anonymous row, which stands for no element. A
    /// row that outlived its element has no answer.
    pub(crate) fn replaced_content_input(&self, id: NodeSlotId) -> Option<crate::css::style::ReplacedContentInput> {
        if super::node_facts::has_flag(self.data(id), NodeFlag::Anonymous) {
            return Some(crate::css::style::ReplacedContentInput::None);
        }
        let style_node = self.node_style_node(id)?;
        Some(self.with_style_store(|engine| engine.element_replaced_content_input(style_node)))
    }

    /// The node above `style_node` that DOM code calls its flat-tree parent: the slot it is
    /// assigned to, else its parent, where a shadow root stands for its host. The document is not
    /// in the element relations, so the document element has none.
    pub(crate) fn flat_tree_parent(&self, style_node: StyleNodeID) -> Option<StyleNodeID> {
        self.with_style_store(|engine| {
            if let Some(slot) = engine.assigned_slot_of(style_node) {
                return Some(slot);
            }
            engine.parent_element_or_host(style_node)
        })
    }

    /// What the element above the text node in the flat tree publishes, in one borrow.
    pub(crate) fn text_style_parent_facts(&self, style_node: Option<StyleNodeID>) -> TextStyleParentFacts {
        style_node.map_or_else(TextStyleParentFacts::default, |style_node| {
            self.with_style_store(|engine| engine.text_style_parent_facts(style_node, engine.text_parent(style_node)))
        })
    }

    /// How many nodes the style mirror holds assigned to the slot `style_node` names. Anything that
    /// is not a slot with assigned nodes answers zero.
    pub(crate) fn assigned_node_count(&self, style_node: Option<StyleNodeID>) -> usize {
        style_node.map_or(0, |style_node| {
            self.with_style_store(|engine| engine.assigned_node_count(style_node))
        })
    }

    /// The node assigned to the slot `style_node` names at `index`, in flat-tree order.
    pub(crate) fn assigned_node_at(&self, style_node: StyleNodeID, index: usize) -> StyleNodeID {
        self.with_style_store(|engine| engine.assigned_node(style_node, index))
    }

    /// The document's top layer member at `index`, in the order the members were added, or nothing
    /// past the last one.
    pub(crate) fn top_layer_element(&self, index: usize) -> Option<StyleNodeID> {
        self.with_style_store(|engine| engine.top_layer_element(index))
    }

    /// Whether a style engine hosts this arena's records; a layout test's arena has none.
    pub(crate) fn has_style_engine(&self) -> bool {
        !self.style_engine.0.is_null()
    }

    // The engine outlives the arena's live nodes. No host callback runs while this
    // native style-store borrow is active; the host hears of style changes after publication.
    pub(crate) fn with_style_engine<T>(&mut self, callback: impl FnOnce(&mut StyleEngine) -> T) -> T {
        unsafe { callback(self.style_engine().get_mut()) }
    }

    pub(crate) fn derive_anonymous_style_record(
        &mut self,
        parent: u64,
        kind: AnonymousStyleKind,
        overrides: AnonymousStyleOverrides,
    ) -> DerivedStyleRecord {
        self.with_style_engine(|engine| LayoutStyle::anonymous(engine, parent, kind, overrides).intern(engine))
    }

    pub(crate) fn derive_first_letter_style_record(
        &mut self,
        originating: StyleNodeID,
        text: StyleNodeID,
    ) -> Option<DerivedStyleRecord> {
        self.with_style_engine(|engine| {
            let record = engine.first_letter_record_inheriting_from_text_parent(originating, text)?;
            Some(DerivedStyleRecord::pin(engine, record))
        })
    }

    pub(crate) fn note_first_letter_parent_style(
        &mut self,
        slot: NodeSlotId,
        originating: StyleNodeID,
        text: StyleNodeID,
    ) {
        let parent_style =
            self.with_style_store(|engine| engine.first_letter_inheritance_parent_style(originating, text));
        let Some(parent_style) = parent_style else {
            self.first_letter_parent_styles.remove(&slot);
            return;
        };
        self.first_letter_parent_styles.insert(slot, parent_style);
        self.line_and_letter_styles_derived
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn refresh_first_letter_styles(&mut self, host_calls: HostCalls<'_>) {
        let noted: smallvec::SmallVec<[(NodeSlotId, (u64, u64)); 4]> = self
            .first_letter_parent_styles
            .iter()
            .map(|(&slot, &parent_style)| (slot, parent_style))
            .collect();
        for (slot, noted_parent_style) in noted {
            if !self.slot_is_live(slot) {
                self.first_letter_parent_styles.remove(&slot);
                continue;
            }
            let parent_style = self
                .node_style_node(slot)
                .zip(self.node_style_node(self.data(slot).first_child.get()))
                .and_then(|(originating, text)| {
                    self.with_style_store(|engine| engine.first_letter_inheritance_parent_style(originating, text))
                });
            if parent_style != Some(noted_parent_style) {
                self.reinherit_first_letter_box(host_calls, slot);
            }
        }
    }

    fn reinherit_first_letter_box(&mut self, host_calls: HostCalls<'_>, slot: NodeSlotId) {
        let data = self.data(slot);
        if data.generated_for.get() != GENERATED_FOR_FIRST_LETTER
            || !super::node_facts::has_flag(data, NodeFlag::IsPseudoElementPrincipalBox)
        {
            return;
        }
        let Some(originating) = self.node_style_node(slot) else {
            return;
        };
        let Some(text) = self.node_style_node(data.first_child.get()) else {
            return;
        };
        if self.is_floated_letter_on_first_line(slot) {
            // NB: Refreshing the styles of first lines, which follows, styles this box.
            self.note_first_letter_parent_style(slot, originating, text);
            return;
        }
        let derived = self.derive_first_letter_style_record(originating, text);
        self.note_first_letter_parent_style(slot, originating, text);
        if let Some(derived) = derived {
            self.apply_first_letter_style_record(host_calls, slot, originating, derived);
        }
    }

    /// Has the box `slot` of a `::first-letter` that no longer inherits from a first line inherit from its parent.
    pub(super) fn reinherit_first_letter_box_from_parent(&mut self, host_calls: HostCalls<'_>, slot: NodeSlotId) {
        self.reinherit_first_letter_box(host_calls, slot);
        if self.first_letter_parent_styles.contains_key(&slot) {
            return;
        }
        // NB: The parent is the originating element, for which the style engine holds the record.
        let Some(originating) = self.node_style_node(slot) else {
            return;
        };
        let derived = self.with_style_engine(|engine| {
            let record =
                engine.pseudo_published_style_record(originating, pseudo_kind_of(GENERATED_FOR_FIRST_LETTER))?;
            Some(DerivedStyleRecord::pin(engine, record))
        });
        if let Some(derived) = derived {
            self.apply_first_letter_style_record(host_calls, slot, originating, derived);
        }
    }

    /// Has the box `slot` of the `::first-letter` of `originating` hold `derived`, or be built again where that style
    /// generates another kind of box.
    pub(super) fn apply_first_letter_style_record(
        &mut self,
        host_calls: HostCalls<'_>,
        slot: NodeSlotId,
        originating: StyleNodeID,
        derived: DerivedStyleRecord,
    ) {
        let kind = self.data(slot).kind.get();
        if derived.record == self.node_style_record(slot) {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(derived.record));
            return;
        }
        let derived_kind = self
            .with_style_store(|engine| engine.published_record_view(derived.record).map(|view| view.display()))
            .and_then(super::tree_builder::node_kind_for_display);
        if derived_kind != Some(kind) {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(derived.record));
            self.mark_layout_tree_update(
                Some(originating),
                super::tree_update_marks::LayoutTreeUpdateMark::style_change(0),
            );
            return;
        }
        let shown_record = self
            .derived_styles_shown_before_host_installs
            .get(&slot)
            .map_or_else(|| self.node_style_record(slot), |shown| shown.record);
        let damage = self
            .with_style_engine(|engine| engine.element_record_damage(originating, true, shown_record, derived.record));
        if self.apply_reinherited_style_record(host_calls, slot, derived) {
            self.set_needs_layout_update(slot, true);
        }
        if self.owe_style_image_resources_once(slot) {
            host_calls.row_style_changed(slot, true);
        }
        if damage & crate::css::style::bridge::FfiStyleInvalidationField::LevelMask as u32 != 0 {
            host_calls.row_style_damaged(slot, damage);
        }
    }

    pub(crate) fn reinherit_anonymous_style_record(
        &mut self,
        record: u64,
        parent: u64,
        column_source: Option<u64>,
    ) -> DerivedStyleRecord {
        self.with_style_engine(|engine| engine.reinherited_anonymous_style_record(record, parent, column_source))
    }

    fn anonymous_box_column_source(&self, node: NodeSlotId) -> Option<NodeSlotId> {
        let parent = self.data(node).parent.get();
        if parent.is_invalid() {
            return None;
        }
        if super::node_facts::has_ancestor_fact(self.data(node), AncestorFact::IsAnonymousButtonContentBox) {
            let button = self.data(parent).parent.get();
            return (!button.is_invalid()
                && !super::node_facts::has_flag(self.data(button), NodeFlag::IsHtmlInputElement))
            .then_some(button);
        }
        let is_fieldset_content_wrapper = self.data(parent).kind.get() == NodeKind::FieldSetBox
            && super::node_facts::node_is_fieldset_content_wrapper(
                self.data(node),
                super::node_facts::node_style_view(self.data(node)),
            );
        is_fieldset_content_wrapper.then_some(parent)
    }

    pub(crate) fn update_layout_style(
        &mut self,
        host_calls: HostCalls<'_>,
        node: NodeSlotId,
        update: impl FnOnce(&mut LayoutStyle, &crate::css::computed_values::DefaultGroups),
    ) {
        let record = self.node_style_record(node);
        let derived = self.with_style_engine(|engine| {
            let mut style = LayoutStyle::from_record(engine, record);
            update(&mut style, engine.default_groups());
            if style.is_unchanged() {
                return None;
            }
            Some(style.intern(engine))
        });
        if let Some(derived) = derived {
            self.set_node_flag(node, NodeFlag::FollowsPrincipalStyle, false);
            self.apply_reinherited_style_record(host_calls, node, derived);
        }
    }

    pub(crate) fn reset_table_box_style_used_by_wrapper(&mut self, host_calls: HostCalls<'_>, node: NodeSlotId) {
        self.update_layout_style(host_calls, node, LayoutStyle::reset_table_properties);
    }

    /// Gives `node` the display its box uses for the display it publishes, as building the box did: A replaced element
    /// in a table display is inline, e.g., and a `display: contents` pseudo-element is an inline box.
    fn rewrite_used_display(&mut self, host_calls: HostCalls<'_>, node: NodeSlotId) {
        let Some(display) = self.style_view(node).map(|payloads| payloads.display()) else {
            return;
        };
        let data = self.data(node);
        let used_display = super::tree_builder::used_display_of_node(data, display);
        if used_display != display {
            self.update_layout_style(host_calls, node, |style, _| style.set_display(used_display));
        }
    }

    pub(crate) fn reinherit_anonymous_descendants(&mut self, host_calls: HostCalls<'_>, node: NodeSlotId) {
        self.reinherit_own_derived_style_and_anonymous_descendants(host_calls, node);
        self.decide_relayout_against_derived_style_shown_before_host_install(node);
    }

    pub(crate) fn table_wrapper_of(&self, node: NodeSlotId) -> Option<NodeSlotId> {
        let parent = self.data(node).parent.get();
        (!parent.is_invalid()
            && self.data(parent).kind.get() == NodeKind::TableWrapper
            && self
                .style_view(node)
                .is_some_and(|payloads| payloads.display().is_table_inside()))
        .then_some(parent)
    }

    /// The table box in `wrapper`, where that is the wrapper of a table that no element generated.
    fn anonymous_table_box_of_wrapper(&self, wrapper: NodeSlotId) -> Option<NodeSlotId> {
        if self.data(wrapper).kind.get() != NodeKind::TableWrapper {
            return None;
        }
        let mut child = self.data(wrapper).first_child.get();
        while !child.is_invalid() {
            let data = self.data(child);
            if self.table_wrapper_of(child).is_some() {
                let flags = data.flags.get();
                let is_anonymous = flags & NodeFlag::Anonymous as u32 != 0
                    && flags & NodeFlag::IsPseudoElementPrincipalBox as u32 == 0;
                return is_anonymous.then_some(child);
            }
            child = data.next_sibling.get();
        }
        None
    }

    fn reinherit_own_derived_style_and_anonymous_descendants(&mut self, host_calls: HostCalls<'_>, node: NodeSlotId) {
        if self.node_style_record(node) == 0 {
            return;
        }
        self.reinherit_first_letter_box(host_calls, node);
        self.rewrite_used_display(host_calls, node);
        if let Some(parent) = self.table_wrapper_of(node) {
            let derived = self.derive_anonymous_style_record(
                self.node_style_record(node),
                AnonymousStyleKind::TableWrapper,
                AnonymousStyleOverrides::default(),
            );
            self.apply_reinherited_style_record(host_calls, parent, derived);
            self.reset_table_box_style_used_by_wrapper(host_calls, node);
        }
        self.reinherit_anonymous_children(host_calls, node, self.node_style_record(node));
    }

    fn reinherit_anonymous_children(
        &mut self,
        host_calls: HostCalls<'_>,
        parent: NodeSlotId,
        parent_style_record: u64,
    ) {
        let mut child = self.data(parent).first_child.get();
        while !child.is_invalid() {
            let next_sibling = self.data(child).next_sibling.get();
            let data = self.data(child);
            let flags = data.flags.get();
            let is_anonymous_styled_child = flags & NodeFlag::Anonymous as u32 != 0
                && flags & NodeFlag::HasStyle as u32 != 0
                && data.kind.get() != NodeKind::TableWrapper;
            if is_anonymous_styled_child && flags & NodeFlag::IsPseudoElementPrincipalBox as u32 == 0 {
                // Generated content with no layout-derived overrides follows its principal
                // pseudo's complete record. Anonymous wrappers inherit only inherited groups. The marker of a
                // list-item pseudo is generated for that pseudo but carries its own ::marker record.
                let follows_principal = data.generated_for.get() != 0
                    && data.kind.get() != NodeKind::ListItemMarkerBox
                    && (!self.node_style_record_is_derived(child)
                        || flags & NodeFlag::FollowsPrincipalStyle as u32 != 0)
                    && self.data(parent).flags.get() & NodeFlag::IsPseudoElementPrincipalBox as u32 != 0
                    && self.data(parent).generated_for.get() == data.generated_for.get();
                if follows_principal {
                    let derived = self.with_style_engine(|engine| DerivedStyleRecord::pin(engine, parent_style_record));
                    self.apply_reinherited_style_record(host_calls, child, derived);
                    self.set_node_flag(child, NodeFlag::FollowsPrincipalStyle, true);
                    self.reinherit_anonymous_descendants(host_calls, child);
                    host_calls.row_style_changed(child, true);
                } else {
                    // A writing suggestion's box is derived from its parent again, so its text stays faded.
                    let derived = if self.is_writing_suggestion_box(child) {
                        self.derive_anonymous_style_record(
                            parent_style_record,
                            AnonymousStyleKind::WritingSuggestion,
                            AnonymousStyleOverrides::default(),
                        )
                    } else if let Some((style_record, style_kind)) = self.display_contents_text_style(child) {
                        self.derive_anonymous_style_record(style_record, style_kind, AnonymousStyleOverrides::default())
                    } else if self.text_wrapper_kind(child) == Some(super::tree_plan::TextWrapperKind::TextCombine) {
                        // NB: A composition is derived from its parent again, so it keeps the style it is laid out in.
                        self.derive_anonymous_style_record(
                            parent_style_record,
                            AnonymousStyleKind::TextCombine,
                            AnonymousStyleOverrides::default(),
                        )
                    } else {
                        let column_source = self
                            .anonymous_box_column_source(child)
                            .map(|source| self.node_style_record(source));
                        self.reinherit_anonymous_style_record(
                            self.node_style_record(child),
                            parent_style_record,
                            column_source,
                        )
                    };
                    self.apply_reinherited_style_record(host_calls, child, derived);
                    self.reinherit_anonymous_children(host_calls, child, derived.record);
                }
            } else if let Some(table) = self.anonymous_table_box_of_wrapper(child) {
                // NB: The wrapper of an anonymous table takes its style from the table, which inherits from the parent.
                let derived =
                    self.reinherit_anonymous_style_record(self.node_style_record(table), parent_style_record, None);
                self.apply_reinherited_style_record(host_calls, table, derived);
                self.reinherit_own_derived_style_and_anonymous_descendants(host_calls, table);
            } else {
                self.reinherit_first_letter_box(host_calls, child);
            }
            child = next_sibling;
        }
    }

    pub(crate) fn apply_reinherited_style_record(
        &mut self,
        host_calls: HostCalls<'_>,
        slot: NodeSlotId,
        derived: DerivedStyleRecord,
    ) -> bool {
        let previous_payloads = self.data(slot).style.get();
        let changes_layout_affecting_style = !self.holds_derived_style_shown_before_host_install(slot)
            && !self.style_move_keeps_layout_inputs(slot, previous_payloads, Some(derived.payloads));
        let cursor_images_changed = previous_payloads.is_some_and(|previous| {
            // SAFETY: The box still pins its style, and the derived record is pinned for it.
            let (old, new) = unsafe { (previous.view(), derived.payloads.view()) };
            old.inherited_ui().image_values_differ(new.inherited_ui())
        });
        self.replace_arena_pinned_style_record(slot, derived);
        if changes_layout_affecting_style {
            self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(slot);
        }
        let attach_resources = cursor_images_changed && self.owe_style_image_resources_once(slot);
        host_calls.row_style_changed(slot, attach_resources);
        changes_layout_affecting_style
    }

    pub(crate) fn continue_containing_block_search(
        &self,
        search: &mut super::abspos_inputs::ContainingBlockSearch,
        limit: NodeSlotId,
    ) {
        if !search.containing_block.is_invalid() {
            return;
        }
        let establishes_containing_block =
            super::node_facts::containing_block_establishment_flag(search.is_fixed_position);
        let looks_for_inline_containing_block = !search.is_fixed_position;
        let has_lifted_boxes = !self.inline_boxes_lifted_out_of.is_empty();
        let mut node = search.frontier;
        while node != limit {
            let ancestor = self.data(node).parent.get();
            if ancestor.is_invalid() {
                break;
            }
            if looks_for_inline_containing_block
                && has_lifted_boxes
                && search.inline_containing_block.is_invalid()
                && let Some(inline_box) = self.inline_box_lifted_out_of(node)
            {
                search.inline_containing_block = self.nearest_inline_containing_block_from(inline_box);
            }
            node = ancestor;
            let data = self.data(node);
            let kind = data.kind.get();
            if super::node_facts::kind_is_box(kind) {
                if super::node_facts::has_flag(data, establishes_containing_block)
                    || (!search.inline_containing_block.is_invalid()
                        && super::node_facts::node_forms_containing_block_for_children(
                            data,
                            super::node_facts::node_style_view(data),
                        ))
                {
                    search.containing_block = node;
                    break;
                }
            } else if looks_for_inline_containing_block
                && search.inline_containing_block.is_invalid()
                && kind == NodeKind::InlineNode
                && super::node_facts::has_flag(data, NodeFlag::EstablishesAbsolutePositionContainingBlock)
            {
                search.inline_containing_block = node;
            }
        }
        search.frontier = node;
        if search.containing_block.is_invalid() && search.is_fixed_position && self.data(node).parent.get().is_invalid()
        {
            search.containing_block = node;
        }
    }

    fn nearest_inline_containing_block_from(&self, inline_box: NodeSlotId) -> NodeSlotId {
        let mut inline_ancestor = inline_box;
        while !inline_ancestor.is_invalid() {
            let data = self.data(inline_ancestor);
            if data.kind.get() != NodeKind::InlineNode {
                break;
            }
            if super::node_facts::has_flag(data, NodeFlag::EstablishesAbsolutePositionContainingBlock) {
                return inline_ancestor;
            }
            inline_ancestor = data.parent.get();
        }
        NodeSlotId::INVALID
    }

    fn derive_containing_block_establishment_flags(&mut self, node: NodeSlotId) {
        let data = self.data(node);
        let previous_flags = data.flags.get();
        let (absolute, fixed) = crate::painting::style_queries::establishes_positioning_containing_blocks(self, node);
        let establishment_flags = NodeFlag::EstablishesAbsolutePositionContainingBlock as u32
            | NodeFlag::EstablishesFixedPositionContainingBlock as u32;
        let mut flags = previous_flags & !establishment_flags;
        if absolute {
            flags |= NodeFlag::EstablishesAbsolutePositionContainingBlock as u32;
        }
        if fixed {
            flags |= NodeFlag::EstablishesFixedPositionContainingBlock as u32;
        }
        if flags == previous_flags {
            return;
        }
        self.write_shape(node).set_flags(flags);

        let previous = previous_flags & establishment_flags;
        let current = flags & establishment_flags;
        let gained = current & !previous;
        let lost = previous & !current;
        let catches_escaping_boxes = gained != 0 && previous_flags & NodeFlag::AbsposDescendantEscapes as u32 != 0;
        let releases_contained_boxes = lost != 0 && {
            let state = self.slot_metadata[node.slot_index() as usize].state;
            (lost & NodeFlag::EstablishesAbsolutePositionContainingBlock as u32 != 0
                && state & slot_state::CONTAINS_ABSOLUTE != 0)
                || (lost & NodeFlag::EstablishesFixedPositionContainingBlock as u32 != 0
                    && state & slot_state::CONTAINS_FIXED != 0)
        };
        if !catches_escaping_boxes && !releases_contained_boxes {
            return;
        }
        self.set_needs_layout_update(node, true);
        if releases_contained_boxes {
            self.record_partial_relayout_escape();
        }
    }

    pub(crate) fn containing_block_by_walking_ancestors(&self, node: NodeSlotId) -> NodeSlotId {
        PaintRead::node_containing_block_if_live(self, node).unwrap_or(NodeSlotId::INVALID)
    }

    fn mark_nodes_escaped_by_out_of_flow_box(&mut self, node: NodeSlotId, containing_block: NodeSlotId) {
        if let Some(inline_box) = self.inline_box_lifted_out_of(node) {
            let mut inline_ancestor = inline_box;
            while !inline_ancestor.is_invalid() && self.data(inline_ancestor).kind.get() == NodeKind::InlineNode {
                self.set_node_flag(inline_ancestor, NodeFlag::AbsposDescendantEscapes, true);
                inline_ancestor = self.data(inline_ancestor).parent.get();
            }
        }
        let mut ancestor = self.data(node).parent.get();
        while !ancestor.is_invalid() && ancestor != containing_block {
            self.set_node_flag(ancestor, NodeFlag::AbsposDescendantEscapes, true);
            ancestor = self.data(ancestor).parent.get();
        }
    }

    fn mark_nodes_escaped_by_attached_out_of_flow_box(&mut self, node: NodeSlotId) {
        if !super::node_facts::kind_is_box(self.data(node).kind.get())
            || !self
                .node_style_if_live(node)
                .is_some_and(|style| style.is_absolutely_positioned())
        {
            return;
        }
        let containing_block = self.containing_block_by_walking_ancestors(node);
        self.mark_nodes_escaped_by_out_of_flow_box(node, containing_block);
    }

    pub(crate) fn forget_committed_out_of_flow_facts(&mut self, node: NodeSlotId) {
        self.set_node_flag(node, NodeFlag::AbsposDescendantEscapes, false);
        let index = node.slot_index();
        let mask = slot_state::CONTAINS_ABSOLUTE | slot_state::CONTAINS_FIXED;
        if self.slot_metadata[index as usize].state & mask != 0 {
            self.metadata_mut(index).state &= !mask;
        }
    }

    pub(crate) fn note_committed_out_of_flow_box(&mut self, node: NodeSlotId, inputs: &AbsposLayoutInputs) {
        let positioning = if crate::painting::style_queries::is_fixed_position(self, node) {
            slot_state::CONTAINS_FIXED
        } else {
            slot_state::CONTAINS_ABSOLUTE
        };
        // A saved layout input names a particular generation of the containing block.
        let mut note = |container: NodeSlotId, flag| {
            if self.slot_is_live(container) {
                self.metadata_mut(container.slot_index()).state |= flag;
            }
        };
        note(inputs.containing_block, positioning);
        note(inputs.inline_containing_block, slot_state::CONTAINS_ABSOLUTE);
        self.mark_nodes_escaped_by_out_of_flow_box(node, inputs.containing_block);
    }

    fn derive_containing_block_establishment_flags_of_children(&mut self, parent: NodeSlotId) {
        let mut cursor = Some(parent);
        while let Some(node) = cursor {
            let descend_into_children = node == parent || {
                self.derive_containing_block_establishment_flags(node);
                super::node_facts::has_flag(self.data(node), NodeFlag::Anonymous)
            };
            cursor = if descend_into_children {
                self.next_node_in_layout_subtree_in_pre_order(parent, node)
            } else {
                self.next_node_after_layout_subtree_in_pre_order(parent, node)
            };
        }
    }

    /// The style records the rows name.
    pub(crate) fn style_records(&self) -> &ForkVec<u64> {
        &self.style_records
    }

    /// Whether a row names a style record other than one the engine installed, as an animation overlay record, which a
    /// row of a removed element can still name, where no element is assigned it anymore.
    pub(crate) fn names_uninstalled_style_records(&self) -> bool {
        self.rows_naming_uninstalled_records != 0
    }

    pub(crate) fn refresh_style_flags(&mut self, slot: NodeSlotId) {
        let style = self.node_style_if_live(slot).expect("styled layout node");
        let has_anchor_names = !style.anchor().anchor_names.as_slice().is_empty();
        let has_preserve_3d_transform_style =
            style.transform().transform_style == crate::css::css_enums::transform_style::PRESERVE_3D;
        let had_preserve_3d_transform_style =
            super::node_facts::has_flag(self.data(slot), NodeFlag::HasPreserve3dTransformStyle);
        // https://drafts.csswg.org/css-anchor-position-1/#default-anchor
        let positioned_against_implicit_anchor = style.is_absolutely_positioned()
            && (style.anchor().position_anchor_type == 2
                || (style.anchor().position_anchor_type == 0 && !style.anchor().position_area.as_slice().is_empty()));
        self.set_node_flag(slot, NodeFlag::HasAnchorNames, has_anchor_names);
        let names_pseudo_element_anchors = has_anchor_names && self.data(slot).generated_for.get() != 0;
        if names_pseudo_element_anchors != self.pseudo_element_rows_with_anchor_names.contains(&slot) {
            if names_pseudo_element_anchors {
                self.pseudo_element_rows_with_anchor_names.insert(slot);
            } else {
                self.pseudo_element_rows_with_anchor_names.remove(&slot);
            }
        }
        if positioned_against_implicit_anchor != self.rows_positioned_against_implicit_anchor.contains(&slot) {
            if positioned_against_implicit_anchor {
                self.rows_positioned_against_implicit_anchor.insert(slot);
            } else {
                self.rows_positioned_against_implicit_anchor.remove(&slot);
            }
        }
        self.refresh_insets_use_anchor_functions_flag(slot);
        self.set_node_flag(slot, NodeFlag::HasAnimatedOpacityOrTransform, false);
        self.set_node_flag(
            slot,
            NodeFlag::HasPreserve3dTransformStyle,
            has_preserve_3d_transform_style,
        );
        self.refresh_containing_block_and_ancestor_flags(
            slot,
            had_preserve_3d_transform_style || has_preserve_3d_transform_style,
        );
    }

    fn refresh_containing_block_and_ancestor_flags(&mut self, slot: NodeSlotId, check_children: bool) {
        if !self.data(slot).parent.get().is_invalid() || self.data(slot).kind.get() == NodeKind::Viewport {
            self.derive_containing_block_establishment_flags(slot);
        }
        if check_children {
            self.derive_containing_block_establishment_flags_of_children(slot);
        }
        self.refresh_ancestor_facts_of_anonymous_children(slot);
        let mut first_styled_child = self.data(slot).first_child.get();
        while !first_styled_child.is_invalid()
            && super::node_facts::has_flag(self.data(first_styled_child), NodeFlag::Anonymous)
        {
            first_styled_child = self.data(first_styled_child).next_sibling.get();
        }
        if !first_styled_child.is_invalid()
            && self.ancestor_facts_from_parent(first_styled_child) != self.data(first_styled_child).ancestor_facts
        {
            let mut child = first_styled_child;
            while !child.is_invalid() {
                if self.derive_ancestor_facts_for_node(child) {
                    self.invalidate_fragments_of_self_and_ancestors_leaving_intrinsic_sizes_to_its_cause(child);
                }
                child = self.data(child).next_sibling.get();
            }
        }
    }

    pub(crate) fn enroll_text_node_for_content_sync(&mut self, node: NodeSlotId) {
        self.text_nodes_enrolled_for_content_sync.insert(node);
    }

    /// Stamps a row the build allocated for a DOM node, with the facts the style mirror publishes
    /// under the node's identity. The document names no identity of its own, and its row is
    /// recognized by its kind. The paint facts the row is built with are not published.
    pub(crate) fn stamp_dom_row(&mut self, slot: NodeSlotId, kind: NodeKind, style_node: Option<StyleNodeID>) {
        assert_eq!(
            self.data(slot).kind.get(),
            NodeKind::Unset,
            "stamped a row the build allocated onto a bound slot"
        );
        let construction_facts = style_node.map_or(0, |style_node| {
            self.with_style_store(|engine| engine.element_construction_facts(style_node))
        });
        // The builder also stamps SVG resource boxes here for planned subtrees.
        self.may_have_svg_resource_boxes |= super::node_facts::kind_is_svg_resource_box(kind);
        let mut data = self.write_shape(slot);
        data.set_kind(kind);
        data.set_flags(super::node_facts::construction_flags(kind, false, construction_facts));
        data.set_element_facts(super::node_facts::construction_element_facts(construction_facts));
        let math_layout_kind =
            super::math_formatting_context::MathLayoutKind::from_construction_facts(construction_facts);
        if math_layout_kind != super::math_formatting_context::MathLayoutKind::NotMathML {
            self.math_layout_facts
                .insert(slot, MathLayoutFacts::new(math_layout_kind));
        }
        if let Some(style_node) = style_node {
            self.stamp_dom_paint_facts(slot, style_node);
            // The name the document knows the row's node by. The mirror publishes one for an
            // element; a text node's row answers for nothing, as its identity reads zero.
            let unique_node_id = self.with_style_store(|engine| engine.element_unique_node_id(style_node));
            self.unique_node_ids_mut().publish(slot, unique_node_id);
            // The spans a table cell or column takes from its attributes, which table fixup reads
            // before the build is over.
            let spans = self.with_style_store(|engine| engine.element_table_spans(style_node));
            self.set_table_spans(slot, spans);
        }
        self.set_node_style_node(slot, style_node);
        if kind == NodeKind::FrameSetBox {
            self.restamp_frameset_layout(slot);
        }
        self.refresh_has_scroll_offset_flag(slot);
        self.enroll_node_for_replaced_content_facts_sync_if_eligible(slot);
        // A text row renders what the mirror publishes for its node, synced before layout.
        if kind == NodeKind::TextNode {
            self.enroll_text_node_for_content_sync(slot);
        }
    }

    /// Gives a row stamped for an element the style record the element published, the one
    /// [`Self::element_box_style_record`] names.
    pub(crate) fn stamp_published_style(&mut self, slot: NodeSlotId, record: u64) {
        let published = self.with_style_engine(|engine| DerivedStyleRecord::pin(engine, record));
        self.stamp_published_style_record(slot, published);
    }

    /// Gives a row being built the record its node published, pinned by the arena until the row
    /// takes another. The host reads the style of the row only once it needs it, so the record must
    /// outlive a publication that replaces it before then.
    fn stamp_published_style_record(&mut self, slot: NodeSlotId, published: DerivedStyleRecord) {
        if self.set_node_style(slot, published.record, Some(published.payloads)) {
            self.refresh_style_flags(slot);
        }
        self.style_record_pins[slot.slot_index() as usize] = ArenaStylePin::Published;
        // The row took a pin of its own.
        self.with_style_engine(|engine| engine.unpin_layout_style_record(published.record));
        self.enroll_node_for_svg_paint_resources_sync(slot);
    }

    /// Gives a row being built the paint facts the DOM published under `style_node`, the node the
    /// row is built for. The row is not committed yet, so this is a plain write rather than the
    /// change a live row's facts go through.
    pub(crate) fn stamp_dom_paint_facts(&mut self, slot: NodeSlotId, style_node: StyleNodeID) {
        let facts = self.with_style_store(|engine| engine.node_dom_paint_facts(style_node));
        self.write_shape(slot).set_dom_paint_facts(facts);
    }

    /// Whether the build about to run may build the viewport, which is what needs the document's
    /// style: there is no viewport row yet, the whole tree is to be rebuilt, or the document is.
    pub(crate) fn tree_build_may_create_viewport(&self, document_style_node: StyleNodeID) -> bool {
        self.bound_viewport_row().is_invalid()
            || self.needs_full_layout_tree_update()
            || self.needs_layout_tree_update(document_style_node)
    }

    /// Stamps a row the build allocated for a pseudo-element of `generator`, with the style record
    /// the element published for the pseudo-element. The row stands for no DOM node, so it is
    /// anonymous; it carries its generator and the pseudo-element it is generated for.
    pub(crate) fn stamp_pseudo_element_row(
        &mut self,
        slot: NodeSlotId,
        kind: NodeKind,
        generator: StyleNodeID,
        generated_for: u8,
    ) {
        let mut data = self.write_shape(slot);
        assert_eq!(
            data.kind.get(),
            NodeKind::Unset,
            "stamped a pseudo-element row onto a bound slot"
        );
        data.set_kind(kind);
        data.set_flags(super::node_facts::construction_flags(kind, true, 0));
        self.set_node_generated_for(slot, generated_for, Some(generator));
        let published = self.with_style_engine(|engine| {
            let record = engine
                .pseudo_published_style_record(generator, pseudo_kind_of(generated_for))
                .expect("a pseudo-element the build stamps a box for has published its style");
            DerivedStyleRecord::pin(engine, record)
        });
        self.stamp_published_style_record(slot, published);
    }

    /// Stamps a row the build allocated for a piece of generated text, which names no DOM node and
    /// carries no style of its own.
    pub(crate) fn stamp_generated_text_row(&mut self, slot: NodeSlotId, text: ak::Utf16String) {
        let mut data = self.write_shape(slot);
        assert_eq!(
            data.kind.get(),
            NodeKind::Unset,
            "stamped a generated text row onto a bound slot"
        );
        data.set_kind(NodeKind::GeneratedTextNode);
        data.set_flags(super::node_facts::construction_flags(
            NodeKind::GeneratedTextNode,
            true,
            0,
        ));
        self.set_generated_text(slot, text);
        self.enroll_text_node_for_content_sync(slot);
    }

    /// The pseudo-element of kind `generated_for` on `generator` gives up the box it holds, which
    /// is what a build does before it decides whether the pseudo-element gets one. The outgoing box
    /// keeps its style readable for as long as the host holds it.
    pub(crate) fn clear_pseudo_element_box(&mut self, generator: StyleNodeID, generated_for: u8) {
        let bound = self.bound_pseudo_element_row(generator, generated_for);
        if bound.is_invalid() {
            return;
        }
        self.keep_style_of_detached_row(bound);
        self.set_node_flag(bound, NodeFlag::IsPseudoElementPrincipalBox, false);
        self.unbind_row(bound);
        // The outgoing box no longer holds the offset the pseudo-element has scrolled to.
        self.refresh_has_scroll_offset_flag(bound);
    }

    /// Makes `slot` the box of the pseudo-element of kind `generated_for` on `generator`, which
    /// gave up the box it held before.
    pub(crate) fn stamp_pseudo_element_box(&mut self, slot: NodeSlotId, generator: StyleNodeID, generated_for: u8) {
        self.set_node_generated_for(slot, generated_for, Some(generator));
        debug_assert!(self.bound_pseudo_element_row(generator, generated_for).is_invalid());
        self.set_node_flag(slot, NodeFlag::IsPseudoElementPrincipalBox, true);
        self.bind_row(slot);
        // The box starts holding the offset the pseudo-element has scrolled to as it becomes its box.
        self.refresh_has_scroll_offset_flag(slot);
    }

    pub(crate) fn stamp_anonymous_box(&mut self, slot: NodeSlotId, kind: NodeKind, derived: DerivedStyleRecord) {
        let mut data = self.write_shape(slot);
        assert_eq!(
            data.kind.get(),
            NodeKind::Unset,
            "stamped an anonymous box onto a bound slot"
        );
        assert!(derived.record != 0);
        data.set_kind(kind);
        data.set_flags(super::node_facts::construction_flags(kind, true, 0));
        self.replace_style_record(slot.slot_index() as usize, derived.record);
        self.style_record_pins[slot.slot_index() as usize] = ArenaStylePin::Derived;
        let mut data = self.write_shape(slot);
        data.set_style(Some(derived.payloads));
        data.mark();
        self.note_row_style(slot);
        self.refresh_fieldset_scroll_flags(self.data(slot).parent.get(), slot);
        self.enroll_node_for_replaced_content_facts_sync_if_eligible(slot);
    }

    pub(crate) fn refresh_insets_use_anchor_functions_flag(&mut self, slot: NodeSlotId) {
        let insets_use_anchor_functions = self
            .style_view(slot)
            .is_some_and(|payloads| super::node_facts::style_insets_use_anchor_functions(payloads));
        self.set_node_flag(slot, NodeFlag::InsetsUseAnchorFunctions, insets_use_anchor_functions);
    }

    /// Queues what the host is to hear of the boxes `node` has now, once the change under way is over. No row list may
    /// be borrowed here. A pseudo-element's boxes stay unmirrored, since nothing on the DOM side reads them as a bit.
    fn notify_box_presence(&mut self, node: BoundNode) {
        if let Some(queued) = self.box_presence_queue() {
            queued.push(node);
        }
    }

    /// Where the change under way notes the nodes whose boxes it changes. The unit tests change boxes outside a change.
    fn box_presence_queue(&mut self) -> Option<&mut Vec<BoundNode>> {
        assert!(
            self.queued_box_presence.is_some() || cfg!(test),
            "boxes change only in a change that queues what the host hears of them"
        );
        self.queued_box_presence.as_mut()
    }

    /// What boxes `node` has, if the host mirrors them.
    fn box_presence_of(&self, node: BoundNode) -> Option<BoxPresence> {
        let (style_node, row) = match node {
            BoundNode::Identity(style_node) => (Some(style_node), self.bound_row(style_node)),
            BoundNode::Document => (None, self.bound_viewport_row()),
            BoundNode::PseudoElement(..) => return None,
        };
        let has_layout_box = !row.is_invalid();
        Some(BoxPresence {
            style_node,
            has_layout_box,
            has_committed_box: has_layout_box && self.paintable_rows().paintable_row_is_populated(row),
        })
    }

    /// Holds back what the host hears of the boxes nodes gain and lose until the tree build or
    /// layout write that starts now is over, as it cannot call the host.
    pub(crate) fn queue_box_presence(&mut self) {
        let previous = self.queued_box_presence.replace(Vec::new());
        assert!(previous.is_none(), "box presence is queued for one change at a time");
    }

    /// What the host is to hear of the boxes the nodes the finished change changed have now. A node it unbound and
    /// bound again is told once per change, each time with its final state.
    pub(crate) fn take_queued_box_presence(&mut self) -> Vec<BoxPresence> {
        let queued = self.queued_box_presence.take().expect("a change queued box presence");
        queued
            .into_iter()
            .filter_map(|node| self.box_presence_of(node))
            .collect()
    }

    /// Tells the host what boxes the node `row` can be bound to has now, after `row` gained or lost
    /// its committed box.
    pub(crate) fn notify_committed_box_changed(&mut self, row: NodeSlotId) {
        if let Some(node) = self.bound_node_of(row) {
            self.notify_box_presence(node);
        }
    }

    pub(crate) fn replace_arena_pinned_style_record(&mut self, slot: NodeSlotId, derived: DerivedStyleRecord) {
        let previously_pinned = std::mem::replace(
            &mut self.style_record_pins[slot.slot_index() as usize],
            ArenaStylePin::Derived,
        ) != ArenaStylePin::None;
        assert!(derived.record != 0);
        let previous_style_record = self.replace_style_record(slot.slot_index() as usize, derived.record);
        let mut shape = self.write_shape(slot);
        let previous_payloads = shape.style.get();
        shape.install_style_record(Some(derived.payloads));
        self.note_row_style(slot);
        self.refresh_style_flags(slot);
        self.invalidate_overflow_after_style_change(slot, previous_payloads);
        self.enroll_text_children_for_content_sync(slot);
        self.enroll_node_for_replaced_content_facts_sync_if_eligible(slot);
        self.enroll_node_for_svg_paint_resources_sync(slot);
        self.note_first_line_rules(slot);
        if previously_pinned {
            self.with_style_engine(|engine| engine.unpin_layout_style_record(previous_style_record));
        }
    }

    pub(crate) fn replaced_paint_facts(
        &self,
        id: NodeSlotId,
    ) -> Option<crate::painting::replaced_paint_facts::ReplacedPaintFacts> {
        self.replaced_paint_facts.get(&id).cloned()
    }

    pub(crate) fn layer_image_paint_facts(
        &self,
        id: NodeSlotId,
        list: crate::painting::host::FfiLayerImageList,
        computed_index: u32,
    ) -> Option<crate::painting::layer_image_paint_facts::LayerImagePaintFacts> {
        crate::painting::layer_image_paint_facts::layer_image_paint_facts_in(
            &self.layer_image_paint_facts,
            id,
            list,
            computed_index,
        )
    }

    pub(crate) fn set_layer_image_paint_facts(
        &mut self,
        id: NodeSlotId,
        entries: Vec<crate::painting::layer_image_paint_facts::LayerImagePaintFactsEntry>,
    ) -> bool {
        if !self.slot_is_live(id) {
            return false;
        }
        let table = &mut self.layer_image_paint_facts;
        let changed = if entries.is_empty() {
            table.contains_key(&id)
                && Arc::make_mut(table)
                    .remove(&id)
                    .is_some_and(|previous| !previous.is_empty())
        } else if table.get(&id) == Some(&entries) {
            false
        } else {
            Arc::make_mut(table).insert(id, entries);
            true
        };
        if changed {
            self.paint_fact_writes += 1;
            use crate::painting::record::change_ticks::RowPaintChange;
            self.note_paint_change_for_repaint(id, RowPaintChange::DRAWING);
        }
        changed
    }

    /// Writes `facts` onto the box `target` names, and every row sharing its DOM node, where the box paints facts of
    /// their kind. A box that owns the provider of its image shows that provider's image, which only facts naming the
    /// box by its row carry, and none before the host hands it the provider. A canvas whose context is an
    /// ImageBitmapRenderingContext paints the output bitmap of the context as its image.
    pub(crate) fn set_replaced_paint_facts(
        &mut self,
        target: super::tree_update_marks::MarkedBox,
        facts: crate::painting::replaced_paint_facts::ReplacedPaintFacts,
    ) {
        use super::tree_update_marks::MarkedBox;
        use crate::painting::replaced_paint_facts::ReplacedPaintFacts;
        let id = target.row(self);
        let Some(kind) = self.node_kind_if_live(id) else {
            return;
        };
        let shows = match facts {
            ReplacedPaintFacts::FormControl(_) => matches!(kind, NodeKind::CheckBox | NodeKind::RadioButton),
            ReplacedPaintFacts::Canvas(_) => kind == NodeKind::CanvasBox,
            ReplacedPaintFacts::NavigableContainer(_) => kind == NodeKind::NavigableContainerViewport,
            ReplacedPaintFacts::Image(_) if kind == NodeKind::CanvasBox => true,
            ReplacedPaintFacts::Image(_) => {
                matches!(kind, NodeKind::ImageBox | NodeKind::SVGImageBox)
                    && match self.owned_image_provider(id) {
                        None => true,
                        Some(OwnedImageProvider::HandedOver) => matches!(target, MarkedBox::Row(_)),
                        Some(OwnedImageProvider::Awaited) => false,
                    }
            }
            ReplacedPaintFacts::Video(_) => kind == NodeKind::VideoBox,
            ReplacedPaintFacts::FrameSet(_) => kind == NodeKind::FrameSetBox,
        };
        if !shows {
            return;
        }
        let paint_change = facts.paint_change_when_changed();
        let rows: Vec<NodeSlotId> = self.rows_sharing_dom_node_with(id).collect();
        for row in rows {
            if self.replaced_paint_facts.get(&row) == Some(&facts) {
                continue;
            }
            Arc::make_mut(&mut self.replaced_paint_facts).insert(row, facts.clone());
            self.paint_fact_writes += 1;
            if matches!(&facts, ReplacedPaintFacts::Image(image) if matches!(image.content, crate::painting::image_content::ImageContent::Captured(_)))
            {
                self.request_ink_overflow_recalculation(row);
            }
            self.note_paint_change_for_repaint(row, paint_change);
        }
    }

    /// How far the rows the host reads have been written since the arena was made: rows published
    /// at one version read as the arena does for as long as it stays that version. Every count it
    /// sums only grows, and a table a publication shares is copied by the write that changes it.
    pub(crate) fn rows_version(&self) -> RowsVersion {
        RowsVersion {
            writes: self.shape_writes.all()
                + self.text_slots.published.version()
                + self.bound_rows.version()
                + self.paintable_rows_version(),
            identity: self.rows_identity_version(),
            style: self.shape_writes.style(),
            population: self.paintable_population_version(),
            table_writes: self.paint_fact_writes + self.svg_paint_resources.writes() + self.image_map_areas().writes(),
            visual_context_tree: self
                .paint_state
                .visual_context
                .tree
                .as_ref()
                .map_or(0, |tree| tree.copy.number()),
        }
    }

    /// How far what each row is (see [`ShapeWrites::identity`]) and the row each node is bound to have been written
    /// since the arena was made. Installing a style leaves it as it is, so rows published before one still answer
    /// these as the arena does.
    pub(crate) fn rows_identity_version(&self) -> u64 {
        self.shape_writes.identity() + self.bound_rows.version()
    }

    /// The text rows, the replaced, layer image and SVG paint resource tables, and the image maps as they are now, for
    /// a recording to read. Each is shared until the arena next writes it.
    pub(crate) fn publish_paint_facts(&mut self) -> crate::painting::published_frame::PublishedPaintFacts {
        crate::painting::published_frame::PublishedPaintFacts {
            text: self.text_slots.published.publish(),
            replaced: self.replaced_paint_facts.clone(),
            layer_images: self.layer_image_paint_facts.clone(),
            svg_paint_resources: self.svg_paint_resources.publish(),
            image_maps: self.image_map_areas().snapshot(),
            first_line_styles: self.first_line_styles().clone(),
        }
    }

    pub(crate) fn node_has_dom_paint_fact(&self, id: NodeSlotId, fact: DomPaintFact) -> bool {
        self.data(id).dom_paint_facts.get() & fact as u8 != 0
    }

    pub(crate) fn set_node_dom_paint_facts(&mut self, id: NodeSlotId, facts: u8) -> bool {
        let mut any_changed = false;
        let mut cursor = Some(id);
        while let Some(row) = cursor {
            cursor = self.next_row_sharing_dom_node_with(id, row);
            let changed_facts = self.data(row).dom_paint_facts.get() ^ facts;
            if changed_facts == 0 {
                continue;
            }
            self.write_shape(row).set_dom_paint_facts(facts);
            any_changed = true;
            use crate::painting::record::change_ticks::RowPaintChange;
            self.note_paint_change_for_repaint(row, RowPaintChange::HIT_TESTING | RowPaintChange::SCROLL_METADATA);
            if changed_facts & DomPaintFact::CapturedInAViewTransition as u8 != 0 {
                let mut captured_with_row = vec![row];
                // The top layer is captured with the document element, so its boxes come and go with it. They are beside
                // it, or beside the anonymous wrapper it is in.
                if crate::painting::style_queries::is_document_element(self, row) {
                    let mut beside = row;
                    while let Some(parent) = self.node_parent_if_live(beside) {
                        if self.node_kind_if_live(parent) == Some(NodeKind::Viewport) {
                            captured_with_row.extend(PaintRead::children(self, parent).filter(|&child| child != row));
                            break;
                        }
                        beside = parent;
                    }
                }
                // NB: A captured element is a stacking context and a backdrop root, and flattens what is in it.
                self.note_visual_context_box_dirty(
                    row,
                    crate::painting::visual_context::dirty::VisualContextBoxDirtyKind::StyleStructuralChange,
                );
                // NB: Whether a recording leaves out a stacking context is part of its plan, as its paint order is.
                for captured in captured_with_row {
                    self.note_paint_change_for_repaint(
                        captured,
                        RowPaintChange::ORDER | RowPaintChange::EVERYTHING_IT_PAINTS,
                    );
                }
            }
        }
        any_changed
    }

    pub(crate) fn note_rows_share_dom_node(&mut self, bound_row: NodeSlotId, added_row: NodeSlotId) {
        assert!(
            self.node_is_dom_backed(added_row),
            "layout node arena shared rows of an anonymous node"
        );
        assert!(
            self.bound_node_of(added_row) == self.bound_node_of(bound_row),
            "layout node arena shared rows of different DOM nodes"
        );
        assert!(
            self.next_rows_built_for_same_node[added_row.slot_index() as usize].is_invalid(),
            "layout node arena shared a row that already shares a DOM node"
        );
        // The added row goes in behind the bound row's predecessor, at the end of the ring as seen from the bound row, so
        // adding a row does not change which row takes the binding over when the bound row is freed.
        let mut predecessor = bound_row;
        loop {
            let next = self.next_rows_built_for_same_node[predecessor.slot_index() as usize];
            if next.is_invalid() || next == bound_row {
                break;
            }
            predecessor = next;
        }
        self.next_rows_built_for_same_node[added_row.slot_index() as usize] = bound_row;
        self.next_rows_built_for_same_node[predecessor.slot_index() as usize] = added_row;
    }

    /// The rows built for the same DOM node as `id`, starting with `id`.
    pub(crate) fn rows_sharing_dom_node_with(&self, id: NodeSlotId) -> impl Iterator<Item = NodeSlotId> + '_ {
        let mut row = Some(id);
        std::iter::from_fn(move || {
            let current = row?;
            row = self.next_row_sharing_dom_node_with(id, current);
            Some(current)
        })
    }

    /// The row after `current` in the ring of rows built for the DOM node of `first`, or none once the ring comes
    /// back to `first`. A walk that writes each row it visits reads the next one with this before the write.
    pub(crate) fn next_row_sharing_dom_node_with(&self, first: NodeSlotId, current: NodeSlotId) -> Option<NodeSlotId> {
        let next = self.next_rows_built_for_same_node[current.slot_index() as usize];
        (!next.is_invalid() && next != first).then_some(next)
    }

    fn forget_row_sharing_dom_node(&mut self, id: NodeSlotId) {
        let successor = std::mem::replace(
            &mut self.next_rows_built_for_same_node[id.slot_index() as usize],
            NodeSlotId::INVALID,
        );
        if successor.is_invalid() {
            return;
        }
        // Close the ring behind the row that is leaving.
        let mut predecessor = successor;
        loop {
            let link = &mut self.next_rows_built_for_same_node[predecessor.slot_index() as usize];
            if *link == id {
                *link = if predecessor == successor {
                    NodeSlotId::INVALID
                } else {
                    successor
                };
                break;
            }
            predecessor = *link;
        }
        // The node stays bound to one of the rows that still share it.
        let Some(node) = self.bound_node_of(id) else {
            return;
        };
        if self.bound_node_of(successor) != Some(node) {
            return;
        }
        self.replace_bound_row(node, id, successor);
    }

    pub(crate) fn set_node_flag(&mut self, id: NodeSlotId, flag: NodeFlag, value: bool) {
        let previous = self.data(id).flags.get();
        let mut updated = previous;
        if value {
            updated |= flag as u32;
        } else {
            updated &= !(flag as u32);
        }
        if value && flag as u32 & LAYOUT_UPDATE_FLAGS != 0 && previous & LAYOUT_UPDATE_FLAGS == 0 {
            self.note_node_with_layout_update_flag(id);
        }
        // A shape writer would save the whole chunk for readers of a fork before
        // noticing that the flag already has this value.
        if updated == previous {
            return;
        }
        self.write_shape(id).set_flags(updated);
        // A box that becomes a flex or grid item can lay out to the fragment it committed before, but orders its
        // painting differently, so its committed geometry no longer lets its commit be skipped, nor that of the boxes
        // whose committed fragments hold it.
        if matches!(flag, NodeFlag::IsFlexItem | NodeFlag::IsGridItem) {
            self.paintable_rows.invalidate_committed_geometry(id.slot_index());
            self.invalidate_committed_geometry_of_ancestors(id);
        }
        // Retaining compositor-animated content decides whether a non-invertible transform
        // still records its stacking context.
        if flag == NodeFlag::HasAnimatedOpacityOrTransform {
            self.note_paint_change(id, RowPaintChange::ORDER);
        }
    }

    pub(crate) fn set_node_needs_compositor_animation_frame(
        &mut self,
        id: NodeSlotId,
        kind: super::node_data::CompositorAnimationFrameKind,
        value: bool,
    ) {
        let mut data = self.write_shape(id);
        let mut updated = data.compositor_animation_frame_kinds.get();
        if value {
            updated |= kind as u8;
        } else {
            updated &= !(kind as u8);
        }
        data.set_compositor_animation_frame_kinds(updated);
    }

    pub(crate) fn for_each_node_in_layout_subtree_in_pre_order(
        &self,
        root: NodeSlotId,
        mut callback: impl FnMut(NodeSlotId),
    ) {
        self.for_each_node_in_layout_subtree_in_pre_order_with_pruning(root, |node| {
            callback(node);
            true
        });
    }

    /// The node a pre-order walk of the layout subtree under `root` visits after `current`, read from the links as they
    /// are once `current` is visited, so that a walk with this cursor may write each node it visits.
    pub(crate) fn next_node_in_layout_subtree_in_pre_order(
        &self,
        root: NodeSlotId,
        current: NodeSlotId,
    ) -> Option<NodeSlotId> {
        let first_child = self
            .slot_is_live(current)
            .then(|| self.data(current).first_child.get())?;
        if !first_child.is_invalid() {
            return Some(first_child);
        }
        self.next_node_after_layout_subtree_in_pre_order(root, current)
    }

    /// The node a pre-order walk of the layout subtree under `root` visits after the subtree of `current`, for a walk
    /// that skips the children of `current`.
    pub(crate) fn next_node_after_layout_subtree_in_pre_order(
        &self,
        root: NodeSlotId,
        current: NodeSlotId,
    ) -> Option<NodeSlotId> {
        let valid = |link: NodeSlotId| (!link.is_invalid()).then_some(link);
        let mut current = current;
        let mut data = self.slot_is_live(current).then(|| self.data(current))?;
        while current != root {
            if let Some(next_sibling) = valid(data.next_sibling.get()) {
                return Some(next_sibling);
            }
            let Some(parent) = valid(data.parent.get()).filter(|&parent| self.slot_is_live(parent)) else {
                debug_assert!(false, "a node under the walked root has no parent");
                return None;
            };
            current = parent;
            data = self.data(parent);
        }
        None
    }

    fn has_layout_update_flag(&self, node: NodeSlotId) -> bool {
        self.node_data_if_live(node)
            .is_some_and(|data| data.flags.get() & LAYOUT_UPDATE_FLAGS != 0)
    }

    fn note_node_with_layout_update_flag(&mut self, node: NodeSlotId) {
        if self.nodes_with_layout_update_flags.len() == self.nodes_with_layout_update_flags.capacity() {
            // NB: Partial relayouts leave the nodes whose flags they clear in the list, so drop those before it grows.
            let mut nodes = std::mem::take(&mut self.nodes_with_layout_update_flags);
            nodes.retain(|&node| self.has_layout_update_flag(node));
            nodes.sort_unstable_by_key(|node| node.slot_index());
            nodes.dedup();
            nodes.reserve(nodes.len().max(16));
            self.nodes_with_layout_update_flags = nodes;
        }
        self.nodes_with_layout_update_flags.push(node);
    }

    pub(crate) fn reset_layout_update_flags_in_subtree(&mut self, root: NodeSlotId) {
        if self.data(root).kind.get() != NodeKind::Viewport {
            // NB: A partial-relayout batch commits each independent boundary separately.
            // Scanning the document's dirty list per boundary would make cleanup quadratic.
            let mut cursor = Some(root);
            while let Some(node) = cursor {
                let flags = self.data(node).flags.get();
                if flags & LAYOUT_UPDATE_FLAGS != 0 {
                    self.write_shape(node).set_flags(flags & !LAYOUT_UPDATE_FLAGS);
                }
                cursor = self.next_node_in_layout_subtree_in_pre_order(root, node);
            }
            return;
        }

        // NB: Dirty nodes share ancestor chains. Cache membership so a deeply nested
        // dirty chain is checked once, while detached dirty subtrees remain pending.
        let mut membership = HashMap::default();
        membership.insert(root, true);
        membership.insert(NodeSlotId::INVALID, false);
        let mut ancestors = Vec::new();
        let mut nodes = std::mem::take(&mut self.nodes_with_layout_update_flags);
        nodes.retain(|&node| {
            if !self.has_layout_update_flag(node) {
                return false;
            }
            let data = self.data(node);
            let flags = data.flags.get();
            let mut ancestor = if node == root { root } else { data.parent.get() };
            let is_in_subtree = loop {
                if let Some(&is_in_subtree) = membership.get(&ancestor) {
                    break is_in_subtree;
                }
                ancestors.push(ancestor);
                ancestor = self.data(ancestor).parent.get();
            };
            for ancestor in ancestors.drain(..) {
                membership.insert(ancestor, is_in_subtree);
            }
            if is_in_subtree {
                self.write_shape(node).set_flags(flags & !LAYOUT_UPDATE_FLAGS);
            }
            !is_in_subtree
        });
        self.nodes_with_layout_update_flags = nodes;
    }

    /// Returns whether the node's ancestor facts changed.
    fn derive_ancestor_facts_for_node(&mut self, node: NodeSlotId) -> bool {
        let facts = self.ancestor_facts_from_parent(node);
        std::mem::replace(self.unpublished_facts_mut(node).ancestor_facts, facts) != facts
    }

    fn ancestor_facts_from_parent(&self, node: NodeSlotId) -> u8 {
        let data = self.data(node);
        let parent = data.parent.get();
        if parent.is_invalid() {
            return 0;
        }
        let parent_data = self.data(parent);
        ancestor_facts_under_parent(
            data,
            parent_data,
            super::node_facts::node_style_view(parent_data),
            || self.math_layout_kind(parent),
        )
    }

    /// A style change reaches the anonymous boxes below the node without rebuilding them, and
    /// they take some of their ancestor facts from it.
    fn refresh_ancestor_facts_of_anonymous_children(&mut self, parent: NodeSlotId) {
        let mut child = self.data(parent).first_child.get();
        while !child.is_invalid() {
            if super::node_facts::has_flag(self.data(child), NodeFlag::Anonymous)
                && self.derive_ancestor_facts_for_node(child)
            {
                self.invalidate_fragments_of_self_and_ancestors_leaving_intrinsic_sizes_to_its_cause(child);
                self.refresh_ancestor_facts_of_anonymous_children(child);
            }
            child = self.data(child).next_sibling.get();
        }
    }

    /// As [`Self::derive_facts_of_attached_node`], skipping what the caller knows its node's style can't do: establish
    /// a containing block for positioned boxes, which a new row has not established before either, and be absolutely
    /// positioned while it brings no children.
    fn derive_facts_of_attached_node_with(
        &mut self,
        node: NodeSlotId,
        may_establish_positioning_containing_blocks: bool,
        may_be_absolutely_positioned: bool,
        children_are_attached: bool,
    ) {
        let kind = self.data(node).kind.get();
        if may_establish_positioning_containing_blocks
            || matches!(kind, NodeKind::Viewport | NodeKind::SVGForeignObjectBox)
            || self.data(node).flags.get()
                & (NodeFlag::EstablishesAbsolutePositionContainingBlock as u32
                    | NodeFlag::EstablishesFixedPositionContainingBlock as u32)
                != 0
        {
            self.derive_containing_block_establishment_flags(node);
        }
        // NB: The children of a row a planned build links before it attaches the row are attached after it, as if
        //     they came later.
        let brings_children = children_are_attached && !self.data(node).first_child.get().is_invalid();
        if self.derive_ancestor_facts_for_node(node) && brings_children {
            self.refresh_ancestor_facts_of_anonymous_children(node);
        }
        if may_be_absolutely_positioned || brings_children {
            self.mark_nodes_escaped_by_out_of_flow_boxes_attached_with(node);
        }
        self.derive_flex_or_grid_item_flags_with(node, may_be_absolutely_positioned);
        let parent = self.data(node).parent.get();
        if super::node_facts::has_flag(self.data(parent), NodeFlag::Anonymous) {
            self.derive_flex_or_grid_item_flags(parent);
        }
    }

    fn mark_nodes_escaped_by_out_of_flow_boxes_attached_with(&mut self, root: NodeSlotId) {
        self.mark_nodes_escaped_by_attached_out_of_flow_box(root);
        let mut boxes_with_escaping_descendants: smallvec::SmallVec<[NodeSlotId; 8]> = smallvec::smallvec![root];
        while let Some(node) = boxes_with_escaping_descendants.pop() {
            let mut child = self.data(node).first_child.get();
            while !child.is_invalid() {
                self.mark_nodes_escaped_by_attached_out_of_flow_box(child);
                if super::node_facts::has_flag(self.data(child), NodeFlag::AbsposDescendantEscapes) {
                    boxes_with_escaping_descendants.push(child);
                }
                child = self.data(child).next_sibling.get();
            }
        }
    }

    /// Marks `node` as a flex or grid item exactly when its parent lays it out as one, as its parent's run would: an
    /// in-flow box that is not an anonymous run of collapsible whitespace.
    pub(crate) fn derive_flex_or_grid_item_flags(&mut self, node: NodeSlotId) {
        self.derive_flex_or_grid_item_flags_with(node, true);
    }

    /// As [`Self::derive_flex_or_grid_item_flags`], for a node the caller may know not to be absolutely positioned.
    fn derive_flex_or_grid_item_flags_with(&mut self, node: NodeSlotId, may_be_absolutely_positioned: bool) {
        let data = self.data(node);
        let parent = data.parent.get();
        if parent.is_invalid() {
            return;
        }
        let parent_data = self.data(parent);
        let item_flag = flex_or_grid_item_flag(
            data,
            super::node_facts::node_style_view(data),
            parent_data,
            super::node_facts::node_style_view(parent_data),
            may_be_absolutely_positioned,
            || {
                let grandparent = parent_data.parent.get();
                (!grandparent.is_invalid())
                    .then(|| super::node_facts::node_style_view(self.data(grandparent)))
                    .flatten()
                    .map(|style| style.writing_mode())
            },
            || self.may_be_anonymous_run_of_collapsible_whitespace(node),
        );
        let Some(item_flag) = item_flag else {
            return;
        };
        for flag in [NodeFlag::IsFlexItem, NodeFlag::IsGridItem] {
            let is_item = item_flag == Some(flag);
            if super::node_facts::has_flag(self.data(node), flag) != is_item {
                self.set_node_flag(node, flag, is_item);
            }
        }
    }

    /// Whether `node` is an anonymous box holding only text that is ASCII whitespace, which flex and grid containers
    /// do not lay out as an item. A child whose text is not synced yet counts too: publishing its text marks its parent
    /// again.
    fn may_be_anonymous_run_of_collapsible_whitespace(&self, node: NodeSlotId) -> bool {
        let data = self.data(node);
        let valid = |child: NodeSlotId| (!child.is_invalid()).then_some(child);
        let children = std::iter::successors(valid(data.first_child.get()), |&child| {
            valid(self.data(child).next_sibling.get())
        })
        .map(|child| {
            let is_whitespace = self
                .text_content(child)
                .map(|content| content.untransformed_text_is_ascii_whitespace);
            (self.data(child).kind.get(), is_whitespace)
        });
        anonymous_box_may_be_run_of_collapsible_whitespace(data, children)
    }

    pub(crate) fn node_pre_order_label(&self, id: NodeSlotId) -> u64 {
        let _ = self.data(id);
        self.pre_order_labels[id.slot_index() as usize]
    }

    fn set_node_pre_order_label(&mut self, id: NodeSlotId, label: u64) {
        self.pre_order_labels[id.slot_index() as usize] = label;
    }

    pub(crate) fn count_nodes_in_layout_subtree(&self, root: NodeSlotId) -> u64 {
        let mut count = 0u64;
        self.for_each_node_in_layout_subtree_in_pre_order(root, |_| count += 1);
        count
    }

    fn last_descendant_in_pre_order(&self, node: NodeSlotId) -> NodeSlotId {
        let mut current = node;
        loop {
            let last_child = self.data(current).last_child.get();
            if last_child.is_invalid() {
                return current;
            }
            current = last_child;
        }
    }

    pub(crate) fn pre_order_label_of_subtree_successor(&self, node: NodeSlotId) -> u64 {
        let mut current = node;
        loop {
            let data = self.data(current);
            let (parent, next_sibling) = { (data.parent.get(), data.next_sibling.get()) };
            if !next_sibling.is_invalid() {
                return self.node_pre_order_label(next_sibling);
            }
            if parent.is_invalid() {
                return u64::MAX;
            }
            current = parent;
        }
    }

    fn assign_pre_order_labels_to_inserted_subtree(&mut self, parent: NodeSlotId, child: NodeSlotId) {
        let child_data = self.data(child);
        let (previous_sibling, next_sibling) = { (child_data.previous_sibling.get(), child_data.next_sibling.get()) };
        let lower = if previous_sibling.is_invalid() {
            self.node_pre_order_label(parent)
        } else {
            self.node_pre_order_label(self.last_descendant_in_pre_order(previous_sibling))
        };
        let upper = if next_sibling.is_invalid() {
            self.pre_order_label_of_subtree_successor(parent)
        } else {
            self.node_pre_order_label(next_sibling)
        };
        debug_assert!(lower < upper, "pre-order labels lost their strict order");
        let inserted_node_count = self.count_nodes_in_layout_subtree(child);
        let stride = ((upper - lower) / (inserted_node_count + 1)).min(MAXIMUM_PRE_ORDER_LABEL_STRIDE);
        if stride >= 2 {
            // Placement is biased toward the insertion direction, so a one-directional hot
            // spot consumes the gap linearly instead of halving it.
            let mut position_in_subtree = 0u64;
            let mut cursor = Some(child);
            while let Some(node) = cursor {
                position_in_subtree += 1;
                let label = if next_sibling.is_invalid() {
                    lower + stride * position_in_subtree
                } else {
                    upper - stride * (inserted_node_count + 1 - position_in_subtree)
                };
                self.set_node_pre_order_label(node, label);
                cursor = self.next_node_in_layout_subtree_in_pre_order(child, node);
            }
            debug_assert!(lower < self.node_pre_order_label(child));
            debug_assert!(self.node_pre_order_label(self.last_descendant_in_pre_order(child)) < upper);
            return;
        }
        let mut ancestor = parent;
        loop {
            let ancestor_parent = self.data(ancestor).parent.get();
            if ancestor_parent.is_invalid() {
                self.set_node_pre_order_label(ancestor, 0);
                let spread_succeeded = self.spread_pre_order_labels_evenly_over_descendants(ancestor, 0, u64::MAX);
                assert!(spread_succeeded, "pre-order label space exhausted");
                return;
            }
            let ancestor_lower = self.node_pre_order_label(ancestor);
            let ancestor_upper = self.pre_order_label_of_subtree_successor(ancestor);
            if self.spread_pre_order_labels_evenly_over_descendants(ancestor, ancestor_lower, ancestor_upper) {
                return;
            }
            ancestor = ancestor_parent;
        }
    }

    fn spread_pre_order_labels_evenly_over_descendants(
        &mut self,
        subtree_root: NodeSlotId,
        lower: u64,
        upper: u64,
    ) -> bool {
        let descendant_count = self.count_nodes_in_layout_subtree(subtree_root) - 1;
        self.spread_pre_order_labels_evenly_over_counted_descendants(subtree_root, descendant_count, lower, upper)
    }

    /// How the rows of a planned subtree of `descendant_count` rows below `root`, whose pre-order positions reach
    /// `extent`, are labeled in pre-order, if their labels fit between `root`'s and its successor's with the normal
    /// spacing [`Self::spread_pre_order_labels_evenly_over_counted_descendants`] gives them: a row at position `n` is
    /// labeled `lower + step * n`, for `(lower, step)`. Where they do not fit, a larger ancestor is labeled again once
    /// the rows are in the tree (see [`Self::finish_planned_subtree`]).
    pub(crate) fn planned_subtree_pre_order_labels(
        &self,
        root: NodeSlotId,
        descendant_count: u64,
        extent: u64,
    ) -> Option<(u64, u64)> {
        let lower = self.node_pre_order_label(root);
        let upper = self.pre_order_label_of_subtree_successor(root);
        if (upper - lower) / (descendant_count + 1) < MAXIMUM_PRE_ORDER_LABEL_STRIDE
            && !self.data(root).parent.get().is_invalid()
        {
            return None;
        }
        let step = (upper - lower) / (extent + 1);
        assert!(step >= 2, "pre-order label space exhausted");
        Some((lower, step))
    }

    /// As [`Self::spread_pre_order_labels_evenly_over_descendants`], for a root the caller knows to have at most
    /// `descendant_count` descendants.
    fn spread_pre_order_labels_evenly_over_counted_descendants(
        &mut self,
        subtree_root: NodeSlotId,
        descendant_count: u64,
        lower: u64,
        upper: u64,
    ) -> bool {
        debug_assert!(descendant_count >= self.count_nodes_in_layout_subtree(subtree_root) - 1);
        if descendant_count == 0 {
            return true;
        }
        let step = (upper - lower) / (descendant_count + 1);
        // NB: Merely restoring strict order can leave the subtree dense enough to need another
        //     relabel on the next insertion. Restore the normal insertion spacing, or try a larger
        //     ancestor. The root already uses all available label space, so it cannot expand further.
        if step < MAXIMUM_PRE_ORDER_LABEL_STRIDE && !self.data(subtree_root).parent.get().is_invalid() {
            return false;
        }
        assert!(step >= 2, "pre-order label space exhausted");
        let mut position_in_subtree = 0u64;
        let mut cursor = self.next_node_in_layout_subtree_in_pre_order(subtree_root, subtree_root);
        while let Some(node) = cursor {
            position_in_subtree += 1;
            self.set_node_pre_order_label(node, lower + step * position_in_subtree);
            cursor = self.next_node_in_layout_subtree_in_pre_order(subtree_root, node);
        }
        true
    }

    #[cfg(debug_assertions)]
    fn nodes_share_a_layout_tree_root(&self, node: NodeSlotId, other: NodeSlotId) -> bool {
        let root_of = |mut slot: NodeSlotId| loop {
            let parent = self.data(slot).parent.get();
            if parent.is_invalid() {
                return slot;
            }
            slot = parent;
        };
        root_of(node) == root_of(other)
    }

    pub(crate) fn is_before(&self, node: NodeSlotId, other: NodeSlotId) -> bool {
        assert!(
            self.slot_is_live(node) && self.slot_is_live(other),
            "layout node arena compared a stale or unused slot"
        );
        assert_ne!(node, other, "a layout node cannot precede itself");
        #[cfg(debug_assertions)]
        debug_assert!(
            self.nodes_share_a_layout_tree_root(node, other),
            "layout nodes belong to different trees"
        );
        self.pre_order_labels[node.slot_index() as usize] < self.pre_order_labels[other.slot_index() as usize]
    }

    /// Notes the position option the committed layout of the box `node` uses, or that it uses none.
    pub(crate) fn set_position_option_in_use(
        &mut self,
        node: NodeSlotId,
        choice: Option<super::abspos_inputs::PositionOptionChoice>,
    ) {
        let in_use = &mut self.position_options_in_use;
        match choice {
            Some(choice) => {
                in_use.insert(node, choice);
            }
            None if !in_use.is_empty() => {
                in_use.remove(&node);
            }
            None => {}
        }
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#last-successful-position-option
    pub(crate) fn last_successful_position_option(
        &self,
        node: NodeSlotId,
    ) -> Option<super::abspos_inputs::PositionOptionChoice> {
        let recorded = self
            .style_node_tables
            .last_successful_position_options
            .get(&self.bound_node_of(node)?)?;
        crate::css::computed_values::style_payloads_position_fallback_inputs_equal(
            ComputedValuesView::of(&recorded.style_when_recorded),
            self.style_view(node)?,
        )
        .then_some(recorded.choice)
    }

    /// Whether scrolling can change how a box is laid out: one with position options, or one with anchors that scroll.
    pub(crate) fn may_lay_out_boxes_by_scrolled_anchors(&self) -> bool {
        self.may_have_position_options() || !self.boxes_following_scrolled_anchors.is_empty()
    }

    /// Whether a box was laid out with position options, or has a last successful position option.
    pub(crate) fn may_have_position_options(&self) -> bool {
        !self.position_options_in_use.is_empty() || !self.style_node_tables.last_successful_position_options.is_empty()
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#record-the-last-successful-position-option
    /// Set the last successful position option of each box with position options to the one it is now using.
    pub(crate) fn record_last_successful_position_options(&mut self) {
        let mut in_use = std::mem::take(&mut self.position_options_in_use);
        in_use.retain(|&node, _| self.slot_is_live(node));
        let mut recorded = CowMap::default();
        for (&slot, &choice) in in_use.iter() {
            if let Some(node) = self.bound_node_of(slot)
                && self.bound_row_of(node) == slot
                && let Some(style) = self.style_view(slot)
            {
                let style_when_recorded = style.record_groups().share();
                recorded.insert(
                    node,
                    LastSuccessfulPositionOption {
                        choice,
                        style_when_recorded,
                    },
                );
            }
        }
        self.style_node_tables.last_successful_position_options = recorded;
        self.position_options_in_use = in_use;
    }

    pub(crate) fn saved_abspos_layout_inputs(&self, node: NodeSlotId) -> Option<AbsposLayoutInputs> {
        assert!(
            self.slot_is_live(node),
            "layout node arena read absolute positioning inputs of a stale or unused slot"
        );
        self.paintable_rows
            .with_committed_fragment_link(node.slot_index(), node.generation(), |link| {
                link.and_then(|link| link.placement.abspos_layout_inputs().map(|inputs| **inputs))
            })
            .or_else(|| self.confined_abspos_layout_inputs.get(&node).copied())
    }

    pub(crate) fn set_default_scroll_shift(&mut self, id: NodeSlotId, shift: super::abspos_inputs::DefaultScrollShift) {
        let super::abspos_inputs::DefaultScrollShift {
            anchor,
            compensates_for_horizontal_scroll,
            compensates_for_vertical_scroll,
            remembered_scroll_offset,
            follows_scrolled_anchors,
        } = shift;
        if follows_scrolled_anchors {
            self.boxes_following_scrolled_anchors.insert(id, ());
        } else if !self.boxes_following_scrolled_anchors.is_empty() {
            self.boxes_following_scrolled_anchors.remove(&id);
        }
        let anchor_is_live = self.slot_is_live(anchor);
        let anchor = if anchor_is_live { anchor } else { NodeSlotId::INVALID };
        let compensates_for_horizontal_scroll = anchor_is_live && compensates_for_horizontal_scroll;
        let compensates_for_vertical_scroll = anchor_is_live && compensates_for_vertical_scroll;
        let previous_flags = self.node_flags_if_live(id);
        let scroll_shift_inputs_changed = self.default_scroll_shift_anchor(id) != anchor
            || (previous_flags & NodeFlag::CompensatesForHorizontalScroll as u32 != 0)
                != compensates_for_horizontal_scroll
            || (previous_flags & NodeFlag::CompensatesForVerticalScroll as u32 != 0) != compensates_for_vertical_scroll
            || (anchor_is_live && self.remembered_scroll_offset(id) != remembered_scroll_offset);
        {
            let slots = &mut self.default_scroll_shift_anchors;
            let index = id.slot_index() as usize;
            if anchor_is_live {
                if slots.len() <= index {
                    slots.resize_with(index + 1, DefaultScrollShiftAnchorSlot::default);
                }
                let previous = &slots[index];
                if previous.anchor.is_invalid() {
                    self.default_scroll_shift_anchor_count += 1;
                }
                slots[index] = DefaultScrollShiftAnchorSlot {
                    generation: id.generation(),
                    anchor,
                    anchor_is_clipped: previous.anchor_is_clipped
                        && previous.generation == id.generation()
                        && previous.anchor == anchor,
                    remembered_scroll_offset,
                };
            } else {
                self.clear_default_scroll_shift_anchor(index);
            }
        }
        self.set_node_flag(
            id,
            NodeFlag::CompensatesForHorizontalScroll,
            compensates_for_horizontal_scroll,
        );
        self.set_node_flag(
            id,
            NodeFlag::CompensatesForVerticalScroll,
            compensates_for_vertical_scroll,
        );
        if scroll_shift_inputs_changed {
            self.request_ink_overflow_recalculation(id);
            self.note_visual_context_box_dirty(
                id,
                crate::painting::visual_context::dirty::VisualContextBoxDirtyKind::DefaultScrollShiftInputsChanged,
            );
        }
    }

    pub(crate) fn default_scroll_shift_anchor(&self, id: NodeSlotId) -> NodeSlotId {
        let slots = &self.default_scroll_shift_anchors;
        let Some(slot) = slots.get(id.slot_index() as usize) else {
            return NodeSlotId::INVALID;
        };
        if slot.generation != id.generation() || !self.slot_is_live(slot.anchor) {
            return NodeSlotId::INVALID;
        }
        slot.anchor
    }

    /// The scroll offset of its default anchor that the positioned box `id` was laid out at.
    pub(crate) fn remembered_scroll_offset(&self, id: NodeSlotId) -> CssPixelPoint {
        self.default_scroll_shift_anchors
            .get(id.slot_index() as usize)
            .filter(|slot| slot.generation == id.generation())
            .map_or_else(CssPixelPoint::default, |slot| slot.remembered_scroll_offset)
    }

    /// Whether the default anchor box of the positioned box `id` was found to be clipped by intervening boxes.
    /// https://drafts.csswg.org/css-anchor-position-1/#clipped-by-intervening-boxes
    pub(crate) fn default_anchor_is_clipped(&self, id: NodeSlotId) -> bool {
        self.default_scroll_shift_anchors
            .get(id.slot_index() as usize)
            .is_some_and(|slot| slot.generation == id.generation() && slot.anchor_is_clipped)
    }

    /// Records whether the default anchor box of the positioned box `id` is clipped by intervening boxes, for the next
    /// layout to hide or show the box.
    pub(crate) fn set_default_anchor_is_clipped(&mut self, id: NodeSlotId, is_clipped: bool) {
        if self.default_scroll_shift_anchor(id).is_invalid() || self.default_anchor_is_clipped(id) == is_clipped {
            return;
        }
        self.default_scroll_shift_anchors[id.slot_index() as usize].anchor_is_clipped = is_clipped;
        self.mark_positioned_box_for_layout(id);
    }

    pub(crate) fn may_have_default_scroll_shift_anchor(&self) -> bool {
        !self.default_scroll_shift_anchors.is_empty()
    }

    /// As `may_have_default_scroll_shift_anchor`, but false again once the last such box is gone.
    pub(crate) fn has_default_scroll_shift_anchor(&self) -> bool {
        self.default_scroll_shift_anchor_count != 0
    }

    fn clear_default_scroll_shift_anchor(&mut self, index: usize) {
        if let Some(slot) = self.default_scroll_shift_anchors.get_mut(index)
            && !slot.anchor.is_invalid()
        {
            *slot = DefaultScrollShiftAnchorSlot::default();
            self.default_scroll_shift_anchor_count -= 1;
        }
    }

    pub(crate) fn for_each_default_scroll_shift_anchor(&self, mut visit: impl FnMut(NodeSlotId, NodeSlotId)) {
        let slots = &self.default_scroll_shift_anchors;
        for (index, slot) in slots.iter().enumerate() {
            if slot.anchor.is_invalid() || slot.generation == 0 {
                continue;
            }
            let positioned = NodeSlotId::new(index as u32, slot.generation);
            if self.slot_is_live(positioned) && self.slot_is_live(slot.anchor) {
                visit(positioned, slot.anchor);
            }
        }
    }

    pub(crate) fn committed_fragment_link(&self, node: NodeSlotId) -> Option<super::fragment_tree::FragmentLink> {
        assert!(
            self.slot_is_live(node),
            "layout node arena read a committed fragment link of a stale or unused slot"
        );
        let link = self
            .paintable_rows
            .committed_fragment_link_cloned(node.slot_index(), node.generation());

        let flags = self.data(node).flags.get();
        assert_eq!(
            flags & NodeFlag::HasCommittedFragmentLink as u32 != 0,
            link.is_some(),
            "committed fragment link presence flag disagrees with the arena side table"
        );
        link
    }

    pub(crate) fn set_committed_fragment_link(
        &mut self,
        id: NodeSlotId,
        link: super::fragment_tree::FragmentLink,
        geometry_epoch: Option<u32>,
    ) {
        self.paintable_rows
            .set_committed_fragment_link(id.slot_index(), id.generation(), geometry_epoch, link);

        let mut data = self.write_shape(id);
        data.set_flags(data.flags.get() | NodeFlag::HasCommittedFragmentLink as u32);
    }

    pub(crate) fn with_current_committed_fragment<R>(
        &self,
        node: NodeSlotId,
        read: impl FnOnce(&std::sync::Arc<super::fragment_tree::Fragment>) -> R,
    ) -> Option<R> {
        self.with_current_committed_fragment_link(node, |link| read(&link.fragment))
    }

    pub(crate) fn with_current_committed_fragment_link<R>(
        &self,
        node: NodeSlotId,
        read: impl FnOnce(&super::fragment_tree::FragmentLink) -> R,
    ) -> Option<R> {
        self.paintable_rows.with_current_committed_fragment_link(
            node.slot_index(),
            node.generation(),
            self.data(node).fragment_cache_epoch,
            read,
        )
    }

    pub(crate) fn take_committed_fragment_link(
        &mut self,
        id: NodeSlotId,
    ) -> Option<super::fragment_tree::FragmentLink> {
        self.last_proven_geometry = None;
        let link = self
            .paintable_rows
            .take_committed_fragment_link(id.slot_index(), id.generation());

        let flags = self.data(id).flags.get();
        assert_eq!(
            flags & NodeFlag::HasCommittedFragmentLink as u32 != 0,
            link.is_some(),
            "committed fragment link presence flag disagrees with the arena side table"
        );
        self.write_shape(id)
            .set_flags(flags & !(NodeFlag::HasCommittedFragmentLink as u32));
        link
    }

    /// Makes the committed geometry of the ancestors of `id` stale up to the first that is stale already, so that the
    /// next commit walks down to `id` rather than keeping a committed subtree that holds it.
    pub(crate) fn invalidate_committed_geometry_of_ancestors(&mut self, id: NodeSlotId) {
        let mut ancestor = self.data(id).parent.get();
        while !ancestor.is_invalid()
            && self.slot_is_live(ancestor)
            && self.with_current_committed_fragment_link(ancestor, |_| ()).is_some()
        {
            self.paintable_rows.invalidate_committed_geometry(ancestor.slot_index());
            ancestor = self.data(ancestor).parent.get();
        }
    }

    pub(crate) fn clear_committed_fragment_link(&mut self, id: NodeSlotId) {
        // Cached runs may reuse the committed paintable subtree without replaying its fragments.
        // Once that subtree is cleared, a later layout must rebuild it instead.
        self.memo_invalidations.note_run_cache_entries_dropped(id.slot_index());
        self.links_held_apart_from_their_containing_blocks.remove(id);
        drop(self.take_committed_fragment_link(id));
    }

    fn text_node_state_mut(&mut self, id: NodeSlotId) -> TextStateMut<'_> {
        self.data(id);
        self.text_slots.state_mut(id)
    }

    fn text_node_state(&self, id: NodeSlotId) -> Option<&TextNodeState> {
        if !self.slot_is_live(id) {
            return None;
        }
        self.text_slots.state(id)
    }

    /// Record what a generated text row spells.
    pub(crate) fn set_generated_text(&mut self, id: NodeSlotId, text: ak::Utf16String) {
        self.text_node_state_mut(id).generated_text = Some(text);
    }

    /// Everything a text row renders from. A generated text row carries its own characters; a row
    /// bound to a DOM text node reads what the style mirror publishes for it.
    pub(crate) fn published_text_source(&self, id: NodeSlotId, uses_locale: bool) -> PublishedTextSource {
        if self.data(id).kind.get() == NodeKind::GeneratedTextNode {
            return PublishedTextSource {
                data: self
                    .text_node_state(id)
                    .and_then(|state| state.generated_text.clone())
                    .unwrap_or_default(),
                locale: uses_locale.then(|| self.generated_text_language_tag(id)).flatten(),
                is_password_input: false,
            };
        }
        let Some(style_node) = self
            .node_style_node(id)
            .filter(|style_node| style_node.text_index().is_some())
        else {
            return PublishedTextSource::default();
        };
        self.with_style_store(|engine| engine.published_text_source(style_node, uses_locale))
    }

    /// The language tag a generated text row's transform reads: the one the element the content
    /// was generated for resolves to. The row is either the pseudo-element's own box or a child of
    /// it; a generated row under any other box reads no tag.
    fn generated_text_language_tag(&self, id: NodeSlotId) -> Option<Vec<u16>> {
        let parent = self.data(id).parent.get();
        let generator = if self.node_is_generated_for_pseudo_element(id) {
            self.node_style_node(id)
        } else if self.node_is_generated_for_pseudo_element(parent) {
            self.node_style_node(parent)
        } else {
            None
        }?;
        self.with_style_store(|engine| {
            let tag = engine.element_language_tag(generator);
            (!tag.is_empty()).then(|| tag.to_vec())
        })
    }

    pub(crate) fn text_line_break_language(&self, id: NodeSlotId) -> super::text_chunker::LineBreakLanguage {
        use super::text_chunker::LineBreakLanguage;
        if self.data(id).kind.get() == NodeKind::GeneratedTextNode {
            return self
                .generated_text_language_tag(id)
                .as_deref()
                .map_or(LineBreakLanguage::Other, LineBreakLanguage::from_tag);
        }
        let Some(node) = self.node_style_node(id).filter(|node| node.text_index().is_some()) else {
            return LineBreakLanguage::Other;
        };
        self.with_style_store(|engine| LineBreakLanguage::from_tag(engine.text_line_break_language_tag(node)))
    }

    /// The language whose case mapping the small capitals of the text follow: the one its text-transform maps case in.
    pub(crate) fn text_case_language(&self, id: NodeSlotId) -> libgfx_rust::font::CaseLanguage {
        use libgfx_rust::font::CaseLanguage;
        if self.data(id).kind.get() == NodeKind::GeneratedTextNode {
            return self
                .generated_text_language_tag(id)
                .as_deref()
                .map_or(CaseLanguage::Default, CaseLanguage::from_tag);
        }
        let Some(node) = self.node_style_node(id).filter(|node| node.text_index().is_some()) else {
            return CaseLanguage::Default;
        };
        self.with_style_store(|engine| CaseLanguage::from_tag(engine.text_language_tag(node)))
    }

    /// The language of a text or of the content of a box, which selects the OpenType language system its fonts shape
    /// its text in. An anonymous box has the language of the box it's in.
    pub(crate) fn shaping_language(&self, id: NodeSlotId) -> libgfx_rust::text_layout::ShapingLanguage {
        use libgfx_rust::text_layout::ShapingLanguage;
        if self.data(id).kind.get() == NodeKind::GeneratedTextNode {
            return self
                .generated_text_language_tag(id)
                .as_deref()
                .map_or_else(ShapingLanguage::default, ShapingLanguage::from_tag);
        }
        let mut id = id;
        loop {
            if let Some(node) = self.node_style_node(id) {
                return self.with_style_store(|engine| {
                    ShapingLanguage::from_tag(if node.text_index().is_some() {
                        engine.text_line_break_language_tag(node)
                    } else {
                        engine.element_language_tag(node)
                    })
                });
            }
            id = self.data(id).parent.get();
            if id.is_invalid() {
                return ShapingLanguage::default();
            }
        }
    }

    pub(crate) fn set_text_content(&mut self, id: NodeSlotId, content: TextContent) {
        let mut state = self.text_node_state_mut(id);
        if let Some(previous) = state.content.as_mut()
            && previous.has_same_content_as(&content)
        {
            previous.rendering_key = content.rendering_key;
            return;
        }
        state.content = Some(content);
        drop(state);
        self.note_text_row_for_first_paint(id);
        let parent = self.data(id).parent.get();
        if !parent.is_invalid() && super::node_facts::has_flag(self.data(parent), NodeFlag::Anonymous) {
            self.derive_flex_or_grid_item_flags(parent);
        }
        let text_state = self
            .text_slots
            .state_index(id)
            .expect("the row has the text it was just given");
        self.memo_invalidations.note_text_state_dropped(text_state);
        *self.searchable_text = None;
        // Publication can happen through a C++ text read before the enrolled
        // sync runs. Invalidate here so every publication invalidates layout,
        // including mapping-only changes with identical rendered code units.
        self.invalidate_fragments_of_self_and_ancestors_leaving_intrinsic_sizes_to_its_cause(id);
    }

    pub(crate) fn invalidate_text_content(&mut self, id: NodeSlotId) {
        self.data(id);
        if self.text_slots.state(id).is_some_and(|state| state.content.is_some())
            && let Some(content) = self.text_node_state_mut(id).content.as_mut()
        {
            content.rendering_key = None;
        }
        self.enroll_text_node_for_content_sync(id);
    }

    pub(super) fn finish_text_content_sync(&mut self, id: NodeSlotId) {
        self.text_nodes_enrolled_for_content_sync.remove(&id);
    }

    /// Enrolls the text rows a tree build made, `rows`, for their text to be rendered, as
    /// [`Self::enroll_text_node_for_content_sync`] enrolls one: none of them was enrolled, nor renders text yet.
    pub(crate) fn enroll_built_text_rows_for_content_sync(&mut self, rows: &[NodeSlotId]) {
        debug_assert!(rows.iter().all(|&row| self.text_content(row).is_none()));
        self.built_text_rows_awaiting_sync.extend_from_slice(rows);
    }

    /// Share the pending set with the snapshot. A style update can publish the rows many times
    /// before the next text sync, and readers only need to test membership.
    pub(super) fn text_rows_awaiting_sync(&self) -> CowSet<NodeSlotId> {
        let mut rows = self.text_nodes_enrolled_for_content_sync.clone();
        for &row in self.built_text_rows_awaiting_sync.iter() {
            if self.slot_is_live(row)
                && !self
                    .text_content(row)
                    .is_some_and(|content| content.rendering_key.is_some())
                && !rows.contains(&row)
            {
                rows.insert(row);
            }
        }
        rows
    }

    pub(super) fn text_content_needs_sync(&self, id: NodeSlotId) -> bool {
        self.text_nodes_enrolled_for_content_sync.contains(&id)
            || !self
                .text_content(id)
                .is_some_and(|content| content.rendering_key.is_some())
    }

    pub(crate) fn set_replaced_content_facts(&mut self, id: NodeSlotId, facts: ReplacedContentFacts) -> bool {
        self.data(id);
        let index = id.slot_index() as usize;
        if self.replaced_content_facts.len() <= index {
            self.replaced_content_facts.resize_with_default(index + 1);
        }
        let previous = &self.replaced_content_facts[index];
        let changed = previous.generation != id.generation() || previous.facts != Some(facts);
        if changed {
            self.replaced_content_facts[index] = ReplacedContentFactsSlot {
                generation: id.generation(),
                facts: Some(facts),
            };
        }
        changed
    }

    pub(crate) fn replaced_content_facts(&self, id: NodeSlotId) -> Option<ReplacedContentFacts> {
        assert!(!id.is_invalid(), "invalid layout node arena slot ID");
        self.replaced_content_facts
            .get(id.slot_index() as usize)
            .filter(|slot| slot.generation == id.generation())
            .and_then(|slot| slot.facts)
    }

    #[inline]
    pub(crate) fn has_replaced_content_facts(&self, id: NodeSlotId) -> bool {
        assert!(!id.is_invalid(), "invalid layout node arena slot ID");
        self.replaced_content_facts
            .get(id.slot_index() as usize)
            .is_some_and(|slot| slot.generation == id.generation() && slot.facts.is_some())
    }

    pub(crate) fn invalidate_searchable_text(&mut self) {
        *self.searchable_text = None;
    }

    /// Gives the row the spans its element published again, after one of the element's span
    /// attributes changed, and answers whether they moved.
    pub(crate) fn restamp_table_spans(&mut self, id: NodeSlotId) -> bool {
        let element = self
            .node_style_node(id)
            .expect("a row whose spans are restamped is built for an element");
        let spans = self.with_style_store(|engine| engine.element_table_spans(element));
        self.set_table_spans(id, spans)
    }

    /// Gives a frameset's row what its element published, and answers whether that changed.
    pub(crate) fn restamp_frameset_layout(&mut self, id: NodeSlotId) -> bool {
        use crate::painting::replaced_paint_facts::ReplacedPaintFacts;
        let Some(element) = self.node_style_node(id) else {
            return false;
        };
        let Some(layout) = self.with_style_store(|engine| engine.element_frameset_layout(element)) else {
            return false;
        };
        let facts = ReplacedPaintFacts::FrameSet(layout);
        if self.replaced_paint_facts.get(&id) == Some(&facts) {
            return false;
        }
        self.set_replaced_paint_facts(super::tree_update_marks::MarkedBox::Row(id), facts);
        true
    }

    /// Gives the row the spans its table cell or table column element has, and answers whether
    /// they changed.
    pub(crate) fn set_table_spans(&mut self, id: NodeSlotId, spans: TableSpans) -> bool {
        let facts = self.unpublished_facts_mut(id);
        let changed = *facts.table_column_span != spans.column_span || *facts.table_row_span != spans.row_span;
        *facts.table_column_span = spans.column_span;
        *facts.table_row_span = spans.row_span;
        changed
    }

    /// The layout algorithm the MathML element a row is built for selects by its tag name.
    pub(crate) fn math_layout_kind(&self, id: NodeSlotId) -> super::math_formatting_context::MathLayoutKind {
        self.math_layout_facts
            .get(&id)
            .map(|facts| facts.kind)
            .unwrap_or_default()
    }

    pub(crate) fn uses_math_layout(&self, id: NodeSlotId) -> bool {
        use super::node_facts;
        let Some(facts) = self.math_layout_facts.get(&id) else {
            return false;
        };
        if !facts.kind.uses_math_layout()
            || (facts.kind != super::math_formatting_context::MathLayoutKind::Mtd
                && self.style_view(id).is_some_and(|style| style.display().is_table_cell()))
        {
            return false;
        }
        let data = self.data(id);
        if !node_facts::has_flag(data, NodeFlag::ChildrenAreInline) {
            return true;
        }
        *facts
            .inline_children_support_math_layout
            .get_or_init(|| self.inline_children_support_math_layout(id))
    }

    fn inline_children_support_math_layout(&self, id: NodeSlotId) -> bool {
        use super::node_facts;
        let mut child = self.data(id).first_child.get();
        while !child.is_invalid() {
            let row = self.data(child);
            if node_facts::kind_is_text(row.kind.get()) {
                if !self
                    .text_content(child)
                    .is_some_and(|text| text.untransformed_text_is_ascii_whitespace)
                {
                    return false;
                }
            } else {
                let style = node_facts::node_style_view(row);
                if !style.is_some_and(|style| style.is_absolutely_positioned())
                    && !node_facts::node_is_atomic_inline(row, style)
                {
                    return false;
                }
            }
            child = row.next_sibling.get();
        }
        true
    }

    pub(crate) fn text_content(&self, id: NodeSlotId) -> Option<&TextContent> {
        self.text_node_state(id)?.content.as_ref()
    }

    pub(crate) fn text_state_index(&self, id: NodeSlotId) -> Option<u32> {
        if !self.slot_is_live(id) {
            return None;
        }
        self.text_slots.state_index(id)
    }

    pub(crate) fn text_state_capacity(&self) -> usize {
        self.text_slots.states.len()
    }

    pub(super) fn set_first_letter_slices(
        &mut self,
        first_letter: NodeSlotId,
        remainder: NodeSlotId,
        letter_end: usize,
        source_length: usize,
    ) {
        assert_ne!(first_letter, remainder);
        assert_eq!(self.data(first_letter).kind.get(), NodeKind::TextNode);
        assert_eq!(self.data(remainder).kind.get(), NodeKind::TextNode);
        assert!(letter_end <= source_length);
        let letter_end = u32::try_from(letter_end).expect("text lengths fit in u32");
        let source_length = u32::try_from(source_length).expect("text lengths fit in u32");
        self.text_node_state_mut(first_letter).source_range = Some(TextSourceSlice {
            start: 0,
            length: letter_end,
        });
        let mut remainder_state = self.text_node_state_mut(remainder);
        remainder_state.source_range = Some(TextSourceSlice {
            start: letter_end,
            length: source_length - letter_end,
        });
        remainder_state.first_letter = first_letter;
        drop(remainder_state);
        self.invalidate_text_content(first_letter);
        self.invalidate_text_content(remainder);
    }

    /// Splits a text node's box at the caret for a writing suggestion, the way a `::first-letter`
    /// split divides it at the end of the letter: The leading slice renders the text before the
    /// caret, and the trailing slice (the one the node is bound to) renders the rest.
    pub(super) fn set_writing_suggestion_slices(
        &mut self,
        leading: NodeSlotId,
        trailing: NodeSlotId,
        caret: usize,
        source_length: usize,
    ) {
        self.set_first_letter_slices(leading, trailing, caret, source_length);
        self.text_node_state_mut(leading).precedes_writing_suggestion = true;
    }

    pub(crate) fn text_precedes_writing_suggestion(&self, id: NodeSlotId) -> bool {
        self.text_node_state(id)
            .is_some_and(|state| state.precedes_writing_suggestion)
    }

    pub(crate) fn note_text_wrapper(
        &mut self,
        wrapper: NodeSlotId,
        text: StyleNodeID,
        kind: super::tree_plan::TextWrapperKind,
    ) {
        self.text_wrappers.insert(wrapper, (text, kind));
    }

    /// The kind of text wrapper `row` is, if it is one.
    pub(crate) fn text_wrapper_kind(&self, row: NodeSlotId) -> Option<super::tree_plan::TextWrapperKind> {
        self.text_wrappers.get(&row).map(|&(_, kind)| kind)
    }

    /// The anonymous boxes that give the texts of `element`, if it is `display: contents`, its style, with the record
    /// each derives its style from, and how.
    fn display_contents_text_wrappers(
        &self,
        element: StyleNodeID,
    ) -> smallvec::SmallVec<[(NodeSlotId, u64, AnonymousStyleKind); 4]> {
        let assigned_node_count = self.assigned_node_count(Some(element));
        let children: smallvec::SmallVec<[StyleNodeID; 4]> = if assigned_node_count != 0 {
            (0..assigned_node_count)
                .map(|index| self.assigned_node_at(element, index))
                .collect()
        } else {
            self.with_style_store(|engine| {
                let (shadow_root, _) = engine.shadow_root_and_assigned_nodes(element);
                engine.dom_children(shadow_root.unwrap_or(element)).collect()
            })
        };
        children
            .into_iter()
            .filter_map(|child| {
                let row = self.bound_row(child);
                if row.is_invalid() {
                    return None;
                }
                let wrapper = self.data(row).parent.get();
                if wrapper.is_invalid() {
                    return None;
                }
                let (style_record, style_kind) = self.display_contents_text_style(wrapper)?;
                Some((wrapper, style_record, style_kind))
            })
            .collect()
    }

    pub(crate) fn reinherit_display_contents_text(&mut self, host_calls: HostCalls<'_>, element: StyleNodeID) {
        for (wrapper, style_record, style_kind) in self.display_contents_text_wrappers(element) {
            let derived =
                self.derive_anonymous_style_record(style_record, style_kind, AnonymousStyleOverrides::default());
            let shown_record = self.node_style_record(wrapper);
            let damage = self
                .with_style_engine(|engine| engine.element_record_damage(element, true, shown_record, derived.record));
            if self.apply_reinherited_style_record(host_calls, wrapper, derived) {
                self.set_needs_layout_update(wrapper, true);
            }
            self.reinherit_anonymous_children(host_calls, wrapper, derived.record);
            if damage & crate::css::style::bridge::FfiStyleInvalidationField::LevelMask as u32 != 0 {
                host_calls.row_style_damaged(wrapper, damage);
            }
        }
    }

    /// The text node that `wrapper` was made for, if it is the wrapper of the text of a text node.
    pub(super) fn text_node_in_wrapper(&self, wrapper: NodeSlotId) -> Option<StyleNodeID> {
        self.text_wrappers
            .get(&wrapper)
            .map(|&(text, _)| text)
            .filter(|text| text.element_index().is_none())
    }

    /// The record of the `display: contents` element that the text in `wrapper` inherits from, and how the style of
    /// `wrapper` derives from it, if it is the wrapper of such a text.
    fn display_contents_text_style(&self, wrapper: NodeSlotId) -> Option<(u64, AnonymousStyleKind)> {
        let &(text, kind) = self.text_wrappers.get(&wrapper)?;
        // NB: The composition of generated text is noted with the generator, an element.
        if text.element_index().is_some() {
            return None;
        }
        let facts = self.text_style_parent_facts(Some(text));
        (facts.parent_display_is_contents && facts.style_record != 0).then(|| (facts.style_record, kind.style_kind()))
    }

    /// Whether a box is the inline box that renders a writing suggestion, i.e. the one right after the text slice in
    /// front of the suggestion.
    fn is_writing_suggestion_box(&self, id: NodeSlotId) -> bool {
        let previous_sibling = self.data(id).previous_sibling.get();
        !previous_sibling.is_invalid() && self.text_precedes_writing_suggestion(previous_sibling)
    }

    pub(crate) fn text_source_range(&self, id: NodeSlotId, source_length: usize) -> FfiTextSourceRange {
        self.data(id);
        let Some(range) = self.text_node_state(id).and_then(|state| state.source_range) else {
            return FfiTextSourceRange {
                start: 0,
                length: source_length,
            };
        };
        // NB: A slice's range was taken from the text when its ::first-letter split was built. The text can change
        //     or leave the document before the next tree build replaces the split, and a layout in the meantime
        //     renders the part of the range that the current text still has.
        let start = (range.start as usize).min(source_length);
        FfiTextSourceRange {
            start,
            length: (range.length as usize).min(source_length - start),
        }
    }

    pub(crate) fn text_has_source_range(&self, id: NodeSlotId) -> bool {
        self.text_node_state(id)
            .is_some_and(|state| state.source_range.is_some())
    }

    pub(crate) fn first_letter_owner_of_split_text(&self, id: NodeSlotId) -> Option<StyleNodeID> {
        let first_letter = self.text_node_state(id)?.first_letter;
        if !self.slot_is_live(first_letter) {
            return None;
        }
        self.node_style_node(self.data(first_letter).parent.get())
    }

    pub(crate) fn text_fragments(&self, primary: NodeSlotId) -> TextFragments {
        let mut fragments = TextFragments {
            nodes: [NodeSlotId::INVALID; 2],
            length: 0,
        };
        if !self.slot_is_live(primary) || !super::node_facts::kind_is_text(self.data(primary).kind.get()) {
            return fragments;
        }
        if let Some(state) = self.text_node_state(primary)
            && self.slot_is_live(state.first_letter)
        {
            fragments.nodes[0] = state.first_letter;
            fragments.length = 1;
        }
        fragments.nodes[fragments.length] = primary;
        fragments.length += 1;
        fragments
    }

    /// Remember which features the document uses. For text-box-trim, record the
    /// boxes that start trimming lines and those that may have stopped.
    fn note_row_style(&mut self, slot: NodeSlotId) {
        let style = self.style_view(slot);
        let may_isolate_ancestors = style.is_some_and(crate::painting::style_queries::may_isolate_ancestors);
        let has_auto_content_visibility =
            style.is_some_and(|style| style.content_visibility() == crate::css::css_enums::content_visibility::AUTO);
        let may_skip_contents =
            style.is_some_and(|style| style.content_visibility() != crate::css::css_enums::content_visibility::VISIBLE);
        let has_scroll_snap_area = style.is_some_and(|style| {
            style.misc_interaction().scroll_snap_strictness != crate::css::css_enums::scroll_snap_strictness::NONE
        });
        let has_vertical_writing_mode =
            style.is_some_and(|style| super::geometry::Frame::of(style.writing_mode()).is_transposed());
        let auto_axes = style.map(contain_intrinsic_size_auto_axes);
        let remembers_its_size = auto_axes.is_some_and(|(inline, block)| inline || block);
        if style.is_some_and(|style| style.text_box_trim() != crate::css::css_enums::text_box_trim::NONE)
            || self.text_box_trim.contains_key(&slot)
        {
            self.pending_text_box_trim.insert(slot);
        }
        self.may_have_blending_or_backdrop_filters |= may_isolate_ancestors;
        self.may_have_auto_content_visibility |= has_auto_content_visibility;
        self.may_skip_contents |= may_skip_contents;
        self.may_have_vertical_writing_modes |= has_vertical_writing_mode;
        self.may_have_scroll_snap_areas |= has_scroll_snap_area;
        if remembers_its_size != self.rows_remembering_their_size.contains(&slot) {
            if remembers_its_size {
                self.rows_remembering_their_size.insert(slot);
                self.rows_enrolled_since_sizes_were_recorded.insert(slot);
            } else {
                self.rows_remembering_their_size.remove(&slot);
                self.rows_enrolled_since_sizes_were_recorded.remove(&slot);
            }
        }
        if let Some(auto_axes) = auto_axes {
            self.forget_last_remembered_size_axes_without_auto(slot, auto_axes);
        }
        let skips_contents = self.box_skips_contents(slot);
        self.write_shape(slot).set_skips_contents(skips_contents);
    }

    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    /// Whether the element of `slot` skips its contents, by its style and by whether it is relevant to the user.
    fn box_skips_contents(&self, slot: NodeSlotId) -> bool {
        let Some(style) = self.style_view(slot) else {
            return false;
        };
        let data = self.data(slot);
        let element = (data.generated_for.get() == 0)
            .then(|| self.dom_node_style_node(slot))
            .flatten();
        self.element_box_skips_contents(data.kind.get(), data.flags.get(), style, element)
    }

    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    /// Whether a box of kind `kind` with flags `flags` and style `style` skips its contents, where `element` is the
    /// element it is the principal box of, if any.
    pub(crate) fn element_box_skips_contents(
        &self,
        kind: NodeKind,
        flags: u32,
        style: crate::css::computed_value_views::ComputedValuesView<'_>,
        element: Option<StyleNodeID>,
    ) -> bool {
        use crate::css::css_enums::content_visibility;
        let content_visibility = style.content_visibility();
        if content_visibility == content_visibility::VISIBLE {
            return false;
        }
        // https://drafts.csswg.org/css-contain-2/#content-visibility
        // content-visibility applies to elements for which layout containment can apply, which an inline box is not.
        // An inline fieldset is one, as it behaves as an inline-block, and so is any replaced box.
        if !super::node_facts::kind_is_replaced_box(kind)
            && !crate::css::computed_value_views::containment_applies_to_principal_box(
                super::tree_builder::used_display_of_box(kind, flags, style.display()),
            )
        {
            return false;
        }
        if content_visibility == content_visibility::HIDDEN {
            return true;
        }
        // AD-HOC: A replaced box has no contents that take layout, so it keeps its natural size where content-
        //         visibility: auto would have it skip them. Size containment has no effect on a table or an internal
        //         table box, which would collapse without its contents, so it shows them too.
        let display = style.display();
        if super::node_facts::kind_is_replaced_box(kind) || display.is_table_inside() || display.is_internal_table() {
            return false;
        }
        // NB: Only an element has a proximity to the viewport, so the box of a pseudo-element with
        //     content-visibility: auto always shows its contents.
        element.is_some_and(|element| !self.style_node_tables.elements_relevant_to_the_user.contains(&element))
    }

    /// Whether the element of `slot` skips its contents because it has content-visibility: hidden, which keeps them from
    /// user agent features too.
    /// https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-hidden
    pub(crate) fn skips_contents_for_content_visibility_hidden(&self, slot: NodeSlotId) -> bool {
        self.data(slot).skips_contents()
            && self
                .style_view(slot)
                .is_some_and(|style| style.content_visibility() == crate::css::css_enums::content_visibility::HIDDEN)
    }

    /// Whether layout lays out the contents of `slot`, a box whose element skips its contents, because a script asked
    /// for the layout of something in them.
    #[inline]
    pub(crate) fn lays_out_skipped_contents_of(&self, slot: NodeSlotId) -> bool {
        !self.rows_laying_out_skipped_contents.is_empty() && self.rows_laying_out_skipped_contents.contains(&slot)
    }

    /// Has the next layout lay out the contents of every box above `slot` whose element skips its contents, so that a
    /// script can read the layout of `slot`. Answers whether there was any.
    pub(crate) fn lay_out_skipped_contents_around(&mut self, slot: NodeSlotId) -> bool {
        let mut found_any = false;
        let mut ancestor = self.data(slot).parent.get();
        while !ancestor.is_invalid() {
            if self.data(ancestor).skips_contents() && self.rows_laying_out_skipped_contents.insert(ancestor) {
                self.rows_with_changed_skipped_contents.remove(&ancestor);
                self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(ancestor);
                self.set_needs_layout_update(ancestor, true);
                found_any = true;
            }
            ancestor = self.data(ancestor).parent.get();
        }
        found_any
    }

    /// Lets the boxes [`Self::lay_out_skipped_contents_around`] laid the contents of skip them again. Their contents
    /// keep the layout they got for the next read, until [`Self::discard_layout_of_skipped_contents`].
    pub(crate) fn stop_laying_out_skipped_contents(&mut self) {
        let rows: Vec<NodeSlotId> = self.rows_laying_out_skipped_contents.iter().copied().collect();
        self.rows_laying_out_skipped_contents.clear();
        for row in rows {
            self.rows_with_skipped_contents_laid_out.insert(row);
            // NB: Size containment has no effect on tables and their internal boxes, so their contents changed their
            //     size, which they take back.
            if self
                .style_view(row)
                .is_some_and(|style| style.display().is_table_inside() || style.display().is_internal_table())
            {
                self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(row);
                self.set_needs_layout_update(row, true);
            }
        }
    }

    /// Whether a box that skips its contents still has the layout of them that a script read.
    pub(crate) fn keeps_layout_of_skipped_contents(&self) -> bool {
        !self.rows_with_skipped_contents_laid_out.is_empty()
    }

    /// Has the next layout leave the contents that boxes skip without the layout a script read, so that nothing of them
    /// is there to paint or hit.
    pub(crate) fn discard_layout_of_skipped_contents(&mut self) {
        for row in std::mem::take(&mut self.rows_with_skipped_contents_laid_out)
            .iter()
            .copied()
        {
            if self.slot_is_live(row) && self.data(row).skips_contents() {
                self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(row);
                self.set_needs_layout_update(row, true);
            }
        }
    }

    /// Whether `slot` is in the contents of a box that skips them, or that did as it was last laid out.
    pub(crate) fn is_in_skipped_contents(&self, slot: NodeSlotId) -> bool {
        self.boxes_skipping_contents_around(slot).next().is_some()
            || self.auto_box_awaiting_layout_of_contents(slot).is_some()
    }

    pub(crate) fn outermost_box_skipping_contents_around(&self, slot: NodeSlotId) -> Option<NodeSlotId> {
        let outermost = self.boxes_skipping_contents_around(slot).last();
        self.auto_box_awaiting_layout_of_contents(outermost.unwrap_or(slot))
            .or(outermost)
    }

    /// The box with content-visibility: auto around `slot` whose contents show from the next layout on.
    fn auto_box_awaiting_layout_of_contents(&self, slot: NodeSlotId) -> Option<NodeSlotId> {
        if !self.may_skip_contents
            || !self.slot_is_live(slot)
            || !super::node_facts::kind_is_box(self.data(slot).kind.get())
        {
            return None;
        }
        let rows = self.paintable_rows();
        let nearest_laid_out = core::iter::successors(Some(slot), |&slot| {
            let parent = self.data(slot).parent.get();
            (!parent.is_invalid()).then_some(parent)
        })
        .find(|&slot| rows.paintable_row_is_populated(slot));
        nearest_laid_out.filter(|&row| {
            row != slot
                && self
                    .style_view(row)
                    .is_some_and(|style| style.content_visibility() == crate::css::css_enums::content_visibility::AUTO)
        })
    }

    /// Whether `slot` is in the contents of a box that skips them, and has no layout there that is up to date.
    pub(crate) fn awaits_layout_in_skipped_contents(&self, slot: NodeSlotId) -> bool {
        let mut skipping_boxes = self.boxes_skipping_contents_around(slot).peekable();
        let Some(&nearest) = skipping_boxes.peek() else {
            return false;
        };
        skipping_boxes.any(|row| self.rows_with_changed_skipped_contents.contains(&row))
            || !self.is_laid_out_in_skipped_contents(slot, nearest)
    }

    /// Whether `slot`, in the contents that the box `skipping_box` skips, is laid out nonetheless.
    fn is_laid_out_in_skipped_contents(&self, slot: NodeSlotId, skipping_box: NodeSlotId) -> bool {
        let rows = self.paintable_rows();
        // NB: Text has no row of its own to commit, so the box around it says whether it is laid out. Where that is the
        //     box that skips its contents, which is laid out either way, its lines do.
        core::iter::successors(Some(slot), |&slot| Some(self.data(slot).parent.get()))
            .take_while(|&slot| slot != skipping_box)
            .any(|slot| rows.paintable_row_is_populated(slot))
            || (self.data(slot).kind.get() == NodeKind::TextNode
                && !crate::layout::query::inline_cursor::InlineCursor::new(&rows)
                    .lines_of_text(slot)
                    .is_empty())
    }

    fn boxes_skipping_contents_around(&self, slot: NodeSlotId) -> impl Iterator<Item = NodeSlotId> + '_ {
        let parent_of = |slot: NodeSlotId| {
            let parent = self.data(slot).parent.get();
            (!parent.is_invalid()).then_some(parent)
        };
        let first = if self.may_skip_contents && self.slot_is_live(slot) {
            parent_of(slot)
        } else {
            None
        };
        core::iter::successors(first, move |&ancestor| parent_of(ancestor))
            .filter(|&ancestor| self.data(ancestor).skips_contents())
    }

    /// https://drafts.csswg.org/css-contain-2/#relevant-to-the-user
    /// Notes whether `element`, which has content-visibility: auto, is relevant to the user, and lays its box out again
    /// if it starts or stops skipping its contents.
    pub(crate) fn set_element_relevant_to_the_user(&mut self, element: StyleNodeID, relevant: bool) {
        let tables = &mut self.style_node_tables;
        let changed = if relevant {
            tables.elements_relevant_to_the_user.insert(element)
        } else {
            tables.elements_relevant_to_the_user.remove(&element)
        };
        if !changed {
            return;
        }
        let row = self.bound_row(element);
        if row.is_invalid() || !self.slot_is_live(row) {
            return;
        }
        let skips_contents = self.box_skips_contents(row);
        if skips_contents != self.data(row).skips_contents() {
            self.write_shape(row).set_skips_contents(skips_contents);
            self.enroll_node_for_replaced_content_facts_sync_if_eligible(row);
            self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(row);
            self.set_needs_layout_update(row, true);
        }
    }

    /// https://drafts.csswg.org/css-sizing-4/#last-remembered
    /// Has the element of `slot`, a row that has just taken a style with auto in the logical axes `auto_axes`, lose
    /// its last remembered size in the other axes.
    /// NB: An element whose box loses auto in an axis loses its last remembered size in that axis right away, not only
    ///     when the next rendering records sizes. A non-atomic inline box is no box that records or loses one.
    fn forget_last_remembered_size_axes_without_auto(&mut self, slot: NodeSlotId, auto_axes: (bool, bool)) {
        if self.style_node_tables.last_remembered_sizes.is_empty()
            || self.data(slot).generated_for.get() != 0
            || super::node_facts::node_is_fragmented_inline(self.data(slot), self.style_view(slot))
        {
            return;
        }
        let Some(element) = self.dom_node_style_node(slot) else {
            return;
        };
        let Some(size) = self.style_node_tables.last_remembered_sizes.get(&element).copied() else {
            return;
        };
        let kept = size.keeping_axes(auto_axes);
        if kept.is_empty() {
            self.style_node_tables.last_remembered_sizes.remove(&element);
        } else if kept != size {
            self.style_node_tables.last_remembered_sizes.insert(element, kept);
        }
    }

    /// Has the elements of the rows a planned build stamped lose the axes of their last remembered sizes their styles
    /// have no auto in, as installing their styles one by one does.
    pub(crate) fn forget_last_remembered_size_axes_of_planned_rows(&mut self, rows: &[(StyleNodeID, NodeSlotId)]) {
        if self.style_node_tables.last_remembered_sizes.is_empty() {
            return;
        }
        for &(_, slot) in rows {
            if let Some(auto_axes) = self.style_view(slot).map(contain_intrinsic_size_auto_axes) {
                self.forget_last_remembered_size_axes_without_auto(slot, auto_axes);
            }
        }
    }

    /// Keeps the last remembered size of the element of `node`, which leaves the document, until sizes are recorded next.
    /// NB: An element only loses its size at the time ResizeObserver events are determined, so one that is back in the
    ///     document by then still has it, while its identity does not outlive its departure.
    pub(crate) fn keep_last_remembered_size_of_departing_element(&mut self, node: StyleNodeID, element: i64) {
        if let Some(size) = self.last_remembered_size(node) {
            self.style_node_tables
                .last_remembered_sizes_of_departed_elements
                .insert(element, size);
        }
    }

    /// Gives the element that arrives as `node` the last remembered size it left the document with, if that was kept.
    pub(crate) fn take_back_last_remembered_size(&mut self, node: StyleNodeID, element: i64) {
        let sizes = &mut self.style_node_tables.last_remembered_sizes_of_departed_elements;
        if !sizes.is_empty()
            && let Some(size) = sizes.remove(&element)
        {
            self.style_node_tables.last_remembered_sizes.insert(node, size);
        }
    }

    /// Forgets the last remembered size that `element` left the document with. Its layout in the document it moved to
    /// may have it lose that size, which this document is not told of.
    pub(crate) fn forget_last_remembered_size_of_departed_element(&mut self, element: i64) {
        let sizes = &mut self.style_node_tables.last_remembered_sizes_of_departed_elements;
        if !sizes.is_empty() {
            sizes.remove(&element);
        }
    }

    /// Whether an element may record or hold a last remembered size.
    pub(crate) fn may_have_last_remembered_sizes(&self) -> bool {
        !self.rows_remembering_their_size.is_empty() || !self.style_node_tables.last_remembered_sizes.is_empty()
    }

    /// https://drafts.csswg.org/css-sizing-4/#last-remembered
    pub(crate) fn last_remembered_size(&self, element: StyleNodeID) -> Option<LastRememberedSize> {
        let sizes = &self.style_node_tables.last_remembered_sizes;
        if sizes.is_empty() {
            return None;
        }
        sizes.get(&element).copied()
    }

    /// https://drafts.csswg.org/css-sizing-4/#last-remembered
    /// "At the time that ResizeObserver events are determined and delivered, if an element has a auto keyword in
    ///  contain-intrinsic-size property, is capable of being a ResizeObserver target, but does not have size
    ///  containment, record the current inner dimensions of its principal box as its last remembered size.
    ///  At the time that ResizeObserver events are determined and delivered, if an element has a last remembered size
    ///  but does not have auto keyword in contain-intrinsic-size property, remove its last remembered size."
    /// INTEROP: Other engines record the size of a box with size containment too, as long as it does not skip its
    ///          contents, and keep only the axes that have auto.
    /// Forgets which rows enrolled to remember their size until now, as a rendering update whose style update flies
    /// begins: what enrolls rows from then on is what script beside the update did.
    pub(crate) fn forget_rows_enrolled_to_remember_their_size(&mut self) {
        self.rows_enrolled_since_sizes_were_recorded = Default::default();
    }

    /// Records the last remembered sizes, but for the rows that enrolled since the last time, or since a rendering
    /// update whose style update flew began, where `skips_rows_enrolled_since_last_time` is set. Those record their
    /// sizes in the next update.
    pub(crate) fn record_last_remembered_sizes(&mut self, skips_rows_enrolled_since_last_time: bool) {
        use crate::css::css_enums::writing_mode;
        if !self
            .style_node_tables
            .last_remembered_sizes_of_departed_elements
            .is_empty()
        {
            self.style_node_tables.last_remembered_sizes_of_departed_elements = Default::default();
        }
        if !self.may_have_last_remembered_sizes() {
            return;
        }
        // NB: Rows a record skips stay enrolled since the last time, which a rendering update may record more than
        //     once, until a later update records them, or begins to fly.
        let rows_enrolled_since_last_time = if skips_rows_enrolled_since_last_time {
            self.rows_enrolled_since_sizes_were_recorded.clone()
        } else {
            std::mem::take(&mut self.rows_enrolled_since_sizes_were_recorded)
        };
        let auto_axes = contain_intrinsic_size_auto_axes;
        let mut sizes = std::mem::take(&mut self.style_node_tables.last_remembered_sizes);
        // NB: An element without a box keeps its last remembered size whatever its style says, as across display: none.
        let changed: Vec<(StyleNodeID, LastRememberedSize)> = sizes
            .iter()
            .filter_map(|(&element, &size)| {
                let row = self.bound_row(element);
                if row.is_invalid()
                    || super::node_facts::node_is_fragmented_inline(self.data(row), self.style_view(row))
                {
                    return None;
                }
                let style = self.node_style_if_live(row)?;
                let kept = size.keeping_axes(auto_axes(style));
                (kept != size).then_some((element, kept))
            })
            .collect();
        for (element, size) in changed {
            if size.is_empty() {
                sizes.remove(&element);
            } else {
                sizes.insert(element, size);
            }
        }
        for row in self.rows_remembering_their_size.iter().copied() {
            if !self.slot_is_live(row) || self.data(row).generated_for.get() != 0 {
                continue;
            }
            if skips_rows_enrolled_since_last_time && rows_enrolled_since_last_time.contains(&row) {
                continue;
            }
            let (Some(element), Some(style)) = (self.dom_node_style_node(row), self.node_style_if_live(row)) else {
                continue;
            };
            let (inline, block) = auto_axes(style);
            // NB: A non-atomic inline box is no box whose size an element remembers.
            if (!inline && !block) || super::node_facts::node_is_fragmented_inline(self.data(row), Some(style)) {
                continue;
            }
            // NB: A box that skips its contents keeps the size it remembered, which is what it is sized by.
            if self.data(row).skips_contents() {
                continue;
            }
            if !self.paintable_row_is_populated(row) {
                continue;
            }
            let content_size = crate::painting::paintable_geometry::unbroken_content_size(self, row);
            let (inline_size, block_size) = if style.writing_mode() == writing_mode::HORIZONTAL_TB {
                (content_size.width, content_size.height)
            } else {
                (content_size.height, content_size.width)
            };
            sizes.insert(
                element,
                LastRememberedSize {
                    inline_size: inline.then_some(inline_size),
                    block_size: block.then_some(block_size),
                },
            );
        }
        self.style_node_tables.last_remembered_sizes = sizes;
    }

    pub(crate) fn may_have_blending_or_backdrop_filters(&self) -> bool {
        self.may_have_blending_or_backdrop_filters
    }

    /// Whether a row has ever been given a style with `content-visibility: auto`.
    pub(crate) fn may_have_auto_content_visibility(&self) -> bool {
        self.may_have_auto_content_visibility
    }

    pub(crate) fn may_skip_contents(&self) -> bool {
        self.may_skip_contents
    }

    pub(crate) fn may_have_svg_resource_boxes(&self) -> bool {
        self.may_have_svg_resource_boxes
    }

    pub(crate) fn may_have_scroll_snap_areas(&self) -> bool {
        self.may_have_scroll_snap_areas
    }

    /// The node's group payload pointer array, read in place from the
    /// Rust-owned style container that NodeData.style addresses. The node's
    /// retained immutable ComputedValues owns the container, and the pointer
    /// is only replaced between passes, so the array stays valid for as long
    /// as the node occupies its arena slot.
    #[inline]
    pub(crate) fn style_view(&self, id: NodeSlotId) -> Option<ComputedValuesView<'_>> {
        Self::row_style_view(self.data(id))
    }

    #[inline]
    fn row_style_view(data: &NodeData) -> Option<ComputedValuesView<'_>> {
        // SAFETY: The arena pins the style record of each of its rows while the row holds it.
        data.style.get().map(|style| unsafe { style.view() })
    }

    // OPTIMIZATION: The edit invalidates line data at its direct parent and every formatting
    // ancestor. Preserve the structural proof along the same unbounded path as the fragment
    // epoch bumps so each affected inline context can reuse its unchanged line prefix.
    // NB: Bumps can legitimately run while another document's layout pass is on the stack (a
    // parent pass sizing a child navigable's viewport invalidates the child document), so only
    // this arena's own pass may not see one. A bump landing between a run's probe and its store
    // is handled by storing the probe-time validity, which turns it into a fail-safe miss.
    fn invalidate_self_and_ancestors(
        &mut self,
        node: NodeSlotId,
        invalidation: AncestorInvalidation,
        intrinsic_sizes: AncestorIntrinsicSizes,
    ) {
        let data = self.data(node);
        let reset_intrinsic_sizes =
            intrinsic_sizes == AncestorIntrinsicSizes::Reset && super::node_facts::kind_is_box(data.kind.get());
        let ancestor_intrinsic_sizes =
            if reset_intrinsic_sizes && Self::box_contributes_to_no_ancestor_intrinsic_size(data) {
                AncestorIntrinsicSizes::Kept
            } else {
                intrinsic_sizes
            };
        let parent = data.parent.get();
        self.invalidate_one(node, invalidation, reset_intrinsic_sizes);
        self.invalidate_ancestors_for_change_below(parent, invalidation, ancestor_intrinsic_sizes);
    }

    /// Has the next walks go all the way up, as the ancestors reached before are not all the boxes above a change now.
    fn forget_recently_invalidated_ancestors(&mut self) {
        self.recently_invalidated_ancestors = [InvalidatedAncestor::NONE; _];
    }

    pub(super) fn invalidate_ancestors_for_change_below(
        &mut self,
        mut ancestor: NodeSlotId,
        invalidation: AncestorInvalidation,
        mut intrinsic_sizes: AncestorIntrinsicSizes,
    ) {
        while !ancestor.is_invalid() {
            if self.ancestor_is_already_invalidated(ancestor, invalidation, intrinsic_sizes) {
                break;
            }
            ancestor = self.invalidate_ancestor_for_change_below(ancestor, invalidation, &mut intrinsic_sizes);
        }
    }

    /// Whether walks for earlier changes already did everything that a walk for this one would do from `ancestor` up.
    // OPTIMIZATION: Changes tend to arrive together, below the same ancestors. Nothing stores a fragment cache epoch or
    //               a memo entry before the layout stage takes the memo invalidations, and a subtree that moves
    //               meanwhile makes the arena forget these ancestors.
    pub(super) fn ancestor_is_already_invalidated(
        &self,
        ancestor: NodeSlotId,
        invalidation: AncestorInvalidation,
        intrinsic_sizes: AncestorIntrinsicSizes,
    ) -> bool {
        let recent = &self.recently_invalidated_ancestors;
        let recent = recent[ancestor.slot_index() as usize % recent.len()];
        // NB: Line trimming and MathML layout facts, which the walk resets too, are brought up to date before the stage
        //     takes the memo invalidations.
        recent.node == ancestor
            && recent.invalidation >= invalidation
            && recent.intrinsic_sizes >= intrinsic_sizes
            && self.text_box_trim.is_empty()
            && self.math_layout_facts.is_empty()
    }

    /// Invalidates one ancestor and returns its parent. The caller walks on from there, until it reaches the root or an
    /// ancestor that ancestor_is_already_invalidated() answers for. Once a box contains the size change,
    /// ancestors farther up no longer need to reset their intrinsic sizes.
    pub(super) fn invalidate_ancestor_for_change_below(
        &mut self,
        ancestor: NodeSlotId,
        invalidation: AncestorInvalidation,
        intrinsic_sizes: &mut AncestorIntrinsicSizes,
    ) -> NodeSlotId {
        let place = ancestor.slot_index() as usize % self.recently_invalidated_ancestors.len();
        let recent = &mut self.recently_invalidated_ancestors[place];
        if recent.node != ancestor {
            *recent = InvalidatedAncestor {
                node: ancestor,
                ..InvalidatedAncestor::NONE
            };
        }
        recent.invalidation = recent.invalidation.max(invalidation);
        recent.intrinsic_sizes = recent.intrinsic_sizes.max(*intrinsic_sizes);
        let data = self.data(ancestor);
        let reset_intrinsic_sizes =
            *intrinsic_sizes == AncestorIntrinsicSizes::Reset && super::node_facts::kind_is_box(data.kind.get());
        if reset_intrinsic_sizes && Self::content_does_not_size_box(data) {
            *intrinsic_sizes = AncestorIntrinsicSizes::Kept;
        }
        let parent = data.parent.get();
        self.invalidate_one(ancestor, invalidation, reset_intrinsic_sizes);
        parent
    }

    /// Whether a change inside the box leaves the intrinsic sizes of its ancestors as they are.
    /// SVG root elements have intrinsic sizes determined solely by their own attributes (width,
    /// height, viewBox), not by their children.
    fn content_does_not_size_box(data: &NodeData) -> bool {
        data.kind.get() == NodeKind::SVGSVGBox || Self::box_contributes_to_no_ancestor_intrinsic_size(data)
    }

    /// Absolutely positioned elements don't contribute to ancestor intrinsic sizes.
    pub(super) fn box_contributes_to_no_ancestor_intrinsic_size(data: &NodeData) -> bool {
        Self::row_style_view(data).is_some_and(|style| style.is_absolutely_positioned())
    }

    pub(super) fn invalidate_one(
        &mut self,
        node: NodeSlotId,
        invalidation: AncestorInvalidation,
        reset_intrinsic_sizes: bool,
    ) {
        let epoch = self.unpublished_facts_mut(node).fragment_cache_epoch;
        let (next_epoch, wrapped) = epoch.overflowing_add(1);
        *epoch = next_epoch;
        if wrapped {
            self.paintable_rows.invalidate_committed_geometry(node.slot_index());
        }
        assert!(
            !self.layout_pass_is_running(),
            "a node's committed fragments became stale while a layout pass ran"
        );
        // A change below a trimmed box can move the first or last line to another child.
        if self.text_box_trim.contains_key(&node) {
            self.pending_text_box_trim.insert(node);
        }
        if let Some(facts) = self.math_layout_facts.get(&node) {
            self.math_layout_facts.insert(node, MathLayoutFacts::new(facts.kind));
        }
        self.memo_invalidations
            .note_fragment_cache_epoch_bumped(node, next_epoch, invalidation, reset_intrinsic_sizes);
    }

    pub(crate) fn invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(&mut self, node: NodeSlotId) {
        self.invalidate_self_and_ancestors(node, AncestorInvalidation::ContentChange, AncestorIntrinsicSizes::Reset);
    }

    pub(crate) fn invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(&mut self, node: NodeSlotId) {
        self.invalidate_self_and_ancestors(node, AncestorInvalidation::ContentChange, AncestorIntrinsicSizes::Kept);
    }

    /// For a change whose cause resets the intrinsic sizes it moves itself, such as the layout mark that follows a text
    /// change or the style change that refreshes ancestor facts.
    pub(crate) fn invalidate_fragments_of_self_and_ancestors_leaving_intrinsic_sizes_to_its_cause(
        &mut self,
        node: NodeSlotId,
    ) {
        self.invalidate_self_and_ancestors(node, AncestorInvalidation::ContentChange, AncestorIntrinsicSizes::Kept);
    }

    pub(crate) fn insert_child(&mut self, parent: NodeSlotId, child: NodeSlotId, before: NodeSlotId) {
        self.link_child(parent, child, before);
        self.assign_pre_order_labels_to_inserted_subtree(parent, child);
        self.note_layout_subtree_attached(child);
        self.forget_recently_invalidated_ancestors();
        self.note_child_attached(parent, child);
    }

    /// Gives the rows of a planned subtree below `root`, all appended with [`Self::append_planned_child`], what
    /// inserting them one by one would have: pre-order labels between `root`'s and its successor's, and the paint order
    /// damage of the box above them. Every descendant of `root` is planned, and `descendant_count` counts every row the
    /// plan made: those table fixup removed from their lists and the generated items the commit removed are not in the
    /// tree, so `root` has at most that many descendants.
    ///
    /// The labels are the rows' already where [`Self::planned_subtree_pre_order_labels`] answered how to make them for
    /// the build, and the rows took them from their pre-order positions as the arena adopted them: `labels_are_spread`.
    pub(crate) fn finish_planned_subtree(&mut self, root: NodeSlotId, descendant_count: u64, labels_are_spread: bool) {
        let first_child = self.data(root).first_child.get();
        if first_child.is_invalid() {
            return;
        }
        if labels_are_spread {
            debug_assert!(descendant_count >= self.count_nodes_in_layout_subtree(root) - 1);
            #[cfg(debug_assertions)]
            {
                let mut previous = self.node_pre_order_label(root);
                let mut cursor = self.next_node_in_layout_subtree_in_pre_order(root, root);
                while let Some(node) = cursor {
                    debug_assert!(self.node_pre_order_label(node) > previous);
                    previous = self.node_pre_order_label(node);
                    cursor = self.next_node_in_layout_subtree_in_pre_order(root, node);
                }
                debug_assert!(previous < self.pre_order_label_of_subtree_successor(root));
            }
            self.note_new_layout_subtrees_attached([first_child]);
            return;
        }
        let lower = self.node_pre_order_label(root);
        let upper = self.pre_order_label_of_subtree_successor(root);
        let mut ancestor = root;
        let (mut lower, mut upper) = (lower, upper);
        loop {
            let spread = if ancestor == root {
                self.spread_pre_order_labels_evenly_over_counted_descendants(ancestor, descendant_count, lower, upper)
            } else {
                self.spread_pre_order_labels_evenly_over_descendants(ancestor, lower, upper)
            };
            if spread {
                break;
            }
            let ancestor_parent = self.data(ancestor).parent.get();
            if ancestor_parent.is_invalid() {
                self.set_node_pre_order_label(ancestor, 0);
                let spread_succeeded = self.spread_pre_order_labels_evenly_over_descendants(ancestor, 0, u64::MAX);
                assert!(spread_succeeded, "pre-order label space exhausted");
                break;
            }
            ancestor = ancestor_parent;
            lower = self.node_pre_order_label(ancestor);
            upper = self.pre_order_label_of_subtree_successor(ancestor);
        }
        // NB: Every row of the subtree is new, so none is populated and all of them share the box whose paint order
        //     the first of them damages.
        self.note_new_layout_subtrees_attached([first_child]);
    }

    fn note_child_attached(&mut self, parent: NodeSlotId, child: NodeSlotId) {
        self.note_child_attached_with(parent, child, true, true, true, true);
    }

    /// As [`Self::note_child_attached`], for a child whose style may or may not establish a containing block for
    /// positioned boxes and be absolutely positioned itself, as the build knows it already. A child known not to is
    /// not asked again.
    fn note_child_attached_with(
        &mut self,
        parent: NodeSlotId,
        child: NodeSlotId,
        may_establish_positioning_containing_blocks: bool,
        may_be_absolutely_positioned: bool,
        children_are_attached: bool,
        parent_may_be_seen_by_layout: bool,
    ) {
        if parent_may_be_seen_by_layout {
            self.note_children_attached_to_built_parent(parent);
        }
        self.derive_facts_of_attached_node_with(
            child,
            may_establish_positioning_containing_blocks,
            may_be_absolutely_positioned,
            children_are_attached,
        );
    }

    /// Notes what attaching children to `parent`, a box a layout pass may have seen, changes for the boxes above.
    pub(super) fn note_children_attached_to_built_parent(&mut self, parent: NodeSlotId) {
        // OPTIMIZATION: A parent in a slot the arena grew by since the layout stage last took the memo invalidations
        //               was made since: no layout pass has seen it, so the stage's memos hold no entry of it and
        //               nothing holds its fragment cache epoch. Linking it into the tree notes, or noted, the change
        //               for the boxes above it, so a tree build pays for the boxes above a subtree it makes once, not
        //               once per box in it.
        if parent.slot_index() < self.slots_when_memo_invalidations_were_taken {
            // NB: The list's change marks the parent for layout, which resets its intrinsic sizes.
            self.invalidate_self_and_ancestors(
                parent,
                AncestorInvalidation::ChildListChange,
                AncestorIntrinsicSizes::Kept,
            );
        }
    }

    fn link_child(&mut self, parent: NodeSlotId, child: NodeSlotId, before: NodeSlotId) {
        assert_ne!(parent, child, "a layout node cannot become its own child");
        let parent_data = self.data(parent);
        let child_data = self.data(child);

        let child_parent = child_data.parent.get();
        let child_previous_sibling = child_data.previous_sibling.get();
        let child_next_sibling = child_data.next_sibling.get();
        assert!(
            child_parent.is_invalid(),
            "inserted layout node is still linked to a parent"
        );
        assert!(
            child_previous_sibling.is_invalid(),
            "inserted layout node is still linked to a previous sibling"
        );
        assert!(
            child_next_sibling.is_invalid(),
            "inserted layout node is still linked to a next sibling"
        );
        debug_assert_eq!(
            parent_data.first_child.get().is_invalid(),
            parent_data.last_child.get().is_invalid(),
            "layout node child list endpoints disagree"
        );

        #[cfg(debug_assertions)]
        {
            let mut ancestor = parent;
            while !ancestor.is_invalid() {
                assert_ne!(ancestor, child, "layout node insertion would create a cycle");
                ancestor = self.data(ancestor).parent.get();
            }
        }

        let previous = if before.is_invalid() {
            parent_data.last_child.get()
        } else {
            assert_ne!(before, child, "a layout node cannot be inserted before itself");
            let before_data = self.data(before);
            assert_eq!(
                before_data.parent.get(),
                parent,
                "insertion reference is not a child of the parent"
            );
            before_data.previous_sibling.get()
        };

        let mut child_data = self.write_shape(child);
        child_data.set_parent(parent);
        child_data.set_previous_sibling(previous);
        child_data.set_next_sibling(before);
        if previous.is_invalid() {
            self.write_shape(parent).set_first_child(child);
        } else {
            self.write_shape(previous).set_next_sibling(child);
        }
        if before.is_invalid() {
            self.write_shape(parent).set_last_child(child);
        } else {
            self.write_shape(before).set_previous_sibling(child);
        }
        self.refresh_fieldset_scroll_flags(parent, child);
    }

    pub(crate) fn remove_child(&mut self, parent: NodeSlotId, child: NodeSlotId) {
        if self.paintable_row_count() > 0 {
            self.note_enclosing_paint_order_change(child);
        }
        self.unlink_child(parent, child);
        self.invalidate_self_and_ancestors(
            parent,
            AncestorInvalidation::ChildListChange,
            AncestorIntrinsicSizes::Reset,
        );
    }

    fn unlink_child(&mut self, parent: NodeSlotId, child: NodeSlotId) {
        let child_data = self.data(child);
        let child_parent = child_data.parent.get();
        assert_eq!(child_parent, parent, "removed layout node is not a child of the parent");
        let previous = child_data.previous_sibling.get();
        let next = child_data.next_sibling.get();

        if previous.is_invalid() {
            let first_child = self.data(parent).first_child.get();
            assert_eq!(first_child, child, "layout node child list lost its first child");
            self.write_shape(parent).set_first_child(next);
        } else {
            let previous_next_sibling = self.data(previous).next_sibling.get();
            assert_eq!(
                previous_next_sibling, child,
                "layout node sibling chain is inconsistent"
            );
            self.write_shape(previous).set_next_sibling(next);
        }

        if next.is_invalid() {
            let last_child = self.data(parent).last_child.get();
            assert_eq!(last_child, child, "layout node child list lost its last child");
            self.write_shape(parent).set_last_child(previous);
        } else {
            let next_previous_sibling = self.data(next).previous_sibling.get();
            assert_eq!(
                next_previous_sibling, child,
                "layout node sibling chain is inconsistent"
            );
            self.write_shape(next).set_previous_sibling(previous);
        }

        let mut child_data = self.write_shape(child);
        child_data.set_parent(NodeSlotId::INVALID);
        child_data.set_previous_sibling(NodeSlotId::INVALID);
        child_data.set_next_sibling(NodeSlotId::INVALID);
        self.refresh_fieldset_scroll_flags(parent, child);
    }

    pub(crate) fn paint_state(&self) -> &crate::painting::paint_state::PaintState {
        &self.paint_state
    }

    pub(crate) fn paint_state_mut(&mut self) -> &mut crate::painting::paint_state::PaintState {
        &mut self.paint_state
    }

    // Freeing a slot resets its row to the default generation of zero.
    // The row itself tells us whether the slot is occupied and still holds
    // this node, without a separate lookup in the slot metadata.
    #[inline]
    pub(crate) fn node_data_if_live(&self, id: NodeSlotId) -> Option<&NodeData> {
        let data = self.slot_data(id)?;
        let generation = data.slot_generation.get();
        (generation != 0 && generation == id.generation()).then_some(data)
    }

    pub(crate) fn note_inline_box_lifted_out_of(&mut self, node: NodeSlotId, inline_box: Option<NodeSlotId>) {
        let lifted = &mut self.inline_boxes_lifted_out_of;
        match inline_box {
            Some(inline_box) => {
                lifted.insert(node, inline_box);
            }
            None => {
                lifted.remove(&node);
            }
        }
    }

    pub(crate) fn inline_box_lifted_out_of(&self, node: NodeSlotId) -> Option<NodeSlotId> {
        self.inline_boxes_lifted_out_of
            .get(&node)
            .copied()
            .filter(|&inline_box| self.slot_is_live(inline_box))
    }

    pub(crate) fn slot_capacity(&self) -> usize {
        self.slot_metadata.len()
    }

    /// The live node in the slot at `index`, if there is one.
    pub(crate) fn live_slot_at(&self, index: u32) -> Option<NodeSlotId> {
        self.slot_metadata
            .get(index as usize)
            .filter(|metadata| metadata.occupied())
            .map(|metadata| NodeSlotId::new(index, metadata.generation))
    }

    pub(crate) fn slot_is_live(&self, id: NodeSlotId) -> bool {
        if id.is_invalid() {
            return false;
        }
        self.slot_metadata
            .get(id.slot_index() as usize)
            .is_some_and(|metadata| metadata.occupied() && metadata.generation == id.generation())
    }

    pub(crate) fn enroll_text_children_for_content_sync(&mut self, parent: NodeSlotId) {
        let mut child = self.data(parent).first_child.get();
        while !child.is_invalid() {
            let data = self.data(child);
            let (is_text, next_sibling) = (
                crate::layout::node_facts::kind_is_text(data.kind.get()),
                data.next_sibling.get(),
            );
            if is_text {
                self.enroll_text_node_for_content_sync(child);
            }
            child = next_sibling;
        }
    }

    pub(crate) fn live_slot_count(&self) -> u32 {
        self.live_count
    }

    pub(crate) fn node_flags(&self, id: NodeSlotId) -> u32 {
        self.data(id).flags.get()
    }

    /// Owes the host `id`'s image resources once the layout update the running build is part of
    /// is over. An image box that owns its image's provider has no image until then.
    pub(crate) fn owe_image_resources(&mut self, id: NodeSlotId, owed: OwedImageResources) {
        if owed.owns_provider() {
            self.await_owned_image_provider(id);
        }
        self.image_resources_owed_to_host.push((id, owed));
    }

    /// Notes that `id`, an image box that owns the provider of its image, has no image until the host hands it the
    /// provider it is owed.
    pub(crate) fn await_owned_image_provider(&mut self, id: NodeSlotId) {
        self.owned_image_providers.insert(id, OwnedImageProvider::Awaited);
        self.enroll_node_for_replaced_content_facts_sync(id);
    }

    /// The image resources the finished builds owe the host, in the order they came to owe them.
    /// A later build can free a row, so whoever pays them asks whether it is live first.
    pub(crate) fn take_image_resources_owed_to_host(&mut self) -> OwedImageResourcesList {
        std::mem::take(&mut self.image_resources_owed_to_host)
    }

    /// Where `id` stands with the provider of its image, if it is an image box that owns one.
    pub(crate) fn owned_image_provider(&self, id: NodeSlotId) -> Option<OwnedImageProvider> {
        self.owned_image_providers.get(&id).copied()
    }

    /// Notes that the host is about to hand `id` the provider it owns, if it was waiting for one.
    pub(crate) fn note_owned_provider_handed_over(&mut self, id: NodeSlotId) {
        if let Some(provider) = self.owned_image_providers.get_mut(&id) {
            *provider = OwnedImageProvider::HandedOver;
            self.enroll_node_for_replaced_content_facts_sync(id);
        }
    }

    /// Notes that the running build gave the scroll container `id` a style, which decides whether
    /// scroll snapping happens in it once the build is over.
    pub(crate) fn note_built_scroll_container(&mut self, id: NodeSlotId) {
        self.built_scroll_containers.push(id);
    }

    /// The scroll containers the build that is over gave a style, for the document's scroll snap
    /// bookkeeping, each with whether it is a scroll snap container, which the viewport's answer
    /// needs the root element's box for. A row the build freed again is left out. Where no box was
    /// ever given a scroll snap type, none of them snaps, and the document has no snapped areas for
    /// them to forget, so it takes none.
    pub(crate) fn take_built_scroll_containers(&mut self) -> Vec<super::formatting_context::BuiltScrollContainer> {
        let mut built = std::mem::take(&mut self.built_scroll_containers);
        if !self.may_have_scroll_snap_areas {
            built.clear();
            self.built_scroll_containers = built;
            return Vec::new();
        }
        let taken = built
            .drain(..)
            .filter(|&slot| self.slot_is_live(slot))
            .map(|slot| {
                let axes = crate::painting::scroll_snap::snap_axes_of_scroll_container(self, slot);
                super::formatting_context::BuiltScrollContainer {
                    slot,
                    is_scroll_snap_container: axes.x || axes.y,
                }
            })
            .collect();
        self.built_scroll_containers = built;
        taken
    }

    /// The rendered range of a fragment has several boundaries in the same text.
    pub(super) fn dom_offset_mapper(&self, id: NodeSlotId) -> impl Fn(usize, RenderedTextBoundary) -> usize + '_ {
        let text = self
            .node_kind_if_live(id)
            .is_some_and(super::node_facts::kind_is_text)
            .then(|| {
                self.text_content(id)
                    .expect("text must be published before mapping rendered offsets")
            });
        move |offset, boundary| {
            text.map_or(offset, |content| {
                content.dom_offset_for_rendered_text_offset(offset, boundary)
            })
        }
    }

    fn data_mut(&mut self, index: u32) -> &mut NodeData {
        self.shape_writes.note_identity();
        let index = index as usize;
        let chunk = self
            .chunks
            .get_mut(index / SLOTS_PER_CHUNK)
            .expect("invalid layout node arena slot ID");
        chunk.slot_mut(index / SLOTS_PER_CHUNK, index % SLOTS_PER_CHUNK, &mut self.shape_writes)
    }

    fn metadata_mut(&mut self, index: u32) -> &mut SlotMetadata {
        self.slot_metadata
            .get_mut(index as usize)
            .expect("invalid layout node arena slot ID")
    }
}

impl<'a> crate::painting::paint_read::PaintRow<'a> for &'a NodeData {
    fn is_rendered_legend(self) -> bool {
        NodeData::is_rendered_legend(self)
    }

    fn skips_contents(self) -> bool {
        NodeData::skips_contents(self)
    }

    fn generated_for(self) -> u8 {
        self.generated_for.get()
    }

    fn dom_paint_facts(self) -> u8 {
        self.dom_paint_facts.get()
    }

    fn compositor_animation_frame_kinds(self) -> u8 {
        self.compositor_animation_frame_kinds.get()
    }

    fn parent(self) -> NodeSlotId {
        self.parent.get()
    }

    fn first_child(self) -> NodeSlotId {
        self.first_child.get()
    }

    fn next_sibling(self) -> NodeSlotId {
        self.next_sibling.get()
    }

    fn style(self) -> Option<ComputedValuesView<'a>> {
        LayoutNodeArena::row_style_view(self)
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct NodeAllocation {
    pub(crate) slot: NodeSlotId,
}

pub(crate) fn set_node_needs_compositor_animation_frame(
    host: &DocumentHost,
    id: NodeSlotId,
    kind: super::node_data::CompositorAnimationFrameKind,
    value: bool,
) {
    queue(
        host,
        LayoutChange::SetNodeNeedsCompositorAnimationFrame { node: id, kind, value },
    );
}

/// Prepares `row` for leaving the layout tree. A detached box is read until its row is freed, so
/// the host pins its style record, and its paint cache is cleaned now rather than through the
/// journal, which would resolve the node's identity after a replacement row was bound. The image
/// observers the row holds are dropped, and the image provider it owns is told.
pub(crate) fn prepare_row_for_detach(host_calls: HostCalls<'_>, arena: &mut LayoutNodeArena, row: NodeSlotId) {
    host_calls.row_detached(row, arena.prepare_detached_row(row));
}

/// The host half of a row leaving the layout tree: the style images it holds are dropped, and
/// the image provider it owns is told.
pub(crate) fn tell_host_of_row_detach(main_thread: &MainThread, row: NodeSlotId, kind: NodeKind) {
    let Some(host_tables) = main_thread.host_tables() else {
        return;
    };
    if super::tree_builder::node_kind_is_node_with_style(kind) {
        host_tables.drop_style_images(row);
    }
    if kind == NodeKind::ImageBox {
        host_tables.tell_owned_image_provider_of_detach(row);
    }
}

/// Prepares every row of the subtree `root` heads for leaving the layout tree, in pre-order.
pub(crate) fn prepare_subtree_for_detach(host_calls: HostCalls<'_>, arena: &mut LayoutNodeArena, root: NodeSlotId) {
    let mut rows = Vec::new();
    arena.for_each_node_in_layout_subtree_in_pre_order(root, |row| rows.push(row));
    for row in rows {
        prepare_row_for_detach(host_calls, arena, row);
    }
}

/// Whether the layout of `host`'s document is up to date, where the host knows it without asking and no frame brings
/// layout the host waits for.
fn known_layout_is_up_to_date(host: &DocumentHost, _: &crate::render_state::NoFrameInFlight) -> Option<bool> {
    let up_to_date = host.known_layout_up_to_date_unless_built()?;
    Some(up_to_date && !host.read_marks(super::tree_update_marks::LayoutTreeUpdateMarks::need_build))
}

/// Whether the layout of `host`'s document is up to date.
pub(crate) fn layout_is_up_to_date(host: &DocumentHost) -> bool {
    // A frame in flight, or a round that flew and is not paid yet, brings layout the host waits for. The document's
    // layout tree update marks are the frame's, so they are read only once no frame holds them.
    let Some(here) = host.layout_waits_for_no_frame() else {
        return false;
    };
    if let Some(up_to_date) = known_layout_is_up_to_date(host, &here) {
        return up_to_date;
    }
    host.ask(here, |state| state.arena_mut().layout_is_up_to_date(false))
}

/// What the host knows, without asking, keeps the layout of `host`'s document from being up to date, if anything.
pub(crate) fn known_layout_staleness(host: &DocumentHost) -> KnownLayoutStaleness {
    let Some(here) = host.layout_waits_for_no_frame() else {
        return KnownLayoutStaleness::FrameInFlight;
    };
    match known_layout_is_up_to_date(host, &here) {
        Some(false) if host.known_layout_up_to_date_unless_built() == Some(true) => {
            KnownLayoutStaleness::LayoutTreeNeedsBuild
        }
        Some(false) => KnownLayoutStaleness::LayoutOutOfDate,
        _ => KnownLayoutStaleness::NoneKnown,
    }
}

/// Refreshes text content, replaced-content facts and line trimming ahead of a pass that caches them.
pub(crate) fn sync_enrolled_content_for_layout(arena: &mut LayoutNodeArena) {
    // A built row can already have been rendered or enrolled individually. In either
    // case ensure_text_content sees the up-to-date key after the first sync.
    let built = arena.built_text_rows_awaiting_sync.take_rows();
    let enrolled: Vec<_> = arena.text_nodes_enrolled_for_content_sync.iter().copied().collect();
    for node in enrolled.into_iter().chain(built) {
        let Some(row) = arena.node_data_if_live(node) else {
            continue;
        };
        if row.parent.get().is_invalid() {
            // Detached nodes need to wait for a parent to supply their style.
            if arena.text_content_needs_sync(node) {
                arena.enroll_text_node_for_content_sync(node);
            }
            continue;
        }
        super::rendered_text::ensure_text_content(arena, node);
    }
    arena.sync_enrolled_replaced_content_facts();
    if !arena.pending_text_box_trim.is_empty() {
        arena.sync_text_box_trim();
    }
}

const _: () = {
    const fn assert_sync<T: Sync>() {}
    assert_sync::<StyleNodeTables>();
    assert_sync::<BoundRows>();
    assert_sync::<RowsByStyleNode>();
    assert_sync::<TextSlots>();
    assert_sync::<super::memo_invalidations::MemoInvalidations>();
    assert_sync::<super::tree_update_marks::LayoutTreeUpdateMarks>();
    assert_sync::<super::trace::TraceRecord>();
    assert_sync::<crate::painting::svg_paint_resources::SvgPaintResources>();
};

/// The [`AncestorFact`]s of the row `data` under the row `parent_data`, whose style is `parent_style` and which lays its
/// children out with the MathML layout `parent_math_layout_kind` answers.
pub(crate) fn ancestor_facts_under_parent(
    data: &NodeData,
    parent_data: &NodeData,
    parent_style: Option<ComputedValuesView<'_>>,
    parent_math_layout_kind: impl FnOnce() -> super::math_formatting_context::MathLayoutKind,
) -> u8 {
    let child_is_anonymous = super::node_facts::has_flag(data, NodeFlag::Anonymous);
    ancestor_facts_of_children(parent_data, parent_style, parent_math_layout_kind, child_is_anonymous)
}

/// The [`AncestorFact`]s of every child of the row `parent_data` that is anonymous as `child_is_anonymous` says, as
/// [`ancestor_facts_under_parent`] answers them: they depend on nothing else of the child.
pub(crate) fn ancestor_facts_of_children(
    parent_data: &NodeData,
    parent_style: Option<ComputedValuesView<'_>>,
    parent_math_layout_kind: impl FnOnce() -> super::math_formatting_context::MathLayoutKind,
    child_is_anonymous: bool,
) -> u8 {
    let mut facts = 0;
    if super::node_facts::node_is_flex_or_grid_container(parent_style) {
        facts |= AncestorFact::ParentIsFlexOrGridContainer as u8;
    }
    if parent_style.is_some_and(|style| super::node_facts::node_lays_out_in_columns(parent_data, style)) {
        facts |= AncestorFact::ParentLaysOutInColumns as u8 | AncestorFact::InsideMulticolContainer as u8;
    }
    facts |= parent_data.ancestor_facts & AncestorFact::InsideMulticolContainer as u8;
    if parent_style.is_some_and(|style| {
        let display = style.display();
        if display.is_table_cell() {
            return parent_math_layout_kind() == super::math_formatting_context::MathLayoutKind::Mtd;
        }
        display.is_math_inside() && parent_math_layout_kind().uses_math_layout()
    }) {
        facts |= AncestorFact::ParentUsesMathLayout as u8;
    }
    if parent_style.is_none_or(|style| {
        !style.is_floating() && (style.display().is_flow_inside() || style.display().is_flow_root_inside())
    }) {
        facts |= AncestorFact::ParentIsUnfloatedFlowContainer as u8;
    }
    if child_is_anonymous {
        // The contents of a box that uses button layout are wrapped only when its display is neither flex nor grid,
        // as wrap_button_contents_if_needed() does it. A flex or grid button's anonymous child is a flex or grid item.
        if super::node_facts::has_flag(parent_data, NodeFlag::UsesButtonLayout)
            && !parent_style.is_some_and(|style| style.display().is_grid_inside() || style.display().is_flex_inside())
        {
            facts |= AncestorFact::IsAnonymousButtonContentWrapper as u8;
        }
        if super::node_facts::has_ancestor_fact(parent_data, AncestorFact::IsAnonymousButtonContentWrapper) {
            facts |= AncestorFact::IsAnonymousButtonContentBox as u8;
        }
        let inherits_text_overflow_ellipsis = if super::node_facts::has_flag(parent_data, NodeFlag::Anonymous) {
            super::node_facts::has_ancestor_fact(parent_data, AncestorFact::InheritsTextOverflowEllipsis)
        } else {
            super::node_facts::node_applies_text_overflow_ellipsis(parent_style)
        };
        if inherits_text_overflow_ellipsis {
            facts |= AncestorFact::InheritsTextOverflowEllipsis as u8;
        }
    }
    facts
}

/// The item flag the row `data`, whose style is `style`, takes under the row `parent_data`, whose style is
/// `parent_style`, or `None` for a row that is no box and keeps the flags it has. A box is a flex or grid item exactly
/// when its parent lays it out as one, as its parent's run would: an in-flow box that is not an anonymous run of
/// collapsible whitespace. `parent_writing_mode` answers the writing mode of the parent's parent.
pub(crate) fn flex_or_grid_item_flag(
    data: &NodeData,
    style: Option<ComputedValuesView<'_>>,
    parent_data: &NodeData,
    parent_style: Option<ComputedValuesView<'_>>,
    may_be_absolutely_positioned: bool,
    parent_writing_mode: impl FnOnce() -> Option<u8>,
    may_be_anonymous_run_of_collapsible_whitespace: impl FnOnce() -> bool,
) -> Option<Option<NodeFlag>> {
    if !super::node_facts::kind_is_box(data.kind.get()) {
        return None;
    }
    if super::node_facts::kind_is_svg_resource_box(data.kind.get()) {
        return Some(None);
    }
    Some(flex_or_grid_item_flag_of_child(
        item_flag_of_children(parent_data, parent_style, parent_writing_mode),
        style,
        may_be_absolutely_positioned,
        may_be_anonymous_run_of_collapsible_whitespace,
    ))
}

/// The item flag the row `parent_data`, whose style is `parent_style`, gives the boxes among its children that it lays
/// out as items, see [`flex_or_grid_item_flag`].
pub(crate) fn item_flag_of_children(
    parent_data: &NodeData,
    parent_style: Option<ComputedValuesView<'_>>,
    parent_writing_mode: impl FnOnce() -> Option<u8>,
) -> Option<NodeFlag> {
    if !super::node_facts::node_is_flex_or_grid_container(parent_style) {
        return None;
    }
    match super::formatting_context::formatting_context_type_created_by_node_data(
        parent_data,
        parent_style,
        super::node_facts::has_ancestor_fact(parent_data, AncestorFact::ParentIsFlexOrGridContainer),
        parent_writing_mode,
        || false,
    ) {
        Some(super::formatting_context::FormattingContextType::Flex) => Some(NodeFlag::IsFlexItem),
        Some(super::formatting_context::FormattingContextType::Grid) => Some(NodeFlag::IsGridItem),
        _ => None,
    }
}

/// The item flag a box whose style is `style` takes among the children of a parent that gives its items
/// `children_item_flag` (see [`item_flag_of_children`]), as [`flex_or_grid_item_flag`] answers it for a box.
pub(crate) fn flex_or_grid_item_flag_of_child(
    children_item_flag: Option<NodeFlag>,
    style: Option<ComputedValuesView<'_>>,
    may_be_absolutely_positioned: bool,
    may_be_anonymous_run_of_collapsible_whitespace: impl FnOnce() -> bool,
) -> Option<NodeFlag> {
    children_item_flag.filter(|_| {
        !(may_be_absolutely_positioned && style.is_some_and(|style| style.is_absolutely_positioned()))
            && !may_be_anonymous_run_of_collapsible_whitespace()
    })
}

/// Whether the row `data`, with children of the kinds `children` names, each with whether its text is ASCII
/// whitespace where that is known yet, is an anonymous box holding only text that is ASCII whitespace.
pub(crate) fn anonymous_box_may_be_run_of_collapsible_whitespace(
    data: &NodeData,
    mut children: impl Iterator<Item = (NodeKind, Option<bool>)>,
) -> bool {
    if !super::node_facts::has_flag(data, NodeFlag::Anonymous) || data.generated_for.get() != 0 {
        return false;
    }
    children.all(|(kind, is_whitespace)| super::node_facts::kind_is_text(kind) && is_whitespace != Some(false))
}

#[cfg(test)]
mod tests {

    use crate::layout::AxisEdge;
    use crate::layout::abspos_inputs::{
        AbsposAxisAlignment, AbsposAxisMode, AbsposContainingBlockInfo, AbsposLayoutInputs, AxisPlacement,
        StaticPositionRect,
    };
    use crate::layout::layout_node_arena::{
        Chunk, DerivedStyleRecord, IntrinsicBlockSizeMeasurement, IntrinsicInlineSizeMeasurement,
        IntrinsicMeasurementDependencies, IntrinsicSizeCacheKey, LayoutNodeArena, SLOTS_PER_CHUNK,
    };
    use crate::layout::node_data::{NodeConstructionFacts, NodeFlag, NodeKind, NodeSlotId};
    use crate::layout::{CssPixels, fragment_tree};
    use crate::painting::paint_read::{GeometryRead, PaintRead};

    fn test_construction_facts() -> NodeConstructionFacts {
        test_construction_facts_with_kind(NodeKind::Box)
    }

    fn test_anonymous_construction_facts() -> NodeConstructionFacts {
        NodeConstructionFacts {
            is_anonymous: true,
            ..test_construction_facts()
        }
    }

    fn test_construction_facts_with_kind(kind: NodeKind) -> NodeConstructionFacts {
        NodeConstructionFacts {
            kind,
            is_anonymous: false,
            is_html_input_element: false,
            is_html_html_element: false,
            is_document_element: false,
            is_in_user_agent_shadow_tree: false,
            uses_button_layout: false,
            is_editing_host: false,
            is_body: false,
            dom_paint_facts: 0,
            style_node: 0,
        }
    }

    #[test]
    fn published_bound_rows_stay_as_they_were_while_the_rows_rebind() {
        let element = super::StyleNodeID::from_raw(7).unwrap();
        let mut rows = super::BoundRows::default();
        let first = NodeSlotId::new(3, 1);
        assert_eq!(rows.set_row(element, first), NodeSlotId::INVALID);
        rows.set_pseudo_element_row(element, 1, NodeSlotId::new(4, 1));
        rows.set_viewport_row(NodeSlotId::new(5, 1));
        let version = rows.version();
        let published = rows.publish();
        assert_eq!(rows.version(), version, "publishing writes nothing");
        assert_eq!(rows.set_row(element, NodeSlotId::new(6, 1)), first);
        rows.set_pseudo_element_row(element, 1, NodeSlotId::INVALID);
        assert_ne!(rows.version(), version);
        assert_eq!(published.row(element), first);
        assert_eq!(published.pseudo_element_row(element, 1), NodeSlotId::new(4, 1));
        assert_eq!(published.viewport_row(), NodeSlotId::new(5, 1));
        assert_eq!(rows.publish().pseudo_element_row(element, 1), NodeSlotId::INVALID);
    }

    #[test]
    fn a_retired_style_node_leaves_every_row_carrying_it() {
        use crate::css::style::tree::StyleNodeID;
        // The rows name their generators, whose unique node ids the style mirror answers for.
        let mut engine = crate::css::style::StyleEngine::new();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let style_node = StyleNodeID::element(3);
        let rows = [(); 3].map(|()| {
            arena.allocate(NodeConstructionFacts {
                style_node: style_node.raw(),
                ..test_construction_facts()
            })
        });
        let generated = arena.allocate(test_anonymous_construction_facts());
        arena.set_node_generated_for(generated, 1, Some(style_node));
        assert!(rows.iter().all(|row| arena.node_style_node(*row) == Some(style_node)));

        arena
            .free_subtree(rows[1])
            .tell_host(&crate::stage::MainThread::for_test());
        arena.forget_style_node(style_node);
        assert_eq!(arena.node_style_node(rows[0]), None);
        assert_eq!(arena.node_style_node(rows[2]), None);
        assert_eq!(arena.node_style_node(generated), None);

        for row in [rows[0], rows[2], generated] {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        }
    }

    #[test]
    fn a_retired_shadow_host_takes_its_tree_scopes_anchor_names_with_it() {
        use crate::css::style::tree::StyleNodeID;
        let mut arena = LayoutNodeArena::new();
        let host = StyleNodeID::element(4);
        let anchor_in_shadow_tree = StyleNodeID::element(5);
        let anchor_in_document = StyleNodeID::element(6);
        let name = 0x1000;
        use super::super::layout_changes::AnchorChange;
        arena.change_anchor_name(Some(host), name, AnchorChange::Add(anchor_in_shadow_tree));
        arena.change_anchor_name(None, name, AnchorChange::Add(anchor_in_document));

        arena.forget_style_node(host);
        // Whatever element is issued the identity next hosts no names it did not register.
        let names = &arena.style_node_tables.anchor_name_elements;
        assert!(!names.contains_key(&Some(host)));
        assert_eq!(
            arena.last_element_with_anchor_name(None, name, |_| true),
            Some(anchor_in_document)
        );

        arena.change_anchor_name(None, name, AnchorChange::Remove(anchor_in_document));
        assert!(arena.style_node_tables.anchor_name_elements.is_empty());
    }

    #[test]
    fn an_anchor_name_answers_the_last_acceptable_element_of_its_tree_scope() {
        use crate::css::style::tree::StyleNodeID;
        let mut arena = LayoutNodeArena::new();
        let [first, second, third] = [7, 8, 9].map(StyleNodeID::element);
        let name = 0x2000;
        use super::super::layout_changes::AnchorChange;
        let other = name + 1;
        for id in [third, first, second] {
            arena.change_anchor_name(None, name, AnchorChange::Add(id));
        }
        for id in [second, first] {
            arena.change_anchor_name(None, other, AnchorChange::Add(id));
        }
        let names = &arena.style_node_tables.anchor_name_elements[&None];
        let preorder = [first, second, third]
            .into_iter()
            .chain(std::iter::once_with(|| panic!("walked past the last anchor")));
        super::order_anchor_names(&arena.style_node_tables.anchor_name_elements, preorder);
        assert_eq!(arena.last_element_with_anchor_name(None, other, |_| true), Some(second));
        assert_eq!(arena.last_element_with_anchor_name(None, name, |_| true), Some(third));
        assert_eq!(
            arena.last_element_with_anchor_name(None, name, |&element| element != third),
            Some(second)
        );
        assert_eq!(arena.last_element_with_anchor_name(Some(first), name, |_| true), None);
        assert_eq!(arena.last_element_with_anchor_name(None, name + 2, |_| true), None);
        let snapshot = names.clone();
        arena.change_anchor_name(None, other, AnchorChange::Add(third));
        let names = &arena.style_node_tables.anchor_name_elements[&None];
        assert!(std::sync::Arc::ptr_eq(&snapshot[&name], &names[&name]));
        assert!(names[&other].ordered.get().is_none());
        assert_eq!(arena.last_element_with_anchor_name(None, name, |_| true), Some(third));
        for id in [second, third] {
            arena.change_anchor_name(None, name, AnchorChange::Remove(id));
        }
        assert_eq!(arena.last_element_with_anchor_name(None, name, |_| true), Some(first));
    }

    thread_local! {
        pub(super) static ANCHOR_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static ANCHOR_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static ANCHOR_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn bulk_anchor_edits_defer_ordering_to_one_document_walk_on_lookup() {
        use super::super::layout_changes::AnchorChange;
        use crate::css::style::input_types::TreeRelations;
        use crate::css::style::tree::{StyleNodeID, TreeScopeID};
        use crate::css::style::{StyleEngine, StyleEngineHandle};

        let mut engine = StyleEngine::new();
        let mut raw = [0; 1025];
        engine.allocate_style_nodes(&mut raw);
        let nodes = raw.map(|id| StyleNodeID::from_raw(id).unwrap());
        let detached = TreeRelations::detached(TreeScopeID::DOCUMENT);
        engine.record_tree_delta(nodes[0], None, Some(detached));
        let mut previous = None;
        for &node in &nodes[1..] {
            let links = TreeRelations {
                parent: Some(nodes[0]),
                previous_element_sibling: previous,
                ..detached
            };
            engine.record_tree_delta(node, None, Some(links));
            previous = Some(node);
        }
        let transaction = engine.take_transaction();
        engine.release_transaction(transaction);
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(StyleEngineHandle::from_raw(&raw mut engine));

        let work = || (ANCHOR_COMPARISONS.take(), ANCHOR_WALKS.take(), ANCHOR_VISITS.take());
        work();
        for (scope, name) in [(None, 1), (Some(nodes[0]), 2)] {
            for &node in nodes[1..].iter().rev() {
                arena.change_anchor_name(scope, name, AnchorChange::Add(node));
            }
            for &node in nodes[1..].iter().step_by(2) {
                arena.change_anchor_name(scope, name, AnchorChange::Remove(node));
            }
        }
        assert_eq!(work(), (0, 0, 0));
        assert_eq!(
            arena.last_element_with_anchor_name(None, 1, |_| true),
            nodes.last().copied()
        );
        assert_eq!(work(), (0, 1, nodes.len()));
        for (scope, name) in [(None, 1), (Some(nodes[0]), 2)] {
            assert_eq!(
                arena.last_element_with_anchor_name(scope, name, |_| true),
                nodes.last().copied()
            );
        }
        assert_eq!(work(), (0, 0, 0));
        arena.set_style_engine(StyleEngineHandle::null());
    }

    #[test]
    fn a_sparse_anchor_edit_reuses_the_order_of_the_other_members() {
        use super::super::layout_changes::AnchorChange;
        use crate::css::style::tree::StyleNodeID;
        let mut arena = LayoutNodeArena::new();
        let name = 0x2000;
        let [first, second, third] = [9, 7, 8].map(StyleNodeID::element);
        for id in [third, second, first] {
            arena.change_anchor_name(None, name, AnchorChange::Add(id));
        }
        let snapshot = arena.style_node_tables.anchor_name_elements[&None].clone();
        super::order_anchor_names(
            &arena.style_node_tables.anchor_name_elements,
            [first, second, third].into_iter(),
        );

        arena.change_anchor_name(None, name, AnchorChange::Remove(second));
        assert_eq!(arena.last_element_with_anchor_name(None, name, |_| true), Some(third));

        arena.change_anchor_name(None, name, AnchorChange::Add(second));
        let elements = &arena.style_node_tables.anchor_name_elements[&None][&name];
        elements
            .try_order(|_, added| {
                assert_eq!(added, second);
                Some(true)
            })
            .unwrap();
        assert_eq!(arena.last_element_with_anchor_name(None, name, |_| true), Some(second));
        assert_eq!(
            snapshot[&name].ordered.get().unwrap().as_slice(),
            &[first, second, third]
        );
    }

    #[test]
    fn a_commit_message_names_the_dom_node_a_row_stands_for() {
        use crate::css::style::tree::StyleNodeID;
        // The rows name their generators, whose unique node ids the style mirror answers for.
        let mut engine = crate::css::style::StyleEngine::new();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let element = StyleNodeID::element(3);
        let principal = arena.allocate(NodeConstructionFacts {
            style_node: element.raw(),
            ..test_construction_facts()
        });
        let viewport = arena.allocate(test_construction_facts_with_kind(NodeKind::Viewport));
        let anonymous = arena.allocate(test_anonymous_construction_facts());
        let pseudo_element = arena.allocate(test_anonymous_construction_facts());
        arena.set_node_generated_for(pseudo_element, 1, Some(element));

        assert_eq!(arena.commit_message_style_node(principal), Some(element.raw()));
        assert_eq!(arena.commit_message_style_node(viewport), Some(0));
        assert_eq!(arena.commit_message_style_node(anonymous), None);
        assert_eq!(arena.commit_message_style_node(pseudo_element), None);
        assert_eq!(arena.dom_node_style_node(pseudo_element), None);
        assert_eq!(arena.dom_node_style_node(principal), Some(element));

        arena
            .free_subtree(principal)
            .tell_host(&crate::stage::MainThread::for_test());
        assert_eq!(arena.commit_message_style_node(principal), None);
        for row in [viewport, anonymous, pseudo_element] {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        }
        arena.forget_style_node(element);
    }

    #[test]
    fn each_change_to_a_nodes_boxes_is_owed_to_the_host() {
        use crate::css::style::tree::StyleNodeID;
        let mut reports = Vec::new();
        let mut arena = LayoutNodeArena::new();
        let element = StyleNodeID::element(3);
        let row = arena.allocate(NodeConstructionFacts {
            style_node: element.raw(),
            ..test_construction_facts()
        });
        let mut in_a_change = |change: &dyn Fn(&mut LayoutNodeArena)| {
            arena.queue_box_presence();
            change(&mut arena);
            reports.extend(arena.take_queued_box_presence());
        };
        in_a_change(&|arena| arena.bind_row(row));
        in_a_change(&|arena| arena.populate_paintable_row(row));
        in_a_change(&|arena| arena.clear_committed_box(row));
        in_a_change(&|arena| {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        });

        let boxes = |has_layout_box, has_committed_box| super::BoxPresence {
            style_node: Some(element),
            has_layout_box,
            has_committed_box,
        };
        assert_eq!(
            reports,
            [
                boxes(true, false),
                boxes(true, true),
                boxes(true, false),
                boxes(false, false),
            ]
        );
    }

    #[test]
    fn a_change_that_forgets_a_style_node_owes_the_host_its_box_presence() {
        use crate::css::style::tree::StyleNodeID;
        use crate::layout::layout_changes::LayoutChange;
        let mut arena = LayoutNodeArena::new();
        let element = StyleNodeID::element(3);
        let row = arena.allocate(NodeConstructionFacts {
            style_node: element.raw(),
            ..test_construction_facts()
        });
        arena.bind_row(row);

        let owed = LayoutChange::ForgetStyleNodes(smallvec::smallvec![element]).apply_owing(&mut arena);
        let no_boxes = super::BoxPresence {
            style_node: Some(element),
            has_layout_box: false,
            has_committed_box: false,
        };
        assert_eq!(owed.box_presence(), [no_boxes]);

        arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn a_node_is_bound_only_to_the_row_that_took_the_binding() {
        use crate::css::style::tree::StyleNodeID;
        let mut arena = LayoutNodeArena::new();
        let element = StyleNodeID::element(3);
        let facts = NodeConstructionFacts {
            style_node: element.raw(),
            ..test_construction_facts()
        };
        let old_row = arena.allocate(facts);
        assert!(arena.bound_row(element).is_invalid());
        arena.bind_row(old_row);
        assert_eq!(arena.bound_row(element), old_row);

        // A rebuilt row takes the binding; a row built without it, like a first-letter slice, only shares
        // the node.
        let new_row = arena.allocate(facts);
        arena.note_rows_share_dom_node(old_row, new_row);
        arena.bind_row(new_row);
        let slice_row = arena.allocate(facts);
        arena.note_rows_share_dom_node(new_row, slice_row);
        assert_eq!(arena.bound_row(element), new_row);

        // Freeing the bound row binds the node to a row that still shares it.
        arena
            .free_subtree(new_row)
            .tell_host(&crate::stage::MainThread::for_test());
        assert_eq!(arena.bound_row(element), old_row);
        arena.unbind_row(old_row);
        assert!(arena.bound_row(element).is_invalid());
        arena.bind_row(slice_row);
        arena.forget_style_node(element);
        assert!(arena.bound_row(element).is_invalid());

        let viewport = arena.allocate(test_construction_facts_with_kind(NodeKind::Viewport));
        arena.bind_row(viewport);
        assert_eq!(arena.bound_viewport_row(), viewport);
        arena
            .free_subtree(viewport)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.bound_viewport_row().is_invalid());

        for row in [old_row, slice_row] {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        }
    }

    #[test]
    #[should_panic(expected = "last reset at Libraries/LibWeb/Rust/src/layout/layout_node_arena.rs:")]
    fn a_stale_read_names_where_the_pseudo_element_subtree_was_removed() {
        use crate::css::style::tree::StyleNodeID;
        use crate::layout::node_data::GENERATED_FOR_BEFORE;
        use crate::layout::tree_mutation::{HostCalls, OwedHostWork};

        let mut engine = crate::css::style::StyleEngine::new();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let generator = StyleNodeID::element(2);
        let before = arena.allocate(test_anonymous_construction_facts());
        let child = arena.allocate(test_anonymous_construction_facts());
        arena.stamp_pseudo_element_box(before, generator, GENERATED_FOR_BEFORE);
        arena.insert_child(before, child, NodeSlotId::INVALID);
        arena.populate_paintable_row(child);

        let work = OwedHostWork::default();
        arena.queue_box_presence();
        crate::layout::tree_builder::clear_synthetic_pseudo_element_boxes(HostCalls(&work), &mut arena, generator);
        work.resolve(&mut arena).pay(&mut crate::stage::MainThread::for_test());
        arena.publish_rows().paintable_data(child);
    }

    #[test]
    fn a_pseudo_element_is_bound_only_to_its_principal_box() {
        use crate::css::style::tree::StyleNodeID;
        // The rows name their generators, whose unique node ids the style mirror answers for.
        let mut engine = crate::css::style::StyleEngine::new();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let generator = StyleNodeID::element(2);
        let principal_box = arena.allocate(test_anonymous_construction_facts());
        let content = arena.allocate(test_anonymous_construction_facts());
        for row in [principal_box, content] {
            arena.set_node_generated_for(row, 1, Some(generator));
        }
        arena.bind_row(principal_box);
        assert_eq!(arena.bound_pseudo_element_row(generator, 1), principal_box);
        assert!(arena.bound_pseudo_element_row(generator, 2).is_invalid());
        assert!(arena.bound_row(generator).is_invalid());

        // Content carrying the same pair leaves the binding alone.
        arena.unbind_row(content);
        assert_eq!(arena.bound_pseudo_element_row(generator, 1), principal_box);

        // A retired generator clears the binding.
        arena.forget_style_node(generator);
        assert!(arena.bound_pseudo_element_row(generator, 1).is_invalid());

        arena.set_node_generated_for(principal_box, 1, Some(generator));
        arena.bind_row(principal_box);
        arena
            .free_subtree(principal_box)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.bound_pseudo_element_row(generator, 1).is_invalid());
        arena
            .free_subtree(content)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn retiring_a_text_node_clears_its_editing_state() {
        use crate::css::style::tree::StyleNodeID;
        let mut arena = LayoutNodeArena::new();
        let text = StyleNodeID::text(2);
        let element = StyleNodeID::element(2);
        arena.set_identity_in_focused_text_control(text, true);
        arena.set_writing_suggestion(Some(super::PublishedWritingSuggestion {
            text,
            offset: 1,
            remainder: vec![u16::from(b'a')],
        }));

        let in_control = |arena: &LayoutNodeArena| {
            arena
                .style_node_tables
                .identities_in_focused_text_control
                .contains(&text)
        };
        arena.forget_style_node(element);
        assert!(arena.writing_suggestion().is_some());
        assert!(in_control(&arena));

        arena.forget_style_node(text);
        assert!(arena.writing_suggestion().is_none());
        assert!(!in_control(&arena));
    }

    #[test]
    fn element_and_text_style_nodes_with_the_same_index_chain_separately() {
        use crate::css::style::tree::StyleNodeID;
        let mut arena = LayoutNodeArena::new();
        let element = StyleNodeID::element(2);
        let text = StyleNodeID::text(2);
        let element_row = arena.allocate(NodeConstructionFacts {
            style_node: element.raw(),
            ..test_construction_facts()
        });
        let text_row = arena.allocate(NodeConstructionFacts {
            style_node: text.raw(),
            ..test_construction_facts()
        });
        assert_eq!(arena.node_style_node(element_row), Some(element));
        assert_eq!(arena.node_style_node(text_row), Some(text));

        arena.forget_style_node(text);
        assert_eq!(arena.node_style_node(text_row), None);
        assert_eq!(arena.node_style_node(element_row), Some(element));

        arena.set_node_style_node(text_row, Some(StyleNodeID::text(5)));
        assert_eq!(arena.node_style_node(text_row), Some(StyleNodeID::text(5)));
        for row in [element_row, text_row] {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        }
    }

    #[test]
    fn a_slot_has_no_kind_until_its_row_is_constructed() {
        let mut arena = LayoutNodeArena::new();
        let slot = arena.allocate_unbound();
        assert!(arena.slot_is_live(slot));
        assert_eq!(arena.data(slot).kind.get(), NodeKind::Unset);

        let freed = arena.free_subtree(slot);
        freed.tell_host(&crate::stage::MainThread::for_test());
        assert!(!arena.slot_is_live(slot));

        let slot = arena.allocate_unbound();
        arena.construct_row(slot, test_construction_facts());
        assert_eq!(arena.data(slot).kind.get(), NodeKind::Box);
        assert!(arena.data(slot).flags.get() & NodeFlag::HasStyle as u32 != 0);
        arena
            .free_subtree(slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn freeing_the_layout_root_forgets_it_and_the_pending_rebuilt_roots() {
        let mut arena = LayoutNodeArena::new();
        let viewport = arena.allocate_unbound();
        let rebuilt = arena.allocate_unbound();
        arena.set_layout_root(viewport);
        arena.set_pending_rebuilt_subtree_roots(vec![rebuilt]);
        assert_eq!(arena.layout_root(), viewport);

        arena
            .free_subtree(rebuilt)
            .tell_host(&crate::stage::MainThread::for_test());
        assert_eq!(arena.layout_root(), viewport);
        assert_eq!(arena.take_pending_rebuilt_subtree_roots(), vec![rebuilt]);

        arena.set_pending_rebuilt_subtree_roots(vec![viewport]);
        arena
            .free_subtree(viewport)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.layout_root().is_invalid());
        assert_eq!(arena.take_pending_rebuilt_subtree_roots(), Vec::new());
    }

    #[test]
    fn an_anonymous_box_stamped_by_the_arena_keeps_its_style_record_until_freed() {
        let mut arena = LayoutNodeArena::new();
        let style = crate::css::style::layout_style::LayoutScratchStyle::over_defaults(|_| {});
        let slot = arena.allocate_unbound();
        arena.stamp_anonymous_box(
            slot,
            NodeKind::InlineNode,
            DerivedStyleRecord {
                record: 7,
                payloads: style.style(),
            },
        );
        assert_eq!(arena.data(slot).kind.get(), NodeKind::InlineNode);
        assert!(arena.data(slot).flags.get() & NodeFlag::Anonymous as u32 != 0);
        assert!(arena.data(slot).flags.get() & NodeFlag::HasStyle as u32 != 0);
        assert_eq!(arena.node_style_record(slot), 7);
        assert!(arena.node_style_record_is_derived(slot));

        let element = arena.allocate(test_construction_facts_with_kind(NodeKind::InlineNode));
        arena.set_node_style(element, 0, Some(style.style()));
        assert_eq!(arena.node_style_record(element), 0);
        assert!(!arena.node_style_record_is_derived(element));

        let freed = arena.free_subtree(slot);
        assert_eq!(freed.pinned_style_record_count(), 1);
        freed.tell_host(&crate::stage::MainThread::for_test());
        let freed = arena.free_subtree(element);
        assert_eq!(freed.pinned_style_record_count(), 0);
        freed.tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn removing_an_svg_resource_keeps_the_arena_marked() {
        let mut arena = LayoutNodeArena::new();
        let row = arena.allocate_unbound();
        arena.stamp_dom_row(row, NodeKind::BlockContainer, None);
        assert!(!arena.may_have_svg_resource_boxes());

        let mask = arena.allocate_unbound();
        arena.stamp_dom_row(mask, NodeKind::SVGMaskBox, None);
        assert!(arena.may_have_svg_resource_boxes());
        arena
            .free_subtree(mask)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.may_have_svg_resource_boxes());
    }

    #[test]
    fn a_restamped_row_takes_the_paint_facts_its_node_published_since() {
        use crate::css::style::StyleEngine;
        use crate::css::style::tree::StyleNodeID;
        use crate::layout::node_data::DomPaintFact;

        let mut engine = StyleEngine::new();
        let mut text = [0_u32];
        engine.allocate_text_style_nodes(&mut text);
        let text = StyleNodeID::from_raw(text[0]).unwrap();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let main_thread = crate::stage::MainThread::for_test();

        engine.set_node_dom_paint_facts(text, DomPaintFact::Inert as u8);
        let row = arena.allocate_unbound();
        arena.stamp_dom_row(row, NodeKind::TextNode, Some(text));
        assert_eq!(arena.data(row).dom_paint_facts.get(), DomPaintFact::Inert as u8);
        arena.free_subtree(row).tell_host(&main_thread);

        engine.set_node_dom_paint_facts(text, 0);
        let row = arena.allocate_unbound();
        arena.stamp_dom_row(row, NodeKind::TextNode, Some(text));
        assert_eq!(arena.data(row).dom_paint_facts.get(), 0);
        arena.free_subtree(row).tell_host(&main_thread);
        arena.set_style_engine(crate::css::style::StyleEngineHandle::null());
    }

    #[test]
    fn a_stamped_row_takes_the_table_spans_its_element_published() {
        use crate::css::style::StyleEngine;
        use crate::css::style::tree::{StyleNodeID, TableSpans};

        let mut engine = StyleEngine::new();
        let mut element = [0_u32];
        engine.allocate_style_nodes(&mut element);
        let element = StyleNodeID::from_raw(element[0]).unwrap();
        let spans = TableSpans {
            column_span: 2,
            row_span: 3,
        };
        engine.set_element_table_spans(element, spans);
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let main_thread = crate::stage::MainThread::for_test();

        let cell = arena.allocate_unbound();
        arena.stamp_dom_row(cell, NodeKind::BlockContainer, Some(element));
        assert_eq!(arena.data(cell).table_column_span, 2);
        assert_eq!(arena.data(cell).table_row_span, 3);

        engine.set_element_table_spans(element, TableSpans::default());
        arena.reset_layout_update_flags_in_subtree(cell);
        crate::layout::layout_changes::LayoutChange::RestampTableSpans { node: cell }
            .apply_owing(&mut arena)
            .pay(&mut crate::stage::MainThread::for_test());
        assert_eq!(arena.data(cell).table_column_span, 1);
        assert_eq!(arena.data(cell).table_row_span, 1);
        assert!(arena.node_needs_layout_update(cell));
        arena.free_subtree(cell).tell_host(&main_thread);
        arena.set_style_engine(crate::css::style::StyleEngineHandle::null());
    }

    #[test]
    fn an_element_is_an_anchor_candidate_while_a_pseudo_element_is_positioned_against_it() {
        use crate::css::css_enums::positioning;
        use crate::css::style::StyleEngine;
        use crate::css::style::layout_style::LayoutScratchStyle;
        use crate::css::style::tree::StyleNodeID;
        use crate::layout::node_data::GENERATED_FOR_BEFORE;

        let mut engine = StyleEngine::new();
        let mut element = [0_u32];
        engine.allocate_style_nodes(&mut element);
        let element = StyleNodeID::from_raw(element[0]).unwrap();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));

        let in_flow = LayoutScratchStyle::over_defaults(|_| {});
        let positioned_against_implicit_anchor = LayoutScratchStyle::over_defaults(|style| {
            style.set_position(positioning::ABSOLUTE);
            // position-anchor: auto
            style.anchor_mut().position_anchor_type = 2;
        });
        let principal = arena.allocate_unbound();
        arena.stamp_dom_row(principal, NodeKind::BlockContainer, Some(element));
        arena.set_node_style(principal, 0, Some(in_flow.style()));
        arena.refresh_style_flags(principal);
        let pseudo_element = arena.allocate_unbound();
        arena.write_shape(pseudo_element).set_kind(NodeKind::BlockContainer);
        arena.stamp_pseudo_element_box(pseudo_element, element, GENERATED_FOR_BEFORE);
        arena.insert_child(principal, pseudo_element, NodeSlotId::INVALID);
        let give_pseudo_element = |arena: &mut LayoutNodeArena, style: &LayoutScratchStyle| {
            arena.set_node_style(pseudo_element, 0, Some(style.style()));
            arena.refresh_style_flags(pseudo_element);
        };

        give_pseudo_element(&mut arena, &in_flow);
        assert!(!arena.node_is_anchor_candidate(principal, arena.data(principal)));
        give_pseudo_element(&mut arena, &positioned_against_implicit_anchor);
        assert!(arena.node_is_anchor_candidate(principal, arena.data(principal)));
        give_pseudo_element(&mut arena, &in_flow);
        assert!(!arena.node_is_anchor_candidate(principal, arena.data(principal)));
        assert!(arena.rows_positioned_against_implicit_anchor.is_empty());

        // A freed row stops counting.
        give_pseudo_element(&mut arena, &positioned_against_implicit_anchor);
        assert!(!arena.rows_positioned_against_implicit_anchor.is_empty());
        arena
            .free_subtree(principal)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.rows_positioned_against_implicit_anchor.is_empty());
        arena.set_style_engine(crate::css::style::StyleEngineHandle::null());
    }

    #[test]
    fn rows_answer_by_the_unique_node_id_their_element_published() {
        use crate::css::style::StyleEngine;
        use crate::css::style::tree::StyleNodeID;

        let mut engine = StyleEngine::new();
        let mut element = [0_u32];
        engine.allocate_style_nodes(&mut element);
        let element = StyleNodeID::from_raw(element[0]).unwrap();
        engine.set_element_unique_node_id(element, 42);
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let main_thread = crate::stage::MainThread::for_test();

        let principal = arena.allocate_unbound();
        arena.stamp_dom_row(principal, NodeKind::BlockContainer, Some(element));
        let pseudo_element = arena.allocate_unbound();
        arena.set_node_generated_for(pseudo_element, 1, Some(element));
        assert_eq!(arena.unique_node_ids().id(principal), 42);
        assert_eq!(arena.unique_node_ids().id(pseudo_element), 42);

        arena.free_subtree(pseudo_element).tell_host(&main_thread);
        let recycled = arena.allocate_unbound();
        assert_eq!(recycled.slot_index(), pseudo_element.slot_index());
        assert_eq!(arena.unique_node_ids().id(recycled), 0);
        for row in [principal, recycled] {
            arena.free_subtree(row).tell_host(&main_thread);
        }
        arena.set_style_engine(crate::css::style::StyleEngineHandle::null());
    }

    #[test]
    fn a_rebuilt_fieldset_content_box_starts_with_the_fieldsets_scroll_offset() {
        use crate::css::css_enums::overflow;
        use crate::css::css_pixels::CssPixelPoint;
        use crate::css::style::layout_style::LayoutScratchStyle;
        use crate::css::style::tree::StyleNodeID;

        let mut arena = LayoutNodeArena::new();
        let element = StyleNodeID::element(3);
        let fieldset = arena.allocate(NodeConstructionFacts {
            style_node: element.raw(),
            ..test_construction_facts_with_kind(NodeKind::FieldSetBox)
        });
        arena.bind_row(fieldset);
        let offset = CssPixelPoint::new(CssPixels::from_integer(0), CssPixels::from_integer(50));
        arena.set_element_scroll_offset(element, offset);

        let has_scroll_offset =
            |arena: &LayoutNodeArena, row| arena.node_flags_if_live(row) & NodeFlag::HasScrollOffset as u32 != 0;
        let style = LayoutScratchStyle::over_defaults(|style| style.set_overflow(overflow::AUTO, overflow::AUTO));
        for planned in [false, true] {
            let taken = planned.then(|| {
                let slot = arena.allocate_unbound();
                arena.link_child(fieldset, slot, NodeSlotId::INVALID);
                arena.allocate_preallocated_row(slot)
            });
            let content = arena.allocate_unbound();
            arena.stamp_anonymous_box(
                content,
                NodeKind::BlockContainer,
                DerivedStyleRecord {
                    record: 7,
                    payloads: style.style(),
                },
            );
            if let Some(taken) = taken {
                arena.give_back_planned_row(content, taken, false);
            } else {
                arena.link_child(fieldset, content, NodeSlotId::INVALID);
            }

            assert_eq!(arena.row_scroll_offset(content), offset);
            assert!(has_scroll_offset(&arena, content));
            assert!(!has_scroll_offset(&arena, fieldset));

            arena.unlink_child(fieldset, content);
            assert_eq!(arena.row_scroll_offset(fieldset), offset);
            assert!(has_scroll_offset(&arena, fieldset));
            assert!(!has_scroll_offset(&arena, content));
            arena
                .free_subtree(content)
                .tell_host(&crate::stage::MainThread::for_test());
        }
        arena
            .free_subtree(fieldset)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn rows_hold_the_scroll_offsets_published_by_identity() {
        use crate::css::css_pixels::CssPixelPoint;
        use crate::css::style::StyleEngine;
        use crate::css::style::tree::StyleNodeID;

        let mut engine = StyleEngine::new();
        let mut element = [0_u32];
        engine.allocate_style_nodes(&mut element);
        let element = StyleNodeID::from_raw(element[0]).unwrap();
        let mut arena = LayoutNodeArena::new();
        arena.set_style_engine(crate::css::style::StyleEngineHandle::from_raw(&raw mut engine));
        let main_thread = crate::stage::MainThread::for_test();
        let has_scroll_offset =
            |arena: &LayoutNodeArena, row| arena.node_flags_if_live(row) & NodeFlag::HasScrollOffset as u32 != 0;
        let offset = CssPixelPoint::new(CssPixels::from_integer(0), CssPixels::from_integer(10));

        // A row stamped for an element that has scrolled holds the offset from the start.
        arena.set_element_scroll_offset(element, offset);
        let principal = arena.allocate_unbound();
        arena.stamp_dom_row(principal, NodeKind::BlockContainer, Some(element));
        arena.bind_row(principal);
        assert_eq!(arena.row_scroll_offset(principal), offset);
        assert!(has_scroll_offset(&arena, principal));
        arena.set_element_scroll_offset(element, CssPixelPoint::default());
        assert!(!has_scroll_offset(&arena, principal));

        // Only the box a pseudo-element is bound to holds what the pseudo-element has scrolled to.
        arena.set_pseudo_element_scroll_offset(element, 1, offset);
        let first = arena.allocate_unbound();
        arena.stamp_pseudo_element_box(first, element, 1);
        assert_eq!(arena.row_scroll_offset(first), offset);
        assert!(has_scroll_offset(&arena, first));
        arena.clear_pseudo_element_box(element, 1);
        let second = arena.allocate_unbound();
        arena.stamp_pseudo_element_box(second, element, 1);
        assert_eq!(arena.row_scroll_offset(first), CssPixelPoint::default());
        assert!(!has_scroll_offset(&arena, first));
        assert!(has_scroll_offset(&arena, second));

        // A retired identity takes what it and its pseudo-elements scrolled to with it.
        arena.forget_style_node(element);
        assert!(
            !arena
                .style_node_tables
                .pseudo_element_scroll_offsets
                .contains_key(&element)
        );
        for row in [principal, first, second] {
            arena.free_subtree(row).tell_host(&main_thread);
        }
        arena.set_style_engine(crate::css::style::StyleEngineHandle::null());
    }

    #[test]
    fn a_reused_slot_does_not_keep_the_style_of_its_earlier_row() {
        let mut arena = LayoutNodeArena::new();
        let element = arena.allocate(test_construction_facts_with_kind(NodeKind::InlineNode));
        arena.keep_style_of_detached_row(element);
        assert!(!arena.node_keeps_style(element));
        arena.replace_style_record(element.slot_index() as usize, 11);
        arena.keep_style_of_detached_row(element);
        assert!(arena.node_keeps_style(element));
        arena.set_node_keeps_style(element, false);
        assert!(!arena.node_keeps_style(element));
        arena.set_node_keeps_style(element, true);

        arena
            .free_subtree(element)
            .tell_host(&crate::stage::MainThread::for_test());
        let reused = arena.allocate(test_construction_facts_with_kind(NodeKind::InlineNode));
        assert_eq!(reused.slot_index(), element.slot_index());
        assert!(!arena.node_keeps_style(reused));
        arena
            .free_subtree(reused)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn rows_are_dom_backed_only_while_their_slot_is_live() {
        let mut arena = LayoutNodeArena::new();
        let anonymous = arena.allocate(test_anonymous_construction_facts());
        let element = arena.allocate(test_construction_facts());
        assert!(!arena.node_is_dom_backed(anonymous));
        assert!(arena.node_is_dom_backed(element));
        assert_eq!(arena.live_slot_count(), 2);

        arena
            .free_subtree(element)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(!arena.node_is_dom_backed(element));
        let reoccupant = arena.allocate_for_test();
        assert_eq!(reoccupant.slot.slot_index(), element.slot_index());
        assert!(!arena.node_is_dom_backed(element));
        assert!(!arena.node_is_dom_backed(reoccupant.slot));

        arena
            .free_subtree(anonymous)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(reoccupant.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        assert_eq!(arena.live_slot_count(), 0);
    }

    #[test]
    fn walks_for_content_changes_stop_where_an_earlier_one_did_as_much() {
        let mut arena = LayoutNodeArena::new();
        let parent = arena.allocate_for_test().slot;
        let a = arena.allocate_for_test().slot;
        let b = arena.allocate_for_test().slot;
        arena.write_shape(a).set_parent(parent);
        arena.write_shape(b).set_parent(parent);
        arena.write_shape(parent).set_kind(NodeKind::Box);
        let mut scratch = crate::layout::run_state::LayoutScratch::default();
        scratch.apply_memo_invalidations(&mut arena);
        let key = IntrinsicSizeCacheKey::default();
        let measurement = IntrinsicBlockSizeMeasurement {
            size: CssPixels::from_raw(128),
            depends_on_percentage_block_size: false,
            depends_on_percentage_inline_basis: false,
        };
        scratch
            .intrinsic_size_caches
            .max_content_block_size_cache_put(parent, key, measurement);

        let epoch = |arena: &LayoutNodeArena| arena.data(parent).fragment_cache_epoch;
        let initial = epoch(&arena);
        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(a);
        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(b);
        assert_eq!(epoch(&arena), initial + 1);
        scratch.apply_memo_invalidations(&mut arena);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .max_content_block_size_cache_get(parent, key),
            Some(measurement)
        );

        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(a);
        assert_eq!(epoch(&arena), initial + 2);
        arena.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(b);
        assert_eq!(epoch(&arena), initial + 3);
        arena.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(a);
        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(a);
        assert_eq!(epoch(&arena), initial + 3);
        scratch.apply_memo_invalidations(&mut arena);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .max_content_block_size_cache_get(parent, key),
            None
        );

        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(a);
        assert_eq!(epoch(&arena), initial + 4);
        scratch.apply_memo_invalidations(&mut arena);

        // A content change does more than a child list change, so only the latter stops at the other.
        for (invalidation, expected) in [
            (super::AncestorInvalidation::ChildListChange, initial + 5),
            (super::AncestorInvalidation::ChildListChange, initial + 5),
            (super::AncestorInvalidation::ContentChange, initial + 6),
            (super::AncestorInvalidation::ChildListChange, initial + 6),
        ] {
            arena.invalidate_self_and_ancestors(b, invalidation, super::AncestorIntrinsicSizes::Kept);
            assert_eq!(epoch(&arena), expected);
        }
    }

    #[test]
    fn committed_geometry_requires_a_current_layout_commit() {
        let mut arena = LayoutNodeArena::new();
        let node = arena.allocate_for_test().slot;
        let current = |arena: &LayoutNodeArena| arena.with_current_committed_fragment(node, |fragment| fragment.node);
        let commit_from_layout = |arena: &mut LayoutNodeArena| {
            arena.set_committed_fragment_link(
                node,
                fragment_tree::FragmentLink::for_test(node),
                Some(arena.data(node).fragment_cache_epoch),
            );
        };
        commit_from_layout(&mut arena);
        assert_eq!(current(&arena), Some(node));

        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(node);
        assert_eq!(current(&arena), None);
        commit_from_layout(&mut arena);
        assert_eq!(current(&arena), Some(node));

        let moved = arena.take_committed_fragment_link(node).unwrap();
        arena.set_committed_fragment_link(node, moved, None);
        assert_eq!(current(&arena), None);

        arena.begin_active_layout_pass();
        commit_from_layout(&mut arena);
        assert!(arena.leave_active_layout_pass());
        assert_eq!(current(&arena), Some(node));

        *arena.unpublished_facts_mut(node).fragment_cache_epoch = 0;
        commit_from_layout(&mut arena);
        *arena.unpublished_facts_mut(node).fragment_cache_epoch = u32::MAX;
        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(node);
        assert_eq!(arena.data(node).fragment_cache_epoch, 0);
        assert_eq!(current(&arena), None);
    }

    #[test]
    #[should_panic(expected = "a node's committed fragments became stale while a layout pass ran")]
    fn no_committed_fragment_goes_stale_while_a_layout_pass_runs() {
        let mut arena = LayoutNodeArena::new();
        let node = arena.allocate_for_test().slot;
        arena.begin_active_layout_pass();
        arena.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(node);
    }

    #[test]
    fn node_data_addresses_remain_stable_when_chunks_are_added() {
        let mut arena = LayoutNodeArena::new();
        let first = arena.allocate_for_test();
        let first_data_address = std::ptr::from_ref(arena.data(first.slot)) as usize;

        let mut allocations = Vec::new();
        for _ in 0..SLOTS_PER_CHUNK * 2 {
            allocations.push(arena.allocate_for_test());
        }

        assert_eq!(first_data_address, std::ptr::from_ref(arena.data(first.slot)) as usize);
        *arena.unpublished_facts_mut(first.slot).table_column_span = 42;
        assert_eq!(arena.data(first.slot).table_column_span, 42);
        arena
            .free_subtree(first.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        for allocation in allocations {
            arena
                .free_subtree(allocation.slot)
                .tell_host(&crate::stage::MainThread::for_test());
        }
    }

    #[test]
    fn node_data_slots_are_cache_line_aligned() {
        assert_eq!(align_of::<Chunk>() % 64, 0);
        let mut arena = LayoutNodeArena::new();
        let allocation = arena.allocate_for_test();
        assert_eq!(std::ptr::from_ref(arena.data(allocation.slot)) as usize % 64, 0);
        arena
            .free_subtree(allocation.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn freed_slots_are_reused_with_a_new_generation() {
        let mut arena = LayoutNodeArena::new();
        let first = arena.allocate_for_test();
        arena
            .free_subtree(first.slot)
            .tell_host(&crate::stage::MainThread::for_test());

        let second = arena.allocate_for_test();
        assert_eq!(second.slot.slot_index(), first.slot.slot_index());
        assert_ne!(second.slot, first.slot);
        assert_ne!(second.slot.generation(), first.slot.generation());
        arena
            .free_subtree(second.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    fn shift_with_anchor(
        anchor: NodeSlotId,
        compensates_for_horizontal_scroll: bool,
        compensates_for_vertical_scroll: bool,
    ) -> crate::layout::abspos_inputs::DefaultScrollShift {
        crate::layout::abspos_inputs::DefaultScrollShift {
            anchor,
            compensates_for_horizontal_scroll,
            compensates_for_vertical_scroll,
            remembered_scroll_offset: crate::layout::CssPixelPoint::default(),
            follows_scrolled_anchors: false,
        }
    }

    #[test]
    fn default_scroll_shift_anchors_behave_like_weak_references() {
        let mut arena = LayoutNodeArena::new();
        let positioned = arena.allocate_for_test();
        let anchor = arena.allocate_for_test();

        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(anchor.slot, true, false));
        assert!(arena.may_have_default_scroll_shift_anchor());
        assert_eq!(arena.default_scroll_shift_anchor(positioned.slot), anchor.slot);
        let flags = arena.data(positioned.slot).flags.get();
        assert_ne!(flags & NodeFlag::CompensatesForHorizontalScroll as u32, 0);
        assert_eq!(flags & NodeFlag::CompensatesForVerticalScroll as u32, 0);

        arena
            .free_subtree(anchor.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.default_scroll_shift_anchor(positioned.slot).is_invalid());

        let anchor_slot_reoccupant = arena.allocate_for_test();
        assert_eq!(anchor_slot_reoccupant.slot.slot_index(), anchor.slot.slot_index());
        assert!(arena.default_scroll_shift_anchor(positioned.slot).is_invalid());

        arena.set_default_scroll_shift(
            positioned.slot,
            shift_with_anchor(anchor_slot_reoccupant.slot, true, true),
        );
        assert_eq!(
            arena.default_scroll_shift_anchor(positioned.slot),
            anchor_slot_reoccupant.slot
        );
        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(NodeSlotId::INVALID, false, false));
        assert!(arena.default_scroll_shift_anchor(positioned.slot).is_invalid());
        let cleared_flags = arena.data(positioned.slot).flags.get();
        assert_eq!(cleared_flags & NodeFlag::CompensatesForHorizontalScroll as u32, 0);
        assert_eq!(cleared_flags & NodeFlag::CompensatesForVerticalScroll as u32, 0);

        arena
            .free_subtree(positioned.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        let positioned_slot_reoccupant = arena.allocate_for_test();
        assert_eq!(
            positioned_slot_reoccupant.slot.slot_index(),
            positioned.slot.slot_index()
        );
        arena.set_default_scroll_shift(
            positioned_slot_reoccupant.slot,
            shift_with_anchor(anchor_slot_reoccupant.slot, true, true),
        );
        arena
            .free_subtree(positioned_slot_reoccupant.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        let next_reoccupant = arena.allocate_for_test();
        assert!(arena.default_scroll_shift_anchor(next_reoccupant.slot).is_invalid());

        arena
            .free_subtree(next_reoccupant.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(anchor_slot_reoccupant.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn default_scroll_shift_input_changes_note_the_positioned_box_dirty() {
        use crate::painting::visual_context::dirty::{BoxDirtyBits, VisualContextBoxDirtyKind};
        let mut arena = LayoutNodeArena::new();
        let positioned = arena.allocate_for_test();
        let anchor = arena.allocate_for_test();
        let other_anchor = arena.allocate_for_test();
        let take_dirty_bits = |arena: &mut LayoutNodeArena| -> Option<BoxDirtyBits> {
            let paint_state = arena.paint_state_mut();
            let bits = paint_state
                .visual_context
                .dirty_boxes
                .boxes
                .get(&positioned.slot)
                .copied();
            paint_state.visual_context.dirty_boxes.clear();
            bits
        };
        let notes_scroll_shift_change = |arena: &mut LayoutNodeArena| {
            take_dirty_bits(arena)
                .is_some_and(|bits| bits.contains(VisualContextBoxDirtyKind::DefaultScrollShiftInputsChanged))
        };

        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(NodeSlotId::INVALID, false, false));
        assert!(!notes_scroll_shift_change(&mut arena));

        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(anchor.slot, true, false));
        assert!(notes_scroll_shift_change(&mut arena));
        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(anchor.slot, true, false));
        assert!(!notes_scroll_shift_change(&mut arena));

        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(anchor.slot, true, true));
        assert!(notes_scroll_shift_change(&mut arena));
        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(other_anchor.slot, true, true));
        assert!(notes_scroll_shift_change(&mut arena));
        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(NodeSlotId::INVALID, false, false));
        assert!(notes_scroll_shift_change(&mut arena));

        let mut anchored_pairs = Vec::new();
        arena.set_default_scroll_shift(positioned.slot, shift_with_anchor(anchor.slot, false, true));
        arena.for_each_default_scroll_shift_anchor(|positioned, anchor| anchored_pairs.push((positioned, anchor)));
        assert_eq!(anchored_pairs, vec![(positioned.slot, anchor.slot)]);
        arena
            .free_subtree(anchor.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        anchored_pairs.clear();
        arena.for_each_default_scroll_shift_anchor(|positioned, anchor| anchored_pairs.push((positioned, anchor)));
        assert!(anchored_pairs.is_empty());

        arena
            .free_subtree(positioned.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(other_anchor.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn setting_a_flag_to_its_old_value_keeps_the_chunk_shared() {
        let mut arena = LayoutNodeArena::new();
        let slot = arena.allocate_for_test().slot;
        let chunk = slot.slot_index() as usize / SLOTS_PER_CHUNK;
        let before = arena.chunks.clone();

        arena.set_node_flag(slot, NodeFlag::HasAnchorNames, false);
        assert!(arena.chunks.shares_row(chunk));
        arena.set_node_flag(slot, NodeFlag::HasAnchorNames, true);
        assert!(!arena.chunks.shares_row(chunk));
        drop(before);

        let after = arena.chunks.clone();
        arena.set_node_flag(slot, NodeFlag::HasAnchorNames, true);
        assert!(arena.chunks.shares_row(chunk));
        drop(after);
    }

    #[test]
    fn layout_update_flags_are_reset_only_in_the_requested_subtree() {
        let mut arena = LayoutNodeArena::new();
        let root = arena.allocate_for_test();
        let child = arena.allocate_for_test();
        let detached = arena.allocate_for_test();
        arena.write_shape(root.slot).set_kind(NodeKind::Viewport);
        arena.insert_child(root.slot, child.slot, NodeSlotId::INVALID);
        let update_flags = NodeFlag::NeedsLayoutUpdate as u32 | NodeFlag::NeedsOwnGeometryUpdate as u32;
        for node in [root.slot, child.slot, detached.slot] {
            arena.set_node_flag(node, NodeFlag::NeedsLayoutUpdate, true);
            arena.set_node_flag(node, NodeFlag::NeedsOwnGeometryUpdate, true);
        }

        arena.reset_layout_update_flags_in_subtree(child.slot);
        assert_eq!(arena.data(root.slot).flags.get() & update_flags, update_flags);
        assert_eq!(arena.data(child.slot).flags.get() & update_flags, 0);
        // An own-geometry update must be found even when its ancestors are clean.
        arena.reset_layout_update_flags_in_subtree(root.slot);
        arena.set_node_flag(child.slot, NodeFlag::NeedsOwnGeometryUpdate, true);
        arena.set_node_flag(child.slot, NodeFlag::NeedsOwnGeometryUpdate, true);
        arena.reset_layout_update_flags_in_subtree(root.slot);

        assert_eq!(arena.data(root.slot).flags.get() & update_flags, 0);
        assert_eq!(arena.data(child.slot).flags.get() & update_flags, 0);
        assert_eq!(arena.data(detached.slot).flags.get() & update_flags, update_flags);
        arena.remove_child(root.slot, child.slot);
        arena
            .free_subtree(root.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(child.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(detached.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn independent_partial_commits_remove_only_their_own_dirty_nodes() {
        let mut arena = LayoutNodeArena::new();
        let viewport = arena.allocate_for_test();
        arena.write_shape(viewport.slot).set_kind(NodeKind::Viewport);
        let mut boundaries = Vec::new();
        for _ in 0..32 {
            let boundary = arena.allocate_for_test();
            let child = arena.allocate_for_test();
            arena.insert_child(viewport.slot, boundary.slot, NodeSlotId::INVALID);
            arena.insert_child(boundary.slot, child.slot, NodeSlotId::INVALID);
            arena.set_node_flag(boundary.slot, NodeFlag::NeedsLayoutUpdate, true);
            arena.set_node_flag(child.slot, NodeFlag::NeedsOwnGeometryUpdate, true);
            boundaries.push((boundary, child));
        }
        for (index, (boundary, child)) in boundaries.iter().enumerate() {
            arena.reset_layout_update_flags_in_subtree(boundary.slot);
            assert_eq!(arena.data(boundary.slot).flags.get(), 0);
            assert_eq!(arena.data(child.slot).flags.get(), 0);
            for (boundary, child) in &boundaries[index + 1..] {
                assert!(arena.has_layout_update_flag(boundary.slot));
                assert!(arena.has_layout_update_flag(child.slot));
            }
        }
        // Without a commit of the whole tree, the list does not grow with nodes that get and lose their flags.
        for _ in 0..1000 {
            arena.set_node_flag(boundaries[1].1.slot, NodeFlag::NeedsLayoutUpdate, true);
            arena.reset_layout_update_flags_in_subtree(boundaries[1].0.slot);
        }
        assert!(arena.nodes_with_layout_update_flags.len() <= 128);
        arena.set_node_flag(boundaries[0].0.slot, NodeFlag::NeedsLayoutUpdate, true);
        arena
            .free_subtree(viewport.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        // Freed nodes in the list are not looked at.
        let viewport = arena.allocate_for_test();
        arena.write_shape(viewport.slot).set_kind(NodeKind::Viewport);
        arena.reset_layout_update_flags_in_subtree(viewport.slot);
        assert!(arena.nodes_with_layout_update_flags.is_empty());
        arena
            .free_subtree(viewport.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn full_commit_clears_only_attached_dirty_nodes() {
        let mut arena = LayoutNodeArena::new();
        let viewport = arena.allocate_for_test();
        arena.write_shape(viewport.slot).set_kind(NodeKind::Viewport);
        let detached = arena.allocate_for_test();
        let mut dirty_nodes = Vec::new();
        for root in [viewport.slot, detached.slot] {
            let mut parent = root;
            for _ in 0..64 {
                let child = arena.allocate_for_test();
                arena.insert_child(parent, child.slot, NodeSlotId::INVALID);
                dirty_nodes.push(child.slot);
                parent = child.slot;
            }
        }
        for &node in dirty_nodes.iter().rev() {
            arena.set_node_flag(node, NodeFlag::NeedsLayoutUpdate, true);
        }
        arena.reset_layout_update_flags_in_subtree(viewport.slot);
        for (index, &node) in dirty_nodes.iter().enumerate() {
            assert_eq!(
                arena.data(node).flags.get() & NodeFlag::NeedsLayoutUpdate as u32 != 0,
                index >= 64
            );
        }
        assert_eq!(arena.nodes_with_layout_update_flags.len(), 64);
        arena
            .free_subtree(viewport.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(detached.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn stale_slot_ids_do_not_resolve_to_a_new_occupant() {
        let mut arena = LayoutNodeArena::new();
        assert!(arena.node_data_if_live(NodeSlotId::INVALID).is_none());
        let first = arena.allocate_for_test();
        assert!(arena.node_data_if_live(first.slot).is_some());
        // The rest of the chunk is unused.
        assert!(
            arena
                .node_data_if_live(NodeSlotId::new(first.slot.slot_index() + 1, 1))
                .is_none()
        );
        arena
            .free_subtree(first.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        assert!(arena.node_data_if_live(first.slot).is_none());
        let second = arena.allocate_for_test();
        assert!(arena.node_data_if_live(first.slot).is_none());
        assert!(arena.node_data_if_live(second.slot).is_some());
        arena
            .free_subtree(second.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    #[should_panic(expected = "layout node arena read a stale or unused slot")]
    fn a_stale_slot_id_does_not_read_the_new_occupant() {
        let mut arena = LayoutNodeArena::new();
        let first = arena.allocate_for_test();
        arena
            .free_subtree(first.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        let _second = arena.allocate_for_test();
        arena.data(first.slot);
    }

    fn test_abspos_layout_inputs() -> AbsposLayoutInputs {
        AbsposLayoutInputs {
            containing_block: NodeSlotId::INVALID,
            inline_containing_block: NodeSlotId::INVALID,
            static_position_rect: StaticPositionRect {
                rect: Default::default(),
                inline_alignment: AxisEdge::Center,
                block_alignment: AxisEdge::End,
                alignment_derives_from_own_computed_values: true,
                inline_safe_fallback: None,
                block_safe_fallback: None,
            },
            containing_block_info: AbsposContainingBlockInfo {
                rect: Default::default(),
                inline_placement: AxisPlacement {
                    mode: AbsposAxisMode::StaticPosition,
                    alignment: None,
                },
                block_placement: AxisPlacement {
                    mode: AbsposAxisMode::InsetFromRect,
                    alignment: Some(AbsposAxisAlignment::Stretch),
                },
                position_area_original_rect: None,
                grid_area_original_rect: None,
            },
            resolved_anchor_insets: None,
            resolved_anchor_sizes: Default::default(),
            position_option: Default::default(),
            frame: crate::layout::geometry::Frame::PHYSICAL,
        }
    }

    #[test]
    fn clearing_or_freeing_a_paintable_row_invalidates_memoized_absolute_rects() {
        let mut arena = LayoutNodeArena::new();
        let row = arena.allocate_for_test().slot;
        arena.populate_paintable_row(row);
        let epoch = arena.page_rect_memo_epoch();
        arena.clear_committed_box(row);
        assert_ne!(arena.page_rect_memo_epoch(), epoch);

        arena.populate_paintable_row(row);
        let epoch = arena.page_rect_memo_epoch();
        arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        assert_ne!(arena.page_rect_memo_epoch(), epoch);
    }

    #[test]
    fn freeing_an_image_box_releases_its_map_even_before_layout() {
        use crate::painting::image_map_areas::{AreaCoverage, PublishedImageMapArea};

        let mut arena = LayoutNodeArena::new();
        let row = arena.allocate_for_test().slot;
        arena.image_map_areas_mut().publish(
            row,
            Box::new([PublishedImageMapArea {
                style_node: 1,
                coverage: AreaCoverage::WholeImage,
            }]),
        );
        assert!(arena.image_map_areas().has_areas(row));
        arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        assert!(!arena.image_map_areas().has_areas(row));
    }

    #[test]
    fn clearing_a_committed_box_evicts_its_fragment_link_and_abspos_inputs() {
        let mut arena = LayoutNodeArena::new();
        let allocation = arena.allocate_for_test();
        let inputs = test_abspos_layout_inputs();
        let mut link = fragment_tree::FragmentLink::for_test(allocation.slot);
        link.placement
            .set_abspos_layout_inputs(Some(std::sync::Arc::new(inputs)));
        arena.set_committed_fragment_link(allocation.slot, link, None);
        assert!(arena.committed_fragment_link(allocation.slot).is_some());
        assert_eq!(arena.saved_abspos_layout_inputs(allocation.slot), Some(inputs));

        crate::painting::ffi::paintable_cleared_from_node(&mut arena, allocation.slot);

        assert!(arena.committed_fragment_link(allocation.slot).is_none());
        assert_eq!(arena.saved_abspos_layout_inputs(allocation.slot), None);
        arena
            .free_subtree(allocation.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn committed_fragment_links_move_abspos_inputs_between_slots() {
        let mut arena = LayoutNodeArena::new();
        let old = arena.allocate_for_test();
        let new = arena.allocate_for_test();
        let inputs = test_abspos_layout_inputs();
        let mut link = fragment_tree::FragmentLink::for_test(old.slot);
        link.placement
            .set_abspos_layout_inputs(Some(std::sync::Arc::new(inputs)));
        let retained_fragment = link.fragment.clone();
        arena.set_committed_fragment_link(old.slot, link, None);

        let moved = arena
            .take_committed_fragment_link(old.slot)
            .expect("old slot must retain its committed fragment");
        assert!(std::sync::Arc::ptr_eq(&moved.fragment, &retained_fragment));
        arena.set_committed_fragment_link(new.slot, moved, None);

        assert!(arena.committed_fragment_link(old.slot).is_none());
        assert_eq!(arena.saved_abspos_layout_inputs(old.slot), None);
        assert_eq!(arena.saved_abspos_layout_inputs(new.slot), Some(inputs));
        let moved = arena
            .committed_fragment_link(new.slot)
            .expect("new slot must receive the committed fragment");
        assert!(std::sync::Arc::ptr_eq(&moved.fragment, &retained_fragment));
        arena.set_committed_fragment_link(new.slot, fragment_tree::FragmentLink::for_test(new.slot), None);
        assert_eq!(arena.saved_abspos_layout_inputs(new.slot), None);
        arena
            .free_subtree(old.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(new.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn intrinsic_size_cache_entries_go_with_noted_resets_and_slot_reuse() {
        let mut arena = LayoutNodeArena::new();
        let mut scratch = crate::layout::run_state::LayoutScratch::default();
        let first = arena.allocate_for_test();
        scratch.apply_memo_invalidations(&mut arena);
        let key = IntrinsicSizeCacheKey {
            measured_at_other_axis_size: Some(CssPixels::from_raw(64)),
            ..Default::default()
        };
        let value = IntrinsicBlockSizeMeasurement {
            size: CssPixels::from_raw(128),
            depends_on_percentage_block_size: false,
            depends_on_percentage_inline_basis: false,
        };
        let inline_measurement = IntrinsicInlineSizeMeasurement {
            min_content_inline_size: CssPixels::from_raw(96),
            max_content_inline_size: CssPixels::from_raw(192),
            first_line_max_content: super::FirstLineMaxContent::without_floats(CssPixels::from_raw(192)),
            depends_on_percentage_block_size: false,
            depends_on_percentage_inline_basis: false,
            depends_on_block_size: Some(false),
        };
        scratch
            .intrinsic_size_caches
            .max_content_block_size_cache_put(first.slot, key, value);
        scratch
            .intrinsic_size_caches
            .intrinsic_inline_size_measurement_cache_put(first.slot, key, inline_measurement);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .max_content_block_size_cache_get(first.slot, key),
            Some(value)
        );
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .intrinsic_inline_size_measurement_cache_get(first.slot, key),
            Some(inline_measurement)
        );

        arena.invalidate_one(first.slot, super::AncestorInvalidation::ContentChange, true);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .intrinsic_inline_size_measurement_cache_get(first.slot, key),
            Some(inline_measurement),
            "a reset reaches the cache when the stage applies the arena's notes"
        );
        scratch.apply_memo_invalidations(&mut arena);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .max_content_block_size_cache_get(first.slot, key),
            None
        );
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .intrinsic_inline_size_measurement_cache_get(first.slot, key),
            None
        );

        scratch
            .intrinsic_size_caches
            .intrinsic_inline_size_measurement_cache_put(first.slot, key, inline_measurement);
        arena
            .free_subtree(first.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        let second = arena.allocate_for_test();
        assert_eq!(second.slot.slot_index(), first.slot.slot_index());
        assert_ne!(second.slot, first.slot);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .intrinsic_inline_size_measurement_cache_get(second.slot, key),
            None,
            "a reused slot misses by its generation before the stage applies the freeing note"
        );
        scratch.apply_memo_invalidations(&mut arena);
        assert_eq!(
            scratch
                .intrinsic_size_caches
                .intrinsic_inline_size_measurement_cache_get(second.slot, key),
            None
        );
        arena
            .free_subtree(second.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn intrinsic_size_cache_answers_masked_probes_only_from_independent_measurements() {
        let mut arena = LayoutNodeArena::new();
        let mut caches = super::IntrinsicSizeCaches::default();
        caches.cover_slots(64);
        let allocation = arena.allocate_for_test();
        let dependent_allocation = arena.allocate_for_test();
        let key_with_basis = |basis: i32| IntrinsicSizeCacheKey {
            measured_at_other_axis_size: Some(CssPixels::from_raw(64)),
            percentage_basis_block_size: Some(CssPixels::from_raw(basis)),
            quirks_mode_percentage_basis_block_size: Some(CssPixels::from_raw(basis)),
            ..Default::default()
        };
        let key_without_basis = IntrinsicSizeCacheKey {
            measured_at_other_axis_size: Some(CssPixels::from_raw(64)),
            ..Default::default()
        };

        let independent = IntrinsicBlockSizeMeasurement {
            size: CssPixels::from_raw(128),
            depends_on_percentage_block_size: false,
            depends_on_percentage_inline_basis: false,
        };
        caches.max_content_block_size_cache_put(allocation.slot, key_with_basis(100), independent);
        assert_eq!(
            caches.max_content_block_size_cache_get(allocation.slot, key_with_basis(100)),
            Some(independent)
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(allocation.slot, key_with_basis(200)),
            Some(independent)
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(allocation.slot, key_without_basis),
            Some(independent)
        );

        let dependent = IntrinsicBlockSizeMeasurement {
            size: CssPixels::from_raw(256),
            depends_on_percentage_block_size: true,
            depends_on_percentage_inline_basis: false,
        };
        caches.max_content_block_size_cache_put(dependent_allocation.slot, key_without_basis, dependent);
        assert_eq!(
            caches.max_content_block_size_cache_get(dependent_allocation.slot, key_without_basis),
            Some(dependent)
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(dependent_allocation.slot, key_with_basis(100)),
            None
        );
        caches.max_content_block_size_cache_put(dependent_allocation.slot, key_with_basis(100), dependent);
        assert_eq!(
            caches.max_content_block_size_cache_get(dependent_allocation.slot, key_with_basis(100)),
            Some(dependent)
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(dependent_allocation.slot, key_with_basis(200)),
            None
        );

        let key_at_another_inline_size_with_inline_basis = |basis: i32| IntrinsicSizeCacheKey {
            measured_at_other_axis_size: Some(CssPixels::from_raw(96)),
            percentage_basis_inline_size: Some(CssPixels::from_raw(basis)),
            ..key_with_basis(100)
        };
        let observes_inline_basis = IntrinsicBlockSizeMeasurement {
            size: CssPixels::from_raw(512),
            depends_on_percentage_block_size: false,
            depends_on_percentage_inline_basis: true,
        };
        caches.max_content_block_size_cache_put(
            allocation.slot,
            key_at_another_inline_size_with_inline_basis(300),
            observes_inline_basis,
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(allocation.slot, key_at_another_inline_size_with_inline_basis(300)),
            Some(observes_inline_basis)
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(
                allocation.slot,
                IntrinsicSizeCacheKey {
                    percentage_basis_block_size: Some(CssPixels::from_raw(200)),
                    ..key_at_another_inline_size_with_inline_basis(300)
                }
            ),
            Some(observes_inline_basis)
        );
        assert_eq!(
            caches.max_content_block_size_cache_get(allocation.slot, key_at_another_inline_size_with_inline_basis(400)),
            None
        );
        arena
            .free_subtree(allocation.slot)
            .tell_host(&crate::stage::MainThread::for_test());
        arena
            .free_subtree(dependent_allocation.slot)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    fn inline_size_cache_key(
        percentage_basis_block_size: Option<i32>,
        percentage_basis_inline_size: Option<i32>,
        measured_at_block_size: Option<i32>,
    ) -> IntrinsicSizeCacheKey {
        IntrinsicSizeCacheKey {
            measured_at_other_axis_size: measured_at_block_size.map(CssPixels::from_raw),
            percentage_basis_inline_size: percentage_basis_inline_size.map(CssPixels::from_raw),
            percentage_basis_block_size: percentage_basis_block_size.map(CssPixels::from_raw),
            quirks_mode_percentage_basis_block_size: percentage_basis_block_size.map(CssPixels::from_raw),
            measured_in_transposed_frame: false,
        }
    }

    fn inline_size_measurement(
        size: i32,
        dependencies: IntrinsicMeasurementDependencies,
    ) -> IntrinsicInlineSizeMeasurement {
        IntrinsicInlineSizeMeasurement {
            min_content_inline_size: CssPixels::from_raw(size / 2),
            max_content_inline_size: CssPixels::from_raw(size),
            first_line_max_content: super::FirstLineMaxContent::without_floats(CssPixels::from_raw(size)),
            depends_on_percentage_block_size: dependencies.percentage_block_size,
            depends_on_percentage_inline_basis: dependencies.percentage_inline_basis,
            depends_on_block_size: Some(dependencies.block_size),
        }
    }

    fn every_combination_of_key_parts() -> impl Iterator<Item = IntrinsicMeasurementDependencies> {
        (0u8..8).map(|bits| IntrinsicMeasurementDependencies {
            percentage_block_size: bits & 1 != 0,
            percentage_inline_basis: bits & 2 != 0,
            block_size: bits & 4 != 0,
        })
    }

    #[test]
    fn intrinsic_inline_size_cache_answers_probes_through_every_combination_of_masked_key_parts() {
        let mut arena = LayoutNodeArena::new();
        let mut caches = super::IntrinsicSizeCaches::default();
        caches.cover_slots(64);
        let measured_key = inline_size_cache_key(Some(100), Some(300), Some(50));
        for observed_parts in every_combination_of_key_parts() {
            let allocation = arena.allocate_for_test();
            let measurement = inline_size_measurement(128, observed_parts);
            caches.intrinsic_inline_size_measurement_cache_put(allocation.slot, measured_key, measurement);
            for changed_parts in every_combination_of_key_parts() {
                let measured_or_changed =
                    |changed: bool, measured: i32| Some(if changed { measured * 2 } else { measured });
                let probe = inline_size_cache_key(
                    measured_or_changed(changed_parts.percentage_block_size, 100),
                    measured_or_changed(changed_parts.percentage_inline_basis, 300),
                    measured_or_changed(changed_parts.block_size, 50),
                );
                let probe_changes_an_observed_part = (changed_parts.percentage_block_size
                    && observed_parts.percentage_block_size)
                    || (changed_parts.percentage_inline_basis && observed_parts.percentage_inline_basis)
                    || (changed_parts.block_size && observed_parts.block_size);
                assert_eq!(
                    caches.intrinsic_inline_size_measurement_cache_get(allocation.slot, probe),
                    (!probe_changes_an_observed_part).then_some(measurement),
                    "observed {observed_parts:?}, changed {changed_parts:?}"
                );
            }
            arena
                .free_subtree(allocation.slot)
                .tell_host(&crate::stage::MainThread::for_test());
        }
    }

    #[test]
    fn intrinsic_inline_size_cache_masks_the_block_size_of_measurements_that_never_observed_it() {
        let mut arena = LayoutNodeArena::new();
        let mut caches = super::IntrinsicSizeCaches::default();
        caches.cover_slots(64);
        let observes_block_size = IntrinsicMeasurementDependencies {
            block_size: true,
            ..Default::default()
        };
        let key_at_block_size = |block_size: Option<i32>| inline_size_cache_key(None, None, block_size);

        let independent = arena.allocate_for_test();
        let measured_at_definite_block_size = inline_size_measurement(128, IntrinsicMeasurementDependencies::default());
        caches.intrinsic_inline_size_measurement_cache_put(
            independent.slot,
            key_at_block_size(Some(50)),
            measured_at_definite_block_size,
        );
        for probed_block_size in [Some(50), Some(80), None] {
            assert_eq!(
                caches.intrinsic_inline_size_measurement_cache_get(
                    independent.slot,
                    key_at_block_size(probed_block_size)
                ),
                Some(measured_at_definite_block_size)
            );
        }

        let dependent = arena.allocate_for_test();
        let dependent_measurement = inline_size_measurement(256, observes_block_size);
        caches.intrinsic_inline_size_measurement_cache_put(
            dependent.slot,
            key_at_block_size(Some(50)),
            dependent_measurement,
        );
        assert_eq!(
            caches.intrinsic_inline_size_measurement_cache_get(dependent.slot, key_at_block_size(Some(50))),
            Some(dependent_measurement)
        );
        for probed_block_size in [Some(80), None] {
            assert_eq!(
                caches
                    .intrinsic_inline_size_measurement_cache_get(dependent.slot, key_at_block_size(probed_block_size)),
                None
            );
        }

        let measured_without_block_size = inline_size_measurement(512, observes_block_size);
        caches.intrinsic_inline_size_measurement_cache_put(
            dependent.slot,
            key_at_block_size(None),
            measured_without_block_size,
        );
        assert_eq!(
            caches.intrinsic_inline_size_measurement_cache_get(dependent.slot, key_at_block_size(None)),
            Some(measured_without_block_size)
        );
        assert_eq!(
            caches.intrinsic_inline_size_measurement_cache_get(dependent.slot, key_at_block_size(Some(80))),
            None
        );
        assert_eq!(
            caches.intrinsic_inline_size_measurement_cache_get(dependent.slot, key_at_block_size(Some(50))),
            Some(dependent_measurement)
        );

        for allocation in [independent, dependent] {
            arena
                .free_subtree(allocation.slot)
                .tell_host(&crate::stage::MainThread::for_test());
        }
    }
}
