/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::commands::SpatialNodeIndex;
use crate::painting::record::hit_test_items::HitTestFacts;
use crate::painting::record::paint::inline_box::{InlineStrip, InlineStripKind};
use crate::painting::record::paint::text::SelectionStyleAnswer;
use crate::painting::record::{BasePaintFacts, PatternTileKey};
use libgfx_rust::WindingRule;
use std::collections::HashMap;
use std::sync::Arc;

/// The records of a pattern tile, with what recording them noted that a run drawing them takes over.
pub(super) struct PatternTileRecords {
    pub(super) records: Arc<Vec<u8>>,
    /// Whether the records draw a placeholder for an SVG image.
    pub(super) draws_vector_image_placeholders: bool,
    pub(super) image_draws: Vec<crate::painting::record::image_draw_scales::ImageDraw>,
}

const ROWS_PER_PAGE: usize = 64;

struct Page<T> {
    /// The stamp of the last write to a row of the page.
    written_at: u64,
    /// Each row with the slot it was written for, or [`NodeSlotId::INVALID`] for a row not written at the page's stamp.
    // OPTIMIZATION: The invalid slot marks an unwritten row in place of an `Option`, whose tag would cost each row the
    //               alignment of `T` (4 of the 24 bytes of a rect row).
    rows: [(NodeSlotId, T); ROWS_PER_PAGE],
}

/// What was worked out for a row at a stamp, by slot, for as long as the table's users ask at that stamp.
///
/// OPTIMIZATION: The rows are in pages that come to be as rows are written, and a page no row of which is written for
///               a whole stamp is dropped. So the table holds about what its users reached lately, and nothing for the
///               slots of rows they never reach: free slots, and boxes no recording visits.
pub(crate) struct StampedRows<T> {
    pages: Vec<Option<Box<Page<T>>>>,
    /// The stamp the rows are written at.
    stamp: u64,
}

impl<T> Default for StampedRows<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            stamp: 0,
        }
    }
}

impl<T: Copy> StampedRows<T> {
    /// Moves the table on to `stamp`, at which no row written at another stamp is answered, and drops the pages no
    /// row of which was written at the stamp it leaves.
    pub(crate) fn move_to_stamp(&mut self, stamp: u64) {
        if stamp == self.stamp {
            return;
        }
        let left = self.stamp;
        for page in &mut self.pages {
            if page.as_ref().is_some_and(|page| page.written_at != left) {
                *page = None;
            }
        }
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
        self.stamp = stamp;
    }

    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }

    /// What was written for `row` at the table's stamp.
    pub(crate) fn get(&self, row: NodeSlotId) -> Option<T> {
        let index = row.slot_index() as usize;
        let page = self.pages.get(index / ROWS_PER_PAGE)?.as_deref()?;
        if page.written_at != self.stamp {
            return None;
        }
        let (written_for, value) = page.rows[index % ROWS_PER_PAGE];
        (written_for == row && !row.is_invalid()).then_some(value)
    }

    pub(crate) fn set(&mut self, row: NodeSlotId, value: T) {
        let index = row.slot_index() as usize;
        let page_index = index / ROWS_PER_PAGE;
        if self.pages.len() <= page_index {
            self.pages.resize_with(page_index + 1, || None);
        }
        let page = self.pages[page_index].get_or_insert_with(|| {
            Box::new(Page {
                written_at: self.stamp,
                rows: [(NodeSlotId::INVALID, value); ROWS_PER_PAGE],
            })
        });
        if page.written_at != self.stamp {
            // NB: The rows of the page are of an earlier stamp, which the table no longer answers.
            page.rows = [(NodeSlotId::INVALID, value); ROWS_PER_PAGE];
            page.written_at = self.stamp;
        }
        page.rows[index % ROWS_PER_PAGE] = (row, value);
    }
}

/// Reusable workspace borrowed exclusively by one recording at a time. Its values are temporary derived facts, never
/// persistent paint-cache entries or recording output.
#[derive(Default)]
pub(crate) struct RecordingScratch {
    // OPTIMIZATION: The facts are kept as bits, which makes a row 8 bytes where the facts as they are read make it 16.
    base_paint_facts: StampedRows<PackedBasePaintFacts>,
    hit_test_facts: StampedRows<PackedHitTestFacts>,
    pub(super) pattern_tile_records: HashMap<PatternTileKey, PatternTileRecords>,
    pub(super) selection_style_cache: HashMap<u32, Arc<SelectionStyleAnswer>>,
    pub(super) search_text_style_cache: HashMap<u32, Option<Arc<SelectionStyleAnswer>>>,
    pub(super) search_text_current_style_cache: HashMap<u32, Option<Arc<SelectionStyleAnswer>>>,
    pub(super) spelling_error_style_cache: HashMap<u32, Arc<SelectionStyleAnswer>>,
    pub(super) custom_highlight_style_cache:
        HashMap<(u32, crate::css::style::index::StyleAtomID), Option<Arc<SelectionStyleAnswer>>>,
    pub(super) wheel_hit_test_target_cache: HashMap<NodeSlotId, SpatialNodeIndex>,
    /// The strip each inline box sliced across lines draws its background images or its box shadow over, measured
    /// once for all of its pieces.
    pub(crate) inline_strips: HashMap<(NodeSlotId, InlineStripKind), Option<Arc<InlineStrip>>>,
}

macro_rules! memo_table {
    ($get:ident, $set:ident, $table:ident, $type:ty, $packed:ident) => {
        pub(crate) fn $get(&self, paintable: NodeSlotId) -> Option<$type> {
            self.$table.get(paintable).map($packed::unpack)
        }

        pub(crate) fn $set(&mut self, paintable: NodeSlotId, value: $type) {
            self.$table.set(paintable, $packed::pack(value))
        }
    };
}

/// [`BasePaintFacts`] with its flags as bits.
#[derive(Clone, Copy)]
struct PackedBasePaintFacts {
    flags: [u8; 2],
    paint_phase_mask: u8,
}

impl PackedBasePaintFacts {
    fn pack(facts: BasePaintFacts) -> Self {
        let flags = [
            facts.is_visible,
            facts.empty_cells_property_applies,
            facts.has_backdrop_filter,
            facts.has_box_shadow,
            facts.paints_border_image,
            facts.has_fixed_background,
            facts.has_scroll_offset_dependent_background,
            facts.paints_column_rules,
            facts.paints_gap_decorations,
        ]
        .iter()
        .enumerate()
        .fold(0u16, |bits, (index, &flag)| bits | (u16::from(flag) << index));
        Self {
            flags: flags.to_le_bytes(),
            paint_phase_mask: facts.paint_phase_mask,
        }
    }

    fn unpack(self) -> BasePaintFacts {
        let flags = u16::from_le_bytes(self.flags);
        let flag = |index: u32| flags & (1 << index) != 0;
        BasePaintFacts {
            is_visible: flag(0),
            empty_cells_property_applies: flag(1),
            has_backdrop_filter: flag(2),
            has_box_shadow: flag(3),
            paints_border_image: flag(4),
            has_fixed_background: flag(5),
            has_scroll_offset_dependent_background: flag(6),
            paints_column_rules: flag(7),
            paints_gap_decorations: flag(8),
            paint_phase_mask: self.paint_phase_mask,
        }
    }
}

/// [`HitTestFacts`] with its flags and winding rule as bits.
#[derive(Clone, Copy)]
struct PackedHitTestFacts {
    flags: u8,
    svg_hit_areas: u8,
}

impl PackedHitTestFacts {
    fn pack(facts: HitTestFacts) -> Self {
        Self {
            flags: u8::from(facts.visible_for_hit_testing)
                | u8::from(facts.has_resizer) << 1
                | u8::from(facts.could_be_scrolled_horizontally) << 2
                | u8::from(facts.could_be_scrolled_vertically) << 3
                | u8::from(facts.svg_path_winding_rule == WindingRule::EvenOdd) << 4,
            svg_hit_areas: facts.svg_hit_areas,
        }
    }

    fn unpack(self) -> HitTestFacts {
        let flag = |index: u32| self.flags & (1 << index) != 0;
        HitTestFacts {
            visible_for_hit_testing: flag(0),
            has_resizer: flag(1),
            could_be_scrolled_horizontally: flag(2),
            could_be_scrolled_vertically: flag(3),
            svg_hit_areas: self.svg_hit_areas,
            svg_path_winding_rule: if flag(4) {
                WindingRule::EvenOdd
            } else {
                WindingRule::Nonzero
            },
        }
    }
}

const _: () = assert!(size_of::<(NodeSlotId, PackedBasePaintFacts)>() == 8);
const _: () = assert!(size_of::<(NodeSlotId, PackedHitTestFacts)>() == 8);

impl RecordingScratch {
    pub(crate) fn begin_recording(&mut self) {
        let stamp = self.base_paint_facts.stamp() + 1;
        self.base_paint_facts.move_to_stamp(stamp);
        self.hit_test_facts.move_to_stamp(stamp);
        self.clear_temporary_caches();
    }

    // Retain the allocations, but release temporary records and styles before publication.
    pub(super) fn clear_temporary_caches(&mut self) {
        self.pattern_tile_records.clear();
        self.selection_style_cache.clear();
        self.search_text_style_cache.clear();
        self.search_text_current_style_cache.clear();
        self.spelling_error_style_cache.clear();
        self.custom_highlight_style_cache.clear();
        self.wheel_hit_test_target_cache.clear();
        self.inline_strips.clear();
    }

    memo_table!(
        base_paint_facts,
        set_base_paint_facts,
        base_paint_facts,
        BasePaintFacts,
        PackedBasePaintFacts
    );
    memo_table!(
        hit_test_facts,
        set_hit_test_facts,
        hit_test_facts,
        HitTestFacts,
        PackedHitTestFacts
    );
}
