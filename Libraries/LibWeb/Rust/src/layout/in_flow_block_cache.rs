/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reuse of an in-flow block-level child of a block formatting context whose subtree did not change, moved to where
//! the flow now puts it. A block container that does not establish a formatting context is laid out inside its
//! parent's run, so the formatting context run cache cannot see it. Its contents collapse their margins in a margin
//! state of their own, so reuse collapses what they left there with the margins before the box again, as the flow does
//! after laying them out.

use super::*;

/// Everything the layout of an in-flow block container and its subtree reads from outside that subtree, apart from
/// the flow position it starts at and the margins before it. Reuse moves the stored layout by the difference in flow
/// position, and collapses the margins its contents left with those now before it.
///
/// NB: Reuse is exact only while this key covers every such read. A new read of block formatting context or
///     containing block state inside the in-flow child path must be added here. Line clamping reads the position in
///     the formatting context root, so it may not be present for an entry to be stored or used. What the subtree
///     reads of floats is kept in the entry and has to hold where the box is placed now.
#[derive(Clone, PartialEq)]
pub(super) struct InFlowBlockKey {
    pub(super) input: LayoutInput,
    pub(super) containing_block_inline_size: CssPixels,
    pub(super) containing_block_is_right_to_left: bool,
    containing_text_align: u8,
    containing_justify_items: (u8, u8),
    /// The block margins of the child that stretch-fit sizing subtracts, which it treats as zero on a side where the
    /// containing block has no border or padding.
    pub(super) stretch_fit_block_margins: (CssPixels, CssPixels),
    pub(super) incoming_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
    pub(super) run_root: Node,
    pub(super) treat_block_axis_percentage_insets_as_auto_beyond_root: bool,
    pub(super) initial_containing_block_size: (CssPixels, CssPixels),
    pub(super) document_in_quirks_mode: bool,
    pub(super) document_in_limited_quirks_mode: bool,
    /// Whether the margins of the contents that collapse with the block-start margin of the box leave out the quirky
    /// ones, as those collapsing into the block start of a quirks-mode body or table cell do.
    pub(super) contents_ignore_quirky_margins: bool,
}

impl InFlowBlockKey {
    pub(super) fn new(
        run: &FormattingContextRun<'_>,
        input: LayoutInput,
        containing_block_inline_size: CssPixels,
        container_style: StyleValues<'_>,
        stretch_fit_block_margins: (CssPixels, CssPixels),
        incoming_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
        contents_ignore_quirky_margins: bool,
    ) -> Self {
        Self {
            input,
            containing_block_inline_size,
            containing_block_is_right_to_left: container_style.direction() == direction::RTL,
            containing_text_align: container_style.text_align(),
            containing_justify_items: (
                container_style.justify_items(),
                container_style.justify_items_overflow(),
            ),
            stretch_fit_block_margins,
            incoming_outside_marker_line,
            run_root: run.box_,
            treat_block_axis_percentage_insets_as_auto_beyond_root: run
                .treat_block_axis_percentage_insets_as_auto_beyond_root,
            initial_containing_block_size: (
                run.pass.initial_containing_block_inline_size,
                run.pass.initial_containing_block_block_size,
            ),
            document_in_quirks_mode: run.pass.document_in_quirks_mode,
            document_in_limited_quirks_mode: run.pass.document_in_limited_quirks_mode,
            contents_ignore_quirky_margins,
        }
    }
}

#[derive(Clone)]
pub(super) struct FloatsReadByContents {
    pub(super) margins_before_box: block_formatting_context::CollapsedMargins,
    pub(super) stored_in_open_top_margin_group: bool,
    pub(super) introduced_clearance: bool,
    /// Whether the contents read floats before their top margins settled, so that the margins before the box decide
    /// where they read them.
    pub(super) read_before_top_margins_settled: bool,
    pub(super) read_start_from_border_box: Option<CssPixels>,
    pub(super) floats_in_reach: smallvec::SmallVec<[block_formatting_context::FloatInReach; 2]>,
}

/// What the layout of an in-flow block container leaves behind for its parent, apart from the flow position it started
/// at and the margins before it.
#[derive(Clone)]
pub(super) struct InFlowBlockEntry {
    pub(super) key: InFlowBlockKey,
    pub(super) validity: fc_run_cache::FcRunCacheValidity,
    /// The child's cells as its layout left them.
    pub(super) cells: used_values::RootInputCells,
    /// The baselines of the child's contents as its layout left them.
    pub(super) baselines: formatting_context::DerivedBaselines,
    /// The inline offset of the child's content box in its containing block.
    pub(super) content_inline_offset: CssPixels,
    /// What the child's contents left in their margin state, with the top margin group they collapsed into.
    pub(super) margins_left_by_contents: block_formatting_context::BlockMarginState,
    pub(super) floats_read_by_contents: FloatsReadByContents,
    /// The floats the child's contents placed, relative to the child's content box.
    pub(super) floats_placed_by_contents: Vec<block_formatting_context::FloatingBox>,
    pub(super) outgoing_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
    pub(super) depends_on_percentage_block_size: bool,
    /// Whether margins collapse through the child where placing it introduces no clearance.
    pub(super) margins_collapse_through_without_clearance: bool,
    /// The fragment the stored layout placed. The committed subtree is reused only while it is still that fragment.
    pub(super) fragment_identity: u64,
}

/// The in-flow block layouts kept for one slot: the latest one, and the one whose fragment the box committed, which a
/// later layout whose result is not committed must not displace.
#[derive(Clone, Default)]
struct InFlowBlockSlot {
    latest: Option<std::sync::Arc<InFlowBlockEntry>>,
    committed: Option<std::sync::Arc<InFlowBlockEntry>>,
}

/// What a block container hands every in-flow child it lays out, apart from the flow position and the margins before
/// the child. The container works it out once for each layout of its children, and its shift records stand while it
/// stays the same.
#[derive(Clone, PartialEq)]
pub(super) struct ContainerInputs {
    pub(super) container: Node,
    pub(super) child_input: LayoutInput,
    /// Whether the container lays out its contents against its own block size, which decides what the links of its
    /// children hold (see `BlockFormattingContext::size_held_by_in_flow_box`).
    pub(super) lays_out_content_against_its_own_block_size: bool,
    pub(super) containing_block_inline_size: CssPixels,
    pub(super) percentage_block_insets_have_definite_basis: bool,
    pub(super) containing_block_is_right_to_left: bool,
    pub(super) containing_text_align: u8,
    pub(super) containing_justify_items: (u8, u8),
    pub(super) frame: geometry::Frame,
    pub(super) run_root: Node,
    pub(super) treat_block_axis_percentage_insets_as_auto_beyond_root: bool,
    pub(super) initial_containing_block_size: (CssPixels, CssPixels),
    pub(super) document_in_quirks_mode: bool,
    pub(super) document_in_limited_quirks_mode: bool,
}

/// What a container takes from a block-level child it placed, relative to its content box, as its fold of the child
/// reads it.
#[derive(Clone)]
pub(super) struct ShiftedFold {
    pub(super) border_box_block_end: CssPixels,
    pub(super) margin_bottom: CssPixels,
    pub(super) collapses_through: bool,
    pub(super) gives_container_baselines: bool,
    pub(super) baselines_in_containing_block: formatting_context::DerivedBaselines,
}

/// What the shift records of many children of a container share: the margins and outside marker line entering and
/// leaving the child, how its link places it, and where its block-start edge, the flow past it, its first baselines and
/// its reads of floats lie from the block offset of its link. The children of a list mostly share one.
///
/// OPTIMIZATION: Records name their shape by a small index into their container's shapes, so that a record holds only
/// what differs from one child to the next.
#[derive(Clone, PartialEq)]
pub(super) struct ShiftShape {
    pub(super) margins_entering: block_formatting_context::BlockMarginState,
    pub(super) outside_marker_line_entering: Option<block_formatting_context::OutsideMarkerLine>,
    pub(super) margins_leaving: block_formatting_context::BlockMarginState,
    pub(super) outside_marker_line_leaving: Option<block_formatting_context::OutsideMarkerLine>,
    pub(super) placement: fragment_tree::LinkPlacement,
    pub(super) link_inline_offset: CssPixels,
    /// The block offset of the link less the flow position before the child.
    pub(super) link_block_offset_from_flow: CssPixels,
    /// The flow position past the child less the block end of its border box.
    pub(super) flow_after_from_border_box_block_end: CssPixels,
    pub(super) margin_bottom: CssPixels,
    pub(super) collapses_through: bool,
    pub(super) gives_container_baselines: bool,
    /// The first and inline-alignment baselines, from the block offset of the link, and whether there is a last one.
    pub(super) first_baseline_from_link: Option<CssPixels>,
    pub(super) inline_alignment_baseline_from_link: Option<CssPixels>,
    pub(super) has_last_baseline: bool,
    /// The highest position the subtree read floats from, from the block offset of the link, and whether such a read
    /// came before the top margins of a box in the subtree settled.
    pub(super) float_read_start_from_link: Option<CssPixels>,
    pub(super) float_read_before_top_margins_settled: bool,
}

/// Where a clean block-level child sat in its container's flow the last time the container laid it out, from the flow
/// position before it, and what placing it left behind. While nothing in the child's subtree changed, its container
/// hands it the same inputs, no float is in the flow and the same margins and marker line enter it, laying it out again
/// gives the same fragment, moved in the block axis by as much as the flow position before it moved. So the container
/// moves it by that much instead of laying it out and placing it again.
#[derive(Clone)]
pub(super) struct ShiftRecord {
    /// The fragment the child's link placed.
    pub(super) fragment: std::sync::Arc<fragment_tree::Fragment>,
    pub(super) slot: u32,
    pub(super) fragment_cache_epoch: u32,
    /// The block end of the border box of the child, from the block offset of its link.
    pub(super) border_box_block_end_from_link: CssPixels,
    /// The last baseline the child gives its container, from the block offset of its link, where its shape has one.
    pub(super) last_baseline_from_link: CssPixels,
    pub(super) slot_generation: u8,
    pub(super) shape: u8,
}

const _: () = assert!(size_of::<ShiftRecord>() == 32);

impl ShiftRecord {
    pub(super) fn validity(&self) -> fc_run_cache::FcRunCacheValidity {
        fc_run_cache::FcRunCacheValidity {
            slot_generation: self.slot_generation,
            fragment_cache_epoch: self.fragment_cache_epoch,
        }
    }
}

/// The shift records a block container keeps of its in-flow children, in the order of the children, with the inputs
/// it handed them and the shapes the records name.
#[derive(Clone)]
pub(super) struct ContainerShiftRecords {
    pub(super) inputs: ContainerInputs,
    pub(super) shapes: Vec<ShiftShape>,
    /// For each shape, a digest of the parts of it that tell most shapes apart, which a search compares first.
    shape_digests: Vec<u64>,
    pub(super) records: Vec<ShiftRecord>,
}

impl ContainerShiftRecords {
    /// The most shapes a container keeps, which a record names by a byte.
    pub(super) const MAX_SHAPES: usize = u8::MAX as usize + 1;

    /// No records yet, of children laid out with `inputs`.
    pub(super) fn new(inputs: ContainerInputs) -> Self {
        Self {
            inputs,
            shapes: Vec::new(),
            shape_digests: Vec::new(),
            records: Vec::new(),
        }
    }

    fn digest_of(shape: &ShiftShape) -> u64 {
        let pixels = |pixels: CssPixels| u64::from(pixels.raw_value().cast_unsigned());
        let optional_pixels = |value: Option<CssPixels>| value.map_or(u64::MAX, pixels);
        [
            pixels(shape.link_inline_offset),
            pixels(shape.link_block_offset_from_flow),
            pixels(shape.flow_after_from_border_box_block_end),
            pixels(shape.margin_bottom),
            optional_pixels(shape.first_baseline_from_link),
            optional_pixels(shape.inline_alignment_baseline_from_link),
            optional_pixels(shape.float_read_start_from_link),
            u64::from(shape.collapses_through)
                | u64::from(shape.gives_container_baselines) << 1
                | u64::from(shape.has_last_baseline) << 2
                | u64::from(shape.float_read_before_top_margins_settled) << 3,
        ]
        .into_iter()
        .fold(0, |digest, part| {
            (digest ^ part).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)
        })
    }

    /// The index of `shape` among the shapes, if it is one.
    pub(super) fn index_of_shape(&self, shape: &ShiftShape) -> Option<u8> {
        let digest = Self::digest_of(shape);
        let index = self
            .shape_digests
            .iter()
            .zip(&self.shapes)
            .position(|(kept_digest, kept)| *kept_digest == digest && kept == shape)?;
        u8::try_from(index).ok()
    }

    /// Adds `shape`, which is not one of the shapes yet, and returns its index, where there is room.
    pub(super) fn add_shape(&mut self, shape: ShiftShape) -> Option<u8> {
        if self.shapes.len() >= Self::MAX_SHAPES {
            return None;
        }
        self.shape_digests.push(Self::digest_of(&shape));
        self.shapes.push(shape);
        u8::try_from(self.shapes.len() - 1).ok()
    }

    fn heap_size(&self) -> usize {
        crate::heap_size::vec_bytes(&self.shapes)
            + crate::heap_size::vec_bytes(&self.shape_digests)
            + crate::heap_size::vec_bytes(&self.records)
    }
}

/// Per-document store of in-flow block layouts, surviving across layout passes in the layout stage's scratch.
#[derive(Default)]
pub(crate) struct InFlowBlockCacheStore {
    /// Written in place, while a fork of the arena reads them as they were when it was made.
    entries: super::pass_column::ForkSharedRows<InFlowBlockSlot>,
    /// The shift records of the block containers that keep any, by the container's slot, written in place like the
    /// entries. A container takes its records out while it lays out its children and puts them back after. They
    /// outlive the container's own entries, which a change below the container drops, as the inputs a change below it
    /// leaves the same are what lets its clean children move instead of being laid out again.
    ///
    /// OPTIMIZATION: They are kept apart from the entries, so that only the chunks of slots of containers that keep
    ///               records grow rows for them.
    shift_records: super::pass_column::ForkSharedRows<Option<std::sync::Arc<ContainerShiftRecords>>>,
}

impl InFlowBlockCacheStore {
    /// The bytes of the slots and of the entries and shift records they hold.
    pub(crate) fn heap_size(&self, sizer: &mut crate::heap_size::HeapSizer) -> usize {
        let shift_records = self.shift_records.heap_size(|records| {
            records.as_ref().map_or(0, |records| {
                let shallow = sizer.arc_shallow(records);
                if shallow == 0 {
                    return 0;
                }
                shallow + records.heap_size()
            })
        });
        shift_records
            + self.entries.heap_size(|slot| {
                [&slot.latest, &slot.committed]
                    .into_iter()
                    .flatten()
                    .map(|entry| {
                        let shallow = sizer.arc_shallow(entry);
                        if shallow == 0 {
                            return 0;
                        }
                        shallow
                            + crate::heap_size::vec_bytes(&entry.floats_placed_by_contents)
                            + crate::heap_size::small_vec_bytes(&entry.floats_read_by_contents.floats_in_reach)
                    })
                    .sum::<usize>()
            })
    }

    pub(super) fn fork(&self) -> Self {
        Self {
            entries: self.entries.fork(),
            shift_records: self.shift_records.fork(),
        }
    }

    pub(super) fn cover_slots(&mut self, slot_count: usize) {
        self.entries.cover_slots(slot_count);
        self.shift_records.cover_slots(slot_count);
    }

    /// Takes out the shift records of the container `inputs` names, which it lays out its children with: those it
    /// kept where it handed them the same inputs then, or none. The container puts them back once it laid out its
    /// children.
    pub(super) fn take_shift_records(&self, inputs: ContainerInputs) -> std::sync::Arc<ContainerShiftRecords> {
        let slot = inputs.container.slot_index() as usize;
        let kept = self
            .shift_records
            .with_row(slot, |row| row.is_some_and(Option::is_some))
            .then(|| self.shift_records.with_row_mut(slot, Option::take))
            .flatten();
        if let Some(kept) = kept.filter(|kept| kept.inputs == inputs) {
            return kept;
        }
        std::sync::Arc::new(ContainerShiftRecords::new(inputs))
    }

    /// Puts back the shift records a container took out, where it keeps any.
    pub(super) fn put_back_shift_records(&self, records: std::sync::Arc<ContainerShiftRecords>) {
        if records.records.is_empty() {
            return;
        }
        self.shift_records
            .with_row_mut(records.inputs.container.slot_index() as usize, |row| {
                *row = Some(records);
            });
    }

    /// The stored layout of the box in `slot` for `key` that placed the fragment the box committed, `committed_identity`.
    pub(super) fn matching(
        &self,
        slot: u32,
        validity: fc_run_cache::FcRunCacheValidity,
        key: &InFlowBlockKey,
        committed_identity: u64,
    ) -> Option<std::sync::Arc<InFlowBlockEntry>> {
        self.entries.with_row(slot as usize, |slot| {
            [&slot?.committed, &slot?.latest]
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry.validity == validity && entry.key == *key && entry.fragment_identity == committed_identity
                })
                .cloned()
        })
    }

    /// Stores `entry`, keeping the entry that placed the box's committed fragment, `committed_identity`.
    pub(super) fn store(&self, slot: u32, entry: InFlowBlockEntry, committed_identity: Option<u64>) {
        self.entries.with_row_mut(slot as usize, |slot| {
            let places_committed_fragment = |entry: &Option<std::sync::Arc<InFlowBlockEntry>>| {
                entry
                    .as_ref()
                    .is_some_and(|entry| Some(entry.fragment_identity) == committed_identity)
            };
            if places_committed_fragment(&slot.latest) {
                slot.committed = slot.latest.take();
            } else if !places_committed_fragment(&slot.committed) {
                slot.committed = None;
            }
            // An entry nothing else holds is written in place rather than allocated again.
            if let Some(existing) = slot.latest.as_mut().and_then(std::sync::Arc::get_mut) {
                *existing = entry;
                return;
            }
            slot.latest = Some(std::sync::Arc::new(entry));
        });
    }

    pub(crate) fn remove_entry(&mut self, slot: u32) {
        self.entries.reset_row_where(slot as usize, |entries| {
            entries.latest.is_some() || entries.committed.is_some()
        });
    }

    /// Forgets the shift records of the container in `slot`, which left its committed subtree or the arena.
    pub(crate) fn forget_shift_records(&mut self, slot: u32) {
        self.shift_records.reset_row_where(slot as usize, Option::is_some);
    }
}
