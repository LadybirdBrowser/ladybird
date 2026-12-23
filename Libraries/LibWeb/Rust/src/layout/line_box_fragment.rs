/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use ak::character_types::is_ascii_space;

pub(crate) const GLYPH_TEXT_TYPE_COMMON: u8 = 0;
pub(crate) const GLYPH_TEXT_TYPE_CONTEXT_DEPENDENT: u8 = 1;
pub(crate) const GLYPH_TEXT_TYPE_END_PADDING: u8 = 2;
pub(crate) const GLYPH_TEXT_TYPE_LTR: u8 = 3;
pub(crate) const GLYPH_TEXT_TYPE_RTL: u8 = 4;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GlyphData {
    pub(crate) glyphs: libgfx_rust::text_layout::GlyphBuffer,
    pub(crate) font: libgfx_rust::font::FontHandle,
    /// The language the glyphs were shaped in.
    pub(crate) language: libgfx_rust::text_layout::ShapingLanguage,
    pub(crate) text_type: u8,
    // GlyphRun::width is not updated by the C++ fragment merge machine.
    pub(crate) width: f32,
    /// Whether the glyphs are set upright in vertical text, one em apart along the inline axis.
    pub(crate) is_upright: bool,
    /// How much the glyphs are drawn narrower than they are shaped, to fit a horizontal-in-vertical composition in 1em.
    pub(crate) horizontal_scale: f32,
    /// Where merging more glyphs into the run last left it.
    pub(crate) derived_placements_end: Option<libgfx_rust::text_layout::DerivedPlacementsEnd>,
}

/// The glyphs of a text item and the font they are set in, which a line merges into a fragment or makes one of.
pub(crate) struct ItemGlyphRun<'run> {
    pub(crate) glyphs: std::borrow::Cow<'run, libgfx_rust::text_layout::GlyphBuffer>,
    pub(crate) font: &'run libgfx_rust::font::FontHandle,
    pub(crate) language: libgfx_rust::text_layout::ShapingLanguage,
    pub(crate) text_type: u8,
    pub(crate) width: f32,
    pub(crate) is_upright: bool,
}

impl ItemGlyphRun<'_> {
    /// The glyph run of a fragment made of these glyphs alone, which shares them with the shape they came from until
    /// merging more into it changes them.
    pub(crate) fn into_glyph_data(self) -> GlyphData {
        GlyphData {
            glyphs: self.glyphs.into_owned(),
            font: self.font.clone(),
            language: self.language,
            text_type: self.text_type,
            width: self.width,
            is_upright: self.is_upright,
            horizontal_scale: 1.0,
            derived_placements_end: None,
        }
    }
}

// The advance of a run's trailing whitespace, recorded at shaping time so that trimming it subtracts exactly what
// shaping added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrailingWhitespace {
    /// NB: A u32, as the UTF-16 text it counts in is; every committed fragment keeps one of these.
    pub(crate) length_in_code_units: u32,
    pub(crate) inline_size: CssPixels,
    /// The inline size of the ASCII white space at the very end alone, which is what intrinsic sizing takes off: An
    /// ideographic space that hangs at the end of a line still counts toward the intrinsic sizes.
    pub(crate) ascii_inline_size: CssPixels,
}

const _: () = assert!(size_of::<TrailingWhitespace>() == 12);

/// A count of UTF-16 code units, which fits in a u32 as the length of the text it counts in does.
pub(crate) fn code_units_u32(length_in_code_units: usize) -> u32 {
    u32::try_from(length_in_code_units).expect("UTF-16 text lengths fit in a u32")
}

impl TrailingWhitespace {
    pub(super) fn append_text(&mut self, length: usize, trailing: Self) {
        if trailing.length_in_code_units as usize == length {
            *self += trailing;
        } else {
            *self = trailing;
        }
    }
}

impl std::ops::AddAssign for TrailingWhitespace {
    fn add_assign(&mut self, other: Self) {
        self.length_in_code_units += other.length_in_code_units;
        self.inline_size += other.inline_size;
        self.ascii_inline_size += other.ascii_inline_size;
    }
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct BlockEllipsisText {
    pub(crate) soft_wrap_offsets: Vec<usize>,
    /// Shaping run ends as UTF-16 offsets in the text node, paired with their original text types.
    pub(crate) runs: Vec<(usize, u8)>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct LineBoxFragmentData {
    pub(crate) record: inline_content::FragmentRecord,
    pub(crate) glyphs: Option<GlyphData>,
    pub(super) bidi_position: Option<bidi::Position>,
    /// Visual sequence on a reordered line, independent of overlap from negative inline margins.
    pub(super) bidi_visual_index: u32,
    /// The advances contributed by margins, borders and padding on either side of this fragment in logical order.
    pub(super) bidi_edges: (CssPixels, CssPixels),
    pub(super) bidi_edges_on_left: CssPixels,
    pub(super) bidi_inline_box_edges: Option<Box<bidi::InlineBoxEdges>>,
    pub(crate) insert_position: f32,
    pub(crate) current_insert_direction: u8,
    pub(crate) has_text_overflow_ellipsis: bool,
    pub(crate) has_soft_wrap_opportunity_after: bool,
    /// Shaping boundaries and internal soft wraps needed to shorten text for a standard block ellipsis.
    pub(crate) block_ellipsis_text: Option<Box<BlockEllipsisText>>,
    pub(super) is_ruby_annotation: bool,
    pub(crate) is_fully_truncated: bool,
    /// Whether the fragment is fully truncated because a text-overflow ellipsis took its place. Such a fragment only
    /// paints nothing: It's still on its line, so it still counts toward the line's height and baseline.
    pub(crate) is_hidden_by_text_overflow: bool,
    pub(crate) trailing_whitespace: TrailingWhitespace,
    pub(crate) text_utf16: *const u16,
    pub(crate) text_length_in_code_units: usize,
    /// For the fragment of an element item, the sizes and box sides of its box, as the item carries them.
    pub(crate) box_cells: Option<used_values::RootInputCells>,
}

#[derive(Clone, Copy)]
pub(crate) struct FragmentBuildFacts {
    pub(crate) style_source: Node,
    pub(crate) is_atomic_inline: bool,
    pub(crate) white_space_collapse: u8,
    pub(crate) text_utf16: *const u16,
    pub(crate) text_length_in_code_units: usize,
}

impl std::ops::Deref for LineBoxFragmentData {
    type Target = inline_content::FragmentRecord;
    fn deref(&self) -> &Self::Target {
        &self.record
    }
}

impl std::ops::DerefMut for LineBoxFragmentData {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.record
    }
}

impl LineBoxFragmentData {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        layout_node: Node,
        start: usize,
        length_in_code_units: usize,
        inline_offset: CssPixels,
        block_offset: CssPixels,
        inline_length: CssPixels,
        block_length: CssPixels,
        border_box_block_start: CssPixels,
        direction: u8,
        writing_mode: u8,
        glyphs: Option<GlyphData>,
        facts: FragmentBuildFacts,
    ) -> Self {
        let record = inline_content::FragmentRecord {
            layout_node,
            style_source: facts.style_source,
            start: code_units_u32(start),
            length_in_code_units: code_units_u32(length_in_code_units),
            inline_offset,
            block_offset,
            relpos_delta: FfiCssPixelPoint::default(),
            inline_length,
            block_length,
            border_box_block_start,
            baseline: CssPixels::default(),
            accumulated_vertical_shift: CssPixels::default(),
            direction,
            writing_mode,
            is_block_ellipsis: false,
            is_text_overflow_ellipsis: false,
            is_atomic_inline: facts.is_atomic_inline,
            white_space_collapse: facts.white_space_collapse,
            content_baselines: None,
            line_index: 0,
            dom_start_offset_in_node: 0,
            dom_end_offset_in_node: 0,
            dom_end_offset_with_trailing_whitespace: 0,
            trimmed_trailing_whitespace: TrailingWhitespace::default(),
            glyph_run: None,
        };
        let mut fragment = Self::with_record(record, glyphs);
        fragment.text_utf16 = facts.text_utf16;
        fragment.text_length_in_code_units = facts.text_length_in_code_units;
        fragment
    }

    pub(crate) fn with_record(record: inline_content::FragmentRecord, glyphs: Option<GlyphData>) -> Self {
        let mut fragment = Self {
            record,
            glyphs,
            bidi_position: None,
            bidi_visual_index: u32::MAX,
            bidi_edges: Default::default(),
            bidi_edges_on_left: Default::default(),
            bidi_inline_box_edges: None,
            insert_position: 0.0,
            current_insert_direction: direction::LTR,
            has_text_overflow_ellipsis: false,
            has_soft_wrap_opportunity_after: false,
            block_ellipsis_text: None,
            is_ruby_annotation: false,
            is_fully_truncated: false,
            is_hidden_by_text_overflow: false,
            trailing_whitespace: TrailingWhitespace::default(),
            text_utf16: std::ptr::null(),
            text_length_in_code_units: 0,
            box_cells: None,
        };
        if let Some(glyphs) = &fragment.glyphs {
            fragment.current_insert_direction = fragment.resolve_glyph_run_direction(glyphs.text_type);
            if fragment.direction == direction::RTL {
                fragment.insert_position = fragment.inline_length.to_double() as f32;
            }
        }
        fragment
    }

    /// The sizes and box sides of the box of the fragment of an element item.
    #[track_caller]
    pub(crate) fn box_cells(&self) -> used_values::RootInputCells {
        self.box_cells
            .expect("the fragment of an element item carries the cells of its box")
    }

    pub(crate) fn text(&self) -> &[u16] {
        if self.length_in_code_units() == 0 || self.is_block_ellipsis || self.is_text_overflow_ellipsis {
            return &[];
        }
        assert!(!self.text_utf16.is_null());
        assert!(self.start() + self.length_in_code_units() <= self.text_length_in_code_units);
        // SAFETY: The text snapshot owns this buffer for the layout-state
        // lifetime, and the asserted range comes from its chunk snapshot.
        unsafe { ak::slice_from_raw_parts(self.text_utf16.add(self.start()), self.length_in_code_units()) }
    }

    pub(super) fn collapsible_trailing_whitespace(&self) -> TrailingWhitespace {
        let whitespace = self.trailing_whitespace;
        if whitespace.length_in_code_units == 0 {
            return whitespace;
        }
        let length_in_code_units = self
            .text()
            .iter()
            .rev()
            .take(whitespace.length_in_code_units as usize)
            .take_while(|&&unit| is_ascii_space(unit))
            .count();
        TrailingWhitespace {
            length_in_code_units: length_in_code_units as u32,
            inline_size: whitespace.ascii_inline_size,
            ascii_inline_size: whitespace.ascii_inline_size,
        }
    }

    pub(super) fn remove_trailing_whitespace(&mut self, whitespace: TrailingWhitespace) {
        self.length_in_code_units -= whitespace.length_in_code_units;
        self.inline_length -= whitespace.inline_size;
        if whitespace.length_in_code_units > 0 {
            self.remove_glyphs_from(self.length_in_code_units());
        }
        self.trailing_whitespace.length_in_code_units -= whitespace.length_in_code_units;
        self.trailing_whitespace.inline_size -= whitespace.inline_size;
        self.trailing_whitespace.ascii_inline_size -= whitespace.ascii_inline_size;
        self.record.trimmed_trailing_whitespace += whitespace;
    }

    /// Removes the glyphs of the clusters from `end`, a code unit offset into this fragment, on, and makes the glyph
    /// run as wide as the fragment's new inline length. A removed RTL glyph comes before the rest of its run on the line,
    /// so the glyphs to its right close up behind it. A removed LTR glyph ends its run, so nothing moves.
    fn remove_glyphs_from(&mut self, end: usize) {
        let inline_length = self.inline_length.to_double() as f32;
        let Some(glyph_data) = &mut self.glyphs else { return };
        let end = u32::try_from(end).expect("text offset fits a shaping cluster index");
        let mut glyphs = glyph_data.glyphs.placed().enumerate();
        let Some((first_removed, first)) = glyphs.find(|(_, placed)| placed.cluster_start >= end) else {
            return;
        };
        glyph_data.width = inline_length;
        glyph_data.derived_placements_end = None;
        // OPTIMIZATION: Trimming a left-to-right suffix moves no glyphs. Truncate in place so a run whose
        //               placements follow from its advances still needs no placement per glyph.
        if !first.is_rtl && glyphs.all(|(_, placed)| !placed.is_rtl && placed.cluster_start >= end) {
            glyph_data.glyphs.truncate(first_removed);
            return;
        }
        let removed_rtl: Vec<_> = glyph_data
            .glyphs
            .placed()
            .filter(|placed| placed.cluster_start >= end && placed.is_rtl)
            .map(|placed| (placed.x, placed.glyph.advance))
            .collect();
        let mut retained = libgfx_rust::text_layout::GlyphBuffer::default();
        retained.reserve(glyph_data.glyphs.len());
        for placed in glyph_data.glyphs.placed().filter(|placed| placed.cluster_start < end) {
            let closed_up: f32 = removed_rtl
                .iter()
                .filter(|&&(x, _)| x < placed.x)
                .map(|&(_, advance)| advance)
                .sum();
            retained.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                x: placed.x - closed_up,
                ..placed
            });
        }
        glyph_data.glyphs = retained;
    }

    pub(crate) fn reshape_prefix_for_block_ellipsis(
        &self,
        full_text: &[u16],
        end: usize,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> (CssPixels, GlyphData) {
        let glyphs = self.glyphs.as_ref().expect("a text prefix has glyphs");
        let text = self
            .block_ellipsis_text
            .as_ref()
            .expect("a text prefix has shaping boundaries");
        let mut prefix: Option<Self> = None;
        let mut start = self.start();
        for &(run_end, text_type) in &text.runs {
            let run_end = run_end.min(end);
            if run_end <= start {
                continue;
            }
            let shape = libgfx_rust::text_layout::shape_text_shared(
                &glyphs.font,
                &full_text[start..run_end],
                libgfx_rust::text_layout::TextType::try_from(text_type).expect("invalid Gfx::GlyphRun::TextType"),
                letter_spacing,
                word_spacing,
                text_chunker::joining_context(full_text, start..run_end),
                glyphs.is_upright,
                glyphs.language,
            );
            let inline_size = CssPixels::nearest_value_for_f32(shape.width());
            let run = ItemGlyphRun {
                glyphs: std::borrow::Cow::Borrowed(shape.glyphs()),
                font: &glyphs.font,
                language: glyphs.language,
                text_type,
                width: shape.width(),
                is_upright: glyphs.is_upright,
            };
            if let Some(prefix) = &mut prefix {
                prefix.append_glyph_run(&run, inline_size, start - self.start());
            } else {
                let mut record = self.record.clone();
                record.inline_length = inline_size;
                prefix = Some(Self::with_record(record, Some(run.into_glyph_data())));
            }
            start = run_end;
            if start == end {
                break;
            }
        }
        let prefix = prefix.expect("a soft wrap retains a nonempty text prefix");
        let inline_size = prefix.inline_length;
        let mut glyphs = prefix.glyphs.unwrap();
        glyphs.width = inline_size.to_double() as f32;
        (inline_size, glyphs)
    }

    /// Whether the fragment counts toward the height and baseline of its line: Content that a block overflow ellipsis
    /// displaced doesn't, but content that a text-overflow ellipsis hides does.
    pub(crate) fn takes_part_in_line_alignment(&self) -> bool {
        !self.is_fully_truncated || self.is_hidden_by_text_overflow
    }

    /// Whether line alignment places the fragment on its line: The box of an atomic inline that a block overflow
    /// ellipsis displaced is hidden but stays where its line puts it, even though it doesn't count toward the line.
    pub(crate) fn is_placed_by_line_alignment(&self) -> bool {
        self.takes_part_in_line_alignment() || self.is_atomic_inline
    }

    pub(crate) fn ends_in_whitespace(&self) -> bool {
        self.text().last().is_some_and(|code_unit| is_ascii_space(*code_unit))
    }

    pub(super) fn is_bidi_inline_edge(&self) -> bool {
        self.bidi_position.is_some() && self.length_in_code_units() == 0 && !self.is_atomic_inline
    }

    pub(crate) fn is_justifiable_whitespace(&self) -> bool {
        self.text() == [b' ' as u16]
    }

    /// L1 can give a fragment of trailing whitespace the opposite direction from its shaping run.
    pub(super) fn set_bidi_whitespace_direction(&mut self, direction: u8) {
        let width = self.inline_length.to_double() as f32;
        let Some(glyphs) = &mut self.glyphs else { return };
        let text_type = if direction == direction::RTL {
            GLYPH_TEXT_TYPE_RTL
        } else {
            GLYPH_TEXT_TYPE_LTR
        };
        if glyphs.text_type == text_type {
            return;
        }
        let old: Vec<_> = glyphs.glyphs.placed().collect();
        let mut reordered = libgfx_rust::text_layout::GlyphBuffer::default();
        reordered.reserve(old.len());
        for cluster in old.chunk_by(|a, b| a.cluster_start == b.cluster_start).rev() {
            let advance: f32 = cluster.iter().map(|glyph| glyph.glyph.advance).sum();
            let shift = width - 2.0 * cluster[0].x - advance;
            for &glyph in cluster {
                reordered.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                    x: glyph.x + shift,
                    is_rtl: direction == direction::RTL,
                    ..glyph
                });
            }
        }
        glyphs.glyphs = reordered;
        glyphs.text_type = text_type;
        glyphs.derived_placements_end = None;
        self.current_insert_direction = direction;
    }

    fn resolve_glyph_run_direction(&self, text_type: u8) -> u8 {
        match text_type {
            GLYPH_TEXT_TYPE_COMMON | GLYPH_TEXT_TYPE_CONTEXT_DEPENDENT | GLYPH_TEXT_TYPE_END_PADDING => self.direction,
            GLYPH_TEXT_TYPE_LTR => direction::LTR,
            GLYPH_TEXT_TYPE_RTL => direction::RTL,
            _ => panic!("invalid glyph text type"),
        }
    }

    pub(super) fn can_merge_text(&self, node: Node, start: usize, glyphs: &ItemGlyphRun<'_>) -> bool {
        !self.has_soft_wrap_opportunity_after
            && self.layout_node == node
            && self.glyphs.as_ref().is_some_and(|previous| {
                previous.font == *glyphs.font
                    && previous.language == glyphs.language
                    && previous.is_upright == glyphs.is_upright
            })
            && self.start() + self.length_in_code_units() == start
    }

    pub(super) fn merge_text(
        &mut self,
        length: usize,
        glyphs: &ItemGlyphRun<'_>,
        inline_size: CssPixels,
        trailing_whitespace: TrailingWhitespace,
    ) {
        let text_offset = self.length_in_code_units();
        let merged_length = text_offset + length;
        self.set_length_in_code_units(merged_length);
        self.append_glyph_run(glyphs, inline_size, text_offset);
        self.trailing_whitespace.append_text(length, trailing_whitespace);
    }

    pub(crate) fn append_glyph_run(&mut self, run: &ItemGlyphRun<'_>, run_inline_size: CssPixels, text_offset: usize) {
        let text_offset = u32::try_from(text_offset).expect("text offset fits a shaping cluster index");
        match self.direction {
            direction::LTR => self.append_glyph_run_ltr(run, run_inline_size, text_offset),
            direction::RTL => self.append_glyph_run_rtl(run, run_inline_size, text_offset),
            _ => panic!("invalid direction"),
        }
    }

    fn append_glyph_run_ltr(&mut self, run: &ItemGlyphRun<'_>, run_inline_size: CssPixels, text_offset: u32) {
        let run_direction = self.resolve_glyph_run_direction(run.text_type);
        let inline_offset = self.inline_length.to_double() as f32;

        if self.current_insert_direction != run_direction {
            if run_direction == direction::RTL {
                self.insert_position = inline_offset;
            }
            self.current_insert_direction = run_direction;
        }

        let insert_position = self.insert_position;
        let glyph_data = self.glyphs.as_mut().expect("merged fragment must have a glyph run");
        if run_direction == direction::LTR
            && glyph_data.glyphs.append_keeping_placements_derived(
                &mut glyph_data.derived_placements_end,
                &run.glyphs,
                inline_offset,
                text_offset,
            )
        {
            self.inline_length += run_inline_size;
            return;
        }
        let existing = &mut glyph_data.glyphs;
        existing.reserve(run.glyphs.len());
        match run_direction {
            direction::LTR => {
                for placed in run.glyphs.placed() {
                    existing.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                        x: placed.x + inline_offset,
                        cluster_start: placed.cluster_start + text_offset,
                        ..placed
                    });
                }
            }
            direction::RTL => {
                let run_offset = run_inline_size.to_double() as f32;
                existing.update_positions(|_, x, _| {
                    if *x >= insert_position {
                        *x += run_offset;
                    }
                });
                for placed in run.glyphs.placed() {
                    existing.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                        x: placed.x + insert_position,
                        cluster_start: placed.cluster_start + text_offset,
                        ..placed
                    });
                }
            }
            _ => unreachable!(),
        }
        self.inline_length += run_inline_size;
    }

    fn append_glyph_run_rtl(&mut self, run: &ItemGlyphRun<'_>, run_inline_size: CssPixels, text_offset: u32) {
        let run_direction = self.resolve_glyph_run_direction(run.text_type);
        let run_offset = run_inline_size.to_double() as f32;

        if self.current_insert_direction != run_direction {
            if run_direction == direction::LTR {
                self.insert_position = 0.0;
            }
            self.current_insert_direction = run_direction;
        }

        let insert_position = self.insert_position;
        let existing = &mut self
            .glyphs
            .as_mut()
            .expect("merged fragment must have a glyph run")
            .glyphs;
        existing.reserve(run.glyphs.len());
        match run_direction {
            direction::LTR => {
                existing.update_positions(|_, x, _| {
                    if *x >= insert_position {
                        *x += run_offset;
                    }
                });
                for placed in run.glyphs.placed() {
                    existing.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                        x: placed.x + insert_position,
                        cluster_start: placed.cluster_start + text_offset,
                        ..placed
                    });
                }
            }
            direction::RTL => {
                if run.text_type != GLYPH_TEXT_TYPE_END_PADDING {
                    existing.update_positions(|_, x, _| *x += run_offset);
                }
                for placed in run.glyphs.placed() {
                    existing.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                        cluster_start: placed.cluster_start + text_offset,
                        ..placed
                    });
                }
            }
            _ => unreachable!(),
        }

        self.inline_length += run_inline_size;
        self.insert_position += run_offset;
    }
}
