/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What painting reads of the styles that first formatted lines have.
//! https://drafts.csswg.org/css-pseudo-4/#first-line-pseudo

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::writing_mode;
use crate::css::css_pixels::CssPixelRect;
use crate::layout::first_line::FirstLineStyleTable;
use crate::layout::inline_content::LineRecord;
use crate::layout::line_builder::content_area_bounds;
use crate::layout::node_data::NodeSlotId;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_data::FragmentRecord;
use crate::painting::space::Space;

/// The styles that the content of one line is painted with.
pub(crate) struct LineStyles<'a, Source: PaintRead> {
    source: &'a Source,
    block: NodeSlotId,
    /// The styles in place of those the rows hold, on a first formatted line that has such styles.
    first_line_styles: Option<&'a FirstLineStyleTable>,
}

impl<'a, Source: PaintRead> LineStyles<'a, Source> {
    /// The styles on the line at `line_index` of `block`.
    pub(crate) fn of_line(source: &'a Source, block: NodeSlotId, line_index: u32) -> Self {
        let table = source.first_line_styles();
        // OPTIMIZATION: Hardly any document has a ::first-line, and the rest needs no lookups to tell.
        let has_first_line_styles = !table.is_empty()
            && table.contains_key(&block)
            && first_formatted_line(source.committed_side_data(block).lines()) == Some(line_index as usize);
        Self {
            source,
            block,
            first_line_styles: has_first_line_styles.then_some(table),
        }
    }

    pub(crate) fn of_fragment(source: &'a Source, block: NodeSlotId, fragment: &FragmentRecord) -> Self {
        // https://drafts.csswg.org/css-overflow-4/#block-ellipsis
        // "The block overflow ellipsis must not be included in either the ::first-letter nor the ::first-line
        // pseudo-elements."
        if fragment.is_block_ellipsis {
            return Self {
                source,
                block,
                first_line_styles: None,
            };
        }
        Self::of_line(source, block, fragment.line_index)
    }

    /// The style that `node` has on the line.
    pub(crate) fn style(&self, node: NodeSlotId) -> Option<ComputedValuesView<'a>> {
        if let Some(style) = self.first_line_styles.and_then(|styles| styles.get(&node)) {
            return Some(style.style());
        }
        self.source.node_style_if_live(node)
    }

    /// The style of the `::first-line` pseudo-element the line is in.
    pub(crate) fn first_line_pseudo_element(&self) -> Option<ComputedValuesView<'a>> {
        self.first_line_styles?.get(&self.block)?.pseudo_element()
    }

    /// The opacity that the `::first-line` pseudo-element gives what it holds.
    pub(crate) fn first_line_opacity(&self) -> f32 {
        self.first_line_pseudo_element()
            .map_or(1.0, |style| style.effects().opacity)
    }
}

/// The index of the first line of `lines` that holds content. Lines that only move past floats come before it.
fn first_formatted_line(lines: &[LineRecord]) -> Option<usize> {
    lines
        .iter()
        .position(|line| line.fragment_count > 0 || line.has_forced_break)
}

/// Whether a line of `block` is in a `::first-line`, whose background is painted beneath the line's content.
pub(crate) fn has_first_line_pseudo_element(source: &impl PaintRead, block: NodeSlotId) -> bool {
    let table = source.first_line_styles();
    !table.is_empty() && table.contains_key(&block)
}

/// The box around the text of the first formatted line of `block` that its `::first-line` paints a background in, in
/// `space`, and that pseudo-element's style.
pub(crate) fn first_line_background_box<Source: PaintRead + GeometryRead>(
    source: &Source,
    block: NodeSlotId,
    space: Space,
) -> Option<(CssPixelRect, ComputedValuesView<'_>)> {
    let table = source.first_line_styles();
    if table.is_empty() {
        return None;
    }
    let entry = table.get(&block)?;
    let pseudo_element = entry.pseudo_element()?;
    let side = source.committed_side_data(block);
    let lines = side.lines();
    let line_index = first_formatted_line(lines)?;
    let line = &lines[line_index];
    // FIXME: Leave out how far relative positioning moves the content, which doesn't move the line.
    let mut boxes = side
        .fragments()
        .iter()
        .skip(line.first_fragment as usize)
        .take(line.fragment_count as usize)
        .map(super::text_fragment::rect_in_containing_block)
        .chain(
            side.inline_box_pieces()
                .iter()
                .filter(|piece| piece.line_index as usize == line_index && !piece.is_geometry_only_placeholder)
                .map(|piece| piece.border_box_rect.into()),
        );
    let mut rect: CssPixelRect = boxes.next()?;
    for other in boxes {
        // NB: Content without an inline size still takes its place on the line.
        let (left, top) = (rect.left().min(other.left()), rect.top().min(other.top()));
        let (right, bottom) = (rect.right().max(other.right()), rect.bottom().max(other.bottom()));
        rect = CssPixelRect::new(left, top, right - left, bottom - top);
    }
    if line.writing_mode == writing_mode::HORIZONTAL_TB {
        let bounds = content_area_bounds(&entry.style().first_available_font_as_of(source.last_font_fill()));
        rect.y = line.block_start + line.baseline - bounds.ascent;
        rect.height = bounds.ascent + bounds.descent;
    }
    let positions = super::paintable_geometry::LineRootPagePositions::new(source, block);
    Some((
        positions.of_line(lines, line_index).place(rect).in_space(space),
        pseudo_element,
    ))
}
