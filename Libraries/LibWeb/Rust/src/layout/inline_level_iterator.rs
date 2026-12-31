/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use ak::character_types::is_ascii_space;
use prepared_inline_content::{
    InlineBoxEvent, InlineContentPreparationBuffers, PreparedBidi, PreparedInlineContent, PreparedItem, PreparedTabStop,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemType {
    Text,
    Element,
    BlockLevelBox,
    ForcedBreak,
    AbsolutelyPositionedElement,
    FloatingElement,
    InlineEdge,
    Ruby,
}

impl ItemType {
    /// Whether an item of this type takes its place on the lines alone, unlike floats and block-level boxes, which lay
    /// out beside or between the lines.
    pub(crate) fn stays_on_lines(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Element | Self::InlineEdge | Self::ForcedBreak | Self::AbsolutelyPositionedElement
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) type_: ItemType,
    pub(crate) node: Node,
    /// Which item of the prepared inline content this one was resolved from. A text item's font, text type and, unless
    /// it owns a glyph run, glyphs are that item's.
    pub(super) prepared_item_index: u32,
    /// The glyphs of a text item that differ from the shape of its prepared item: moved past tab stops, or split off.
    owned_glyph_run: Option<Box<OwnedGlyphRun>>,
    pub(crate) offset_in_node: usize,
    pub(crate) length_in_node: usize,
    pub(crate) inline_size: CssPixels,
    pub(crate) padding_start: CssPixels,
    pub(crate) padding_end: CssPixels,
    pub(crate) border_start: CssPixels,
    pub(crate) border_end: CssPixels,
    pub(crate) margin_start: CssPixels,
    pub(crate) margin_end: CssPixels,
    pub(super) bidi_start_edges_on_left: CssPixels,
    pub(super) bidi_end_edges_on_left: CssPixels,
    pub(super) bidi_inline_box_edges: Option<Box<bidi::InlineBoxEdges>>,
    pub(crate) entered_right_to_left_end_margin: CssPixels,
    pub(crate) exited_right_to_left_end_margin: CssPixels,
    /// The prepared item has no internal soft wraps, grapheme continuation or whitespace
    /// collapse into a preceding space. Shortening the item preserves this guarantee.
    has_simple_breaks: bool,
    pub(crate) is_collapsible_whitespace: bool,
    pub(crate) can_break_before: bool,
    pub(crate) preceded_by_unattached_inline_start_edges: bool,
    /// Whether the item's start margin holds the space that text-autospace inserts before it.
    carries_autospace_gap: bool,
    pub(crate) trailing_whitespace: line_box_fragment::TrailingWhitespace,
    details: Option<Box<ItemDetails>>,
}

const _: () = assert!(size_of::<Item>() == 112);

#[derive(Clone, Debug)]
pub(crate) struct OwnedGlyphRun {
    pub(crate) glyphs: libgfx_rust::text_layout::GlyphBuffer,
    // Subtracting a line's width from a long word in single precision accumulates the rounding error on the last line.
    width: f64,
    is_upright: bool,
}

impl OwnedGlyphRun {
    pub(crate) fn width(&self) -> f32 {
        self.width as f32
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct AtomicItemMetrics {
    min_content_inline_size: Option<CssPixels>,
    content_baselines: DerivedBaselines,
    /// For an element item laid out on a line, the sizes and box sides of its box, as its layout left them.
    box_cells: Option<used_values::RootInputCells>,
}

#[derive(Clone, Debug)]
enum ItemDetails {
    Atomic(AtomicItemMetrics),
    Ruby(ruby::Column),
}

/// The glyphs of `shape` with their pen positions starting at `baseline_start_x`.
fn shaped_glyphs_from(
    shape: &libgfx_rust::text_layout::SharedShape,
    baseline_start_x: f32,
) -> libgfx_rust::text_layout::GlyphBuffer {
    shape.with_baseline_start(baseline_start_x).into_glyphs()
}

/// `glyphs`, the glyphs of a text item past its leading tabs, after a glyph for each of those tabs that paints nothing
/// and advances to the tab's stop by the tab's entry in `tab_advances`, so that the code units of the item's glyphs line
/// up with those of its text.
fn glyphs_after_tab_spacers(
    glyphs: &libgfx_rust::text_layout::GlyphBuffer,
    tab_advances: &[f32],
) -> libgfx_rust::text_layout::GlyphBuffer {
    use libgfx_rust::text_layout::{DrawGlyph, GlyphBuffer, PlacedGlyph};
    let tab_count_u32 = u32::try_from(tab_advances.len()).expect("tab counts fit in 32 bits");
    let mut with_spacer = GlyphBuffer::default();
    let y = glyphs.placed().next().map_or(0.0, |placed| placed.y);
    let mut x = 0.0;
    for (index, &tab_advance) in tab_advances.iter().enumerate() {
        with_spacer.push_placed(PlacedGlyph {
            glyph: DrawGlyph::new(tab_advance, 0, 1, false),
            x,
            y,
            cluster_start: u32::try_from(index).expect("tab counts fit in 32 bits"),
            is_rtl: false,
        });
        x += tab_advance;
    }
    for placed in glyphs.placed() {
        with_spacer.push_placed(PlacedGlyph {
            cluster_start: placed.cluster_start + tab_count_u32,
            ..placed
        });
    }
    with_spacer
}

/// The advance of each tab of `tab_stop`, for tabs that start `position` from the start of their line.
fn advances_of_tabs(tab_stop: &PreparedTabStop, position: CssPixels) -> Vec<f32> {
    let tab_inline_size = tab_stop.tab_inline_size;
    // https://drafts.csswg.org/css-text-3/#white-space-phase-2
    // "each preserved tab is rendered as a horizontal shift that lines up the start edge of the next glyph with the
    // next tab stop. If this distance is less than 0.5ch, then the subsequent tab stop is used instead."
    // NB: So each tab of a run advances from where the tab before it ended, to a tab stop of its own.
    let distance_to_tab_stop = |position: CssPixels| {
        // https://drafts.csswg.org/css-text-3/#white-space-phase-2
        // "If the tab size is zero, preserved tabs are not rendered."
        if tab_inline_size == CssPixels::default() {
            return CssPixels::default();
        }
        // NB: The next tab stop is the first one after the position, even if the position is on a tab stop.
        let mut distance = position.div_as_fraction(tab_inline_size).ceil() * tab_inline_size - position;
        if distance <= CssPixels::default() {
            distance += tab_inline_size;
        }
        if distance.to_double() < f64::from(tab_stop.zero_advance) * 0.5 {
            distance += tab_inline_size;
        }
        distance
    };
    let mut advances = Vec::with_capacity(tab_stop.tab_count as usize);
    let mut end = position;
    let mut previous_end = 0.0f32;
    for _ in 0..tab_stop.tab_count {
        end += distance_to_tab_stop(end);
        let end_from_start = (end - position).to_double() as f32;
        advances.push(end_from_start - previous_end);
        previous_end = end_from_start;
    }
    advances
}

#[allow(clippy::too_many_arguments)]
fn reshaped_glyph_run(
    text: &[u16],
    range: std::ops::Range<usize>,
    font: &libgfx_rust::font::FontHandle,
    text_type: u8,
    letter_spacing: f32,
    word_spacing: f32,
    is_upright: bool,
    language: libgfx_rust::text_layout::ShapingLanguage,
) -> OwnedGlyphRun {
    let shape = libgfx_rust::text_layout::shape_text_shared(
        font,
        &text[range.clone()],
        libgfx_rust::text_layout::TextType::try_from(text_type).expect("invalid Gfx::GlyphRun::TextType"),
        letter_spacing,
        word_spacing,
        text_chunker::joining_context(text, range),
        is_upright,
        language,
    );
    OwnedGlyphRun {
        glyphs: shape.glyphs().clone(),
        width: f64::from(shape.width()),
        is_upright,
    }
}

/// The hyphen that ends a line broken after a soft hyphen: U+2010 HYPHEN where the font has a glyph for it, and U+002D
/// HYPHEN-MINUS otherwise.
// https://drafts.csswg.org/css-text-4/#valdef-hyphenate-character-auto
pub(crate) fn hyphen_glyph_run(
    font: &libgfx_rust::font::FontHandle,
    text_type: u8,
    letter_spacing: f32,
    word_spacing: f32,
    language: libgfx_rust::text_layout::ShapingLanguage,
) -> OwnedGlyphRun {
    let hyphen = [if font.contains_glyph(0x2010) { 0x2010 } else { 0x2d }];
    reshaped_glyph_run(
        &hyphen,
        0..1,
        font,
        text_type,
        letter_spacing,
        word_spacing,
        false,
        language,
    )
}

/// The nearest node that's an ancestor of both `a` and `b`.
fn nearest_common_ancestor(pass: &LayoutPass, a: Node, b: Node) -> Node {
    let mut ancestor = pass.parent(b);
    while !ancestor.is_invalid() {
        let mut node = a;
        while !node.is_invalid() && node != ancestor {
            node = pass.parent(node);
        }
        if node == ancestor {
            return ancestor;
        }
        ancestor = pass.parent(ancestor);
    }
    pass.parent(b)
}

/// Whether a line that breaks after a soft hyphen in text of this style ends in a hyphen.
pub(crate) fn soft_hyphen_hyphenates(style: StyleValues<'_>) -> bool {
    // https://drafts.csswg.org/css-text-3/#valdef-word-break-break-all
    // Hyphenation is not applied.
    // https://drafts.csswg.org/css-text-3/#valdef-line-break-anywhere
    // Hyphenation is not applied.
    style.hyphens() != hyphens::NONE
        && style.word_break() != word_break::BREAK_ALL
        && style.line_break() != line_break::ANYWHERE
}

/// The inline size of the hyphen that a line ends in if it breaks right after `item`: none, unless the item's text ends
/// in a soft hyphen that its hyphens lets the line break after.
pub(crate) fn hyphen_inline_size_after(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    item: &Item,
) -> CssPixels {
    if !prepared.has_soft_hyphen || item.type_ != ItemType::Text || item.length_in_node == 0 {
        return CssPixels::default();
    }
    let text_content = context.pass.text_content(item.node);
    if !text_chunker::breaks_at_soft_hyphen(&text_content.text, item.offset_in_node + item.length_in_node) {
        return CssPixels::default();
    }
    let style = item.text_style(context);
    if !soft_hyphen_hyphenates(style) {
        return CssPixels::default();
    }
    let prepared_item = item.prepared_item(prepared);
    let run = hyphen_glyph_run(
        prepared.font_of(prepared_item),
        prepared_item.text_type(),
        style.letter_spacing().to_double() as f32,
        style.word_spacing().to_double() as f32,
        prepared.language_of(prepared_item),
    );
    CssPixels::nearest_value_for_f32(run.width())
}

/// Whether the text starts with a character set upright, stacked along the vertical inline axis,
/// rather than turned sideways like a horizontal line of text.
/// https://drafts.csswg.org/css-writing-modes-4/#text-orientation
fn text_is_set_upright(writing_mode: u8, text_orientation: u8, text: &[u16]) -> bool {
    // NB: The sideways writing modes set all text sideways, whatever its text orientation.
    if text.is_empty() || !matches!(writing_mode, writing_mode::VERTICAL_RL | writing_mode::VERTICAL_LR) {
        return false;
    }
    match text_orientation {
        // upright: Typographic character units from horizontal-only scripts are typeset upright, i.e. in their
        // standard horizontal orientation. Typographic character units from vertical scripts are typeset with their
        // intrinsic orientation and shaped normally.
        text_orientation::UPRIGHT => true,
        // mixed: Typographic character units from horizontal-only scripts are typeset sideways, i.e. 90° clockwise
        // from their standard orientation in horizontal text. Typographic character units from vertical scripts are
        // typeset with their intrinsic orientation.
        text_orientation::MIXED => {
            text_chunker::code_point_is_upright_in_mixed_orientation(ak::unicode_utils::code_point_at(text, 0))
        }
        _ => false,
    }
}

/// Sets shaped glyphs upright and returns the inline size they take: each of them takes one em along the inline axis,
/// which runs downwards in the frame of a vertical writing mode, while keeping its own horizontal width, which painting
/// centers it within. Invisible characters such as soft hyphens take no space.
// FIXME: Use the vertical metrics of the font, where it has them.
fn set_glyphs_upright(glyphs: &mut libgfx_rust::text_layout::GlyphBuffer, inline_offset: f32, advance: f32) -> f32 {
    let mut pen = inline_offset;
    let mut count = 0usize;
    glyphs.update_positions(|glyph, x, _| {
        if glyph.length_in_code_units() != 0 && glyph.should_paint() {
            if count > 0 {
                pen += advance;
            }
            count += 1;
        }
        *x = pen;
    });
    advance * count as f32
}

fn shape_set_upright(
    shape: &libgfx_rust::text_layout::SharedShape,
    advance: f32,
) -> libgfx_rust::text_layout::SharedShape {
    let mut glyphs = shape.glyphs().clone();
    let width = set_glyphs_upright(&mut glyphs, 0.0, advance);
    libgfx_rust::text_layout::SharedShape::from_glyphs(
        glyphs,
        width,
        shape.trailing_whitespace_length_in_code_units(),
        shape.trailing_whitespace_advance(),
        shape.trailing_ascii_whitespace_advance(),
    )
}

impl Item {
    const NOT_RESOLVED_FROM_A_PREPARED_ITEM: usize = u32::MAX as usize;

    /// Moves the tabs that start this text item to the tab stops after `line_position`, where the item starts on its
    /// line: Resolving the item placed them as if its paragraph never wrapped. Only an item with tabs asks for that
    /// position.
    pub(crate) fn place_tabs_at_line_position(
        &mut self,
        prepared: &PreparedInlineContent,
        line_position: impl FnOnce() -> CssPixels,
    ) {
        let Some((prepared_item, tab_stop)) = self.leading_tabs(prepared) else {
            return;
        };
        let shape = prepared_item.shape();
        let tab_advances = advances_of_tabs(tab_stop, line_position());
        let inline_offset: f32 = tab_advances.iter().sum();
        let inline_size = CssPixels::nearest_value_for_f32(shape.width() + inline_offset);
        if inline_size == self.inline_size {
            return;
        }
        let glyphs = glyphs_after_tab_spacers(&shaped_glyphs_from(shape, inline_offset), &tab_advances);
        self.owned_glyph_run = Some(Box::new(OwnedGlyphRun {
            glyphs,
            width: f64::from(shape.width()),
            is_upright: false,
        }));
        self.inline_size = inline_size;
        if prepared_item.has(PreparedItem::TRAILING_WHITESPACE_IS_WHOLE_ITEM) {
            self.trailing_whitespace.inline_size = inline_size;
            self.trailing_whitespace.ascii_inline_size = inline_size;
        }
    }

    /// The prepared item and tab stop of the tabs that start this text item, if it starts with any that move with
    /// where it starts on its line. Upright text keeps its tabs as they are, and only an item that still starts where
    /// its prepared item does holds the tabs at all.
    fn leading_tabs<'prepared>(
        &self,
        prepared: &'prepared PreparedInlineContent,
    ) -> Option<(&'prepared PreparedItem, &'prepared PreparedTabStop)> {
        if self.type_ != ItemType::Text {
            return None;
        }
        let prepared_item = &prepared.items[self.prepared_item_index as usize];
        if !prepared_item.has(PreparedItem::TAB_STOP)
            || prepared_item.has(PreparedItem::UPRIGHT)
            || self.offset_in_node != prepared_item.offset_in_node()
            || self.length_in_node != prepared_item.length_in_node()
        {
            return None;
        }
        Some((prepared_item, prepared.tab_stop_of_item(self.prepared_item_index)?))
    }

    pub(crate) fn starts_with_tabs(&self, prepared: &PreparedInlineContent) -> bool {
        self.leading_tabs(prepared).is_some()
    }

    /// This item's inline size with the tabs that start it placed after `line_position`, where it would start on its
    /// line.
    pub(crate) fn inline_size_with_tabs_at(
        &self,
        prepared: &PreparedInlineContent,
        line_position: CssPixels,
    ) -> CssPixels {
        let Some((prepared_item, tab_stop)) = self.leading_tabs(prepared) else {
            return self.inline_size;
        };
        let inline_offset: f32 = advances_of_tabs(tab_stop, line_position).iter().sum();
        CssPixels::nearest_value_for_f32(prepared_item.shape().width() + inline_offset)
    }

    fn new(type_: ItemType, node: Node, prepared_item_index: usize) -> Self {
        Self {
            type_,
            node,
            prepared_item_index: u32::try_from(prepared_item_index).expect("prepared item indices fit in 32 bits"),
            owned_glyph_run: None,
            offset_in_node: 0,
            length_in_node: 0,
            inline_size: CssPixels::default(),
            padding_start: CssPixels::default(),
            padding_end: CssPixels::default(),
            border_start: CssPixels::default(),
            border_end: CssPixels::default(),
            margin_start: CssPixels::default(),
            margin_end: CssPixels::default(),
            bidi_start_edges_on_left: CssPixels::default(),
            bidi_end_edges_on_left: CssPixels::default(),
            bidi_inline_box_edges: None,
            entered_right_to_left_end_margin: CssPixels::default(),
            exited_right_to_left_end_margin: CssPixels::default(),
            has_simple_breaks: false,
            is_collapsible_whitespace: false,
            can_break_before: false,
            preceded_by_unattached_inline_start_edges: false,
            carries_autospace_gap: false,
            trailing_whitespace: line_box_fragment::TrailingWhitespace::default(),
            details: None,
        }
    }

    /// Whether this is collapsible white space that follows another collapsible space, so that it has no advance
    /// wherever lines break.
    pub(crate) fn collapses_into_preceding_space(&self, prepared: &PreparedInlineContent) -> bool {
        !self.has_simple_breaks
            && self.type_ == ItemType::Text
            && self
                .prepared_item(prepared)
                .has(PreparedItem::COLLAPSES_INTO_PRECEDING_SPACE)
    }

    pub(super) fn prepared_item<'prepared>(
        &self,
        prepared: &'prepared PreparedInlineContent,
    ) -> &'prepared PreparedItem {
        let prepared_item = &prepared.items[self.prepared_item_index as usize];
        debug_assert_eq!(
            prepared_item.node(),
            self.node,
            "an item is read against the content it was resolved from"
        );
        prepared_item
    }

    pub(super) fn bidi_position(&self, prepared: &PreparedInlineContent) -> Option<bidi::Position> {
        let mut position = prepared.bidi_position(self.prepared_item_index as usize)?;
        if self.type_ == ItemType::Text {
            position.offset += self.offset_in_node - self.prepared_item(prepared).offset_in_node();
        }
        Some(position)
    }

    pub(super) fn glyph_count(&self, prepared: &PreparedInlineContent) -> usize {
        debug_assert_eq!(self.type_, ItemType::Text);
        match &self.owned_glyph_run {
            Some(owned) => owned.glyphs.len(),
            None => self.prepared_item(prepared).shape().glyphs().len(),
        }
    }

    /// The unaltered glyphs of a horizontal item that continues a left-to-right run.
    pub(super) fn horizontal_ltr_glyphs<'a>(
        &self,
        prepared: &'a PreparedInlineContent,
    ) -> Option<&'a libgfx_rust::text_layout::GlyphBuffer> {
        debug_assert_eq!(self.type_, ItemType::Text);
        let item = self.prepared_item(prepared);
        if self.owned_glyph_run.is_some()
            || item.has(PreparedItem::UPRIGHT)
            || item.text_type() == line_box_fragment::GLYPH_TEXT_TYPE_RTL
        {
            return None;
        }
        Some(item.shape().glyphs())
    }

    /// The glyphs of a text item, read against the content the item was resolved from.
    pub(crate) fn glyph_run<'run>(
        &'run self,
        prepared: &'run PreparedInlineContent,
    ) -> Option<line_box_fragment::ItemGlyphRun<'run>> {
        if self.type_ != ItemType::Text {
            return None;
        }
        let prepared_item = self.prepared_item(prepared);
        Some(match &self.owned_glyph_run {
            Some(owned) => line_box_fragment::ItemGlyphRun {
                glyphs: std::borrow::Cow::Borrowed(&owned.glyphs),
                font: prepared.font_of(prepared_item),
                language: prepared.language_of(prepared_item),
                text_type: prepared_item.text_type(),
                width: owned.width(),
                is_upright: owned.is_upright,
            },
            None => prepared.glyph_run(prepared_item),
        })
    }

    /// The glyph run of a text item, which the line it goes on takes from it: the item's own glyphs, moved out of it,
    /// or the shape of its prepared item, borrowed.
    pub(crate) fn take_glyph_run<'prepared>(
        &mut self,
        prepared: &'prepared PreparedInlineContent,
    ) -> line_box_fragment::ItemGlyphRun<'prepared> {
        let prepared_item = self.prepared_item(prepared);
        match self.owned_glyph_run.take() {
            Some(owned) => line_box_fragment::ItemGlyphRun {
                width: owned.width(),
                glyphs: std::borrow::Cow::Owned(owned.glyphs),
                font: prepared.font_of(prepared_item),
                language: prepared.language_of(prepared_item),
                text_type: prepared_item.text_type(),
                is_upright: owned.is_upright,
            },
            None => prepared.glyph_run(prepared_item),
        }
    }

    /// The glyph run of a text item as one it owns, sharing the glyphs of its prepared item's shape if it has none.
    fn take_owned_glyph_run(&mut self, prepared: &PreparedInlineContent) -> OwnedGlyphRun {
        if let Some(owned) = self.owned_glyph_run.take() {
            return *owned;
        }
        let prepared_item = self.prepared_item(prepared);
        OwnedGlyphRun {
            glyphs: prepared_item.shape().glyphs().clone(),
            width: f64::from(prepared_item.shape().width()),
            is_upright: prepared_item.has(PreparedItem::UPRIGHT),
        }
    }

    pub(super) fn empty_inline(node: Node) -> Self {
        Self::new(ItemType::InlineEdge, node, Self::NOT_RESOLVED_FROM_A_PREPARED_ITEM)
    }

    pub(super) fn ruby(column: ruby::Column) -> Self {
        let first = column.items().next().unwrap();
        let mut item = Self::new(ItemType::Ruby, column.container, first.prepared_item_index as usize);
        item.can_break_before = first.can_break_before;
        // https://drafts.csswg.org/css-ruby-1/#ruby-overhang
        // AD-HOC: Reserve the full annotation width until line fitting can check adjacent content for collisions.
        item.inline_size = column.width(|items| inline_extent(items));
        item.details = Some(Box::new(ItemDetails::Ruby(column)));
        item
    }

    pub(super) fn ruby_column(&self) -> Option<&ruby::Column> {
        match self.details.as_deref() {
            Some(ItemDetails::Ruby(column)) => Some(column),
            _ => None,
        }
    }

    pub(super) fn for_each_atomic_inline(&self, visit: &mut impl FnMut(Node)) {
        if self.type_ == ItemType::Element {
            visit(self.node);
        } else if let Some(column) = self.ruby_column() {
            for child in column.items() {
                child.for_each_atomic_inline(visit);
            }
        }
    }

    pub(super) fn take_ruby_column(&mut self) -> ruby::Column {
        let ItemDetails::Ruby(column) = *self.details.take().unwrap() else {
            unreachable!()
        };
        column
    }

    fn atomic(&self) -> Option<&AtomicItemMetrics> {
        match self.details.as_deref() {
            Some(ItemDetails::Atomic(metrics)) => Some(metrics),
            _ => None,
        }
    }

    fn atomic_mut(&mut self) -> &mut AtomicItemMetrics {
        let details = self
            .details
            .get_or_insert_with(|| Box::new(ItemDetails::Atomic(AtomicItemMetrics::default())));
        let ItemDetails::Atomic(metrics) = details.as_mut() else {
            unreachable!()
        };
        metrics
    }

    pub(crate) fn min_content_inline_size(&self) -> Option<CssPixels> {
        match self.details.as_deref()? {
            ItemDetails::Atomic(metrics) => metrics.min_content_inline_size,
            ItemDetails::Ruby(column) => {
                let minimum = |items: &[Item]| {
                    inline_extent_without_removed_whitespace(items.iter().map(|item| {
                        let width = item.min_content_inline_size().unwrap_or(item.inline_size);
                        (item, item.inline_size - width)
                    }))
                };
                Some(column.width(minimum))
            }
        }
    }

    pub(crate) fn content_baselines(&self) -> DerivedBaselines {
        self.atomic().map(|atomic| atomic.content_baselines).unwrap_or_default()
    }

    /// The sizes and box sides of the box of an element item laid out on a line.
    #[track_caller]
    pub(crate) fn box_cells(&self) -> used_values::RootInputCells {
        self.atomic()
            .and_then(|atomic| atomic.box_cells)
            .expect("an element item laid out on a line carries the cells of its box")
    }

    pub(crate) fn set_box_cells(&mut self, box_cells: used_values::RootInputCells) {
        self.atomic_mut().box_cells = Some(box_cells);
    }

    pub(super) fn from_prepared_text(index: usize, item: &PreparedItem) -> Self {
        Self::from_text(index, item, CssPixels::nearest_value_for_f32(item.shape().width()))
    }

    fn from_text(item_index: usize, prepared_item: &PreparedItem, inline_size: CssPixels) -> Self {
        debug_assert_eq!(prepared_item.type_(), ItemType::Text);
        let mut item = Self::new(ItemType::Text, prepared_item.node(), item_index);
        item.offset_in_node = prepared_item.offset_in_node();
        item.length_in_node = prepared_item.length_in_node();
        item.inline_size = inline_size;
        item.trailing_whitespace = prepared_item.trailing_whitespace(inline_size);
        item.has_simple_breaks = !prepared_item.has(
            PreparedItem::SOFT_WRAPS | PreparedItem::CONTINUES_GRAPHEME | PreparedItem::COLLAPSES_INTO_PRECEDING_SPACE,
        );
        item.is_collapsible_whitespace = prepared_item.has(PreparedItem::COLLAPSIBLE_WHITESPACE);
        item.can_break_before = prepared_item.has(PreparedItem::CAN_BREAK_BEFORE);
        item
    }

    pub(crate) fn border_box_inline_size(&self) -> CssPixels {
        self.border_start + self.padding_start + self.inline_size + self.padding_end + self.border_end
    }

    /// The size of the border box of this item with the space text-autospace inserts before it, less what its negative
    /// margins let it take of its neighbors' space.
    pub(super) fn inline_size_with_gap_and_negative_margins(
        &self,
        prepared: &prepared_inline_content::PreparedInlineContent,
    ) -> CssPixels {
        let zero = CssPixels::default();
        // NB: The start margin includes the gap.
        let gap = self.autospace_gap(prepared);
        self.border_box_inline_size() + gap + (self.margin_start - gap).min(zero) + self.margin_end.min(zero)
    }

    /// The space that text-autospace inserts before this text item, if it starts where its prepared item does.
    pub(super) fn autospace_gap(&self, prepared: &prepared_inline_content::PreparedInlineContent) -> CssPixels {
        self.autospace_gap_and_part_on_left(prepared).0
    }

    /// The space that text-autospace inserts before this text item, and how much of it is on the left of its text.
    fn autospace_gap_and_part_on_left(
        &self,
        prepared: &prepared_inline_content::PreparedInlineContent,
    ) -> (CssPixels, CssPixels) {
        if !self.carries_autospace_gap {
            return Default::default();
        }
        let Some(gap) = prepared.autospace_gap_before_item(self.prepared_item_index as usize) else {
            return Default::default();
        };
        let on_left = if prepared.autospace_gap_is_on_left(gap) {
            gap.inline_size
        } else {
            CssPixels::default()
        };
        (gap.inline_size, on_left)
    }

    /// Puts the space that text-autospace inserts before this text item before its text, like a margin.
    // https://drafts.csswg.org/css-text-4/#text-autospace-property
    pub(super) fn add_autospace_gap(&mut self, prepared: &prepared_inline_content::PreparedInlineContent) {
        if self.carries_autospace_gap
            || prepared
                .autospace_gap_before_item(self.prepared_item_index as usize)
                .is_none()
        {
            return;
        }
        self.carries_autospace_gap = true;
        let (gap, on_left) = self.autospace_gap_and_part_on_left(prepared);
        self.margin_start += gap;
        self.bidi_start_edges_on_left += on_left;
    }

    /// Takes away the space that text-autospace inserted before this text item, which starts a line.
    // NB: Other engines insert no such space at the start of a line.
    pub(super) fn take_autospace_gap_at_line_start(
        &mut self,
        prepared: &prepared_inline_content::PreparedInlineContent,
    ) {
        let (gap, on_left) = self.autospace_gap_and_part_on_left(prepared);
        self.margin_start -= gap;
        self.bidi_start_edges_on_left -= on_left;
        self.carries_autospace_gap = false;
    }

    /// The extent of this item on its own, including its box edges.
    pub(super) fn inline_extent(&self) -> CssPixels {
        if self.carries_inline_box_edges() {
            inline_extent([self])
        } else {
            self.inline_size
        }
    }

    /// Whether the item carries the edges of any inline box it starts or ends.
    pub(super) fn carries_inline_box_edges(&self) -> bool {
        let none = CssPixels::default();
        self.margin_start != none
            || self.border_start != none
            || self.padding_start != none
            || self.padding_end != none
            || self.border_end != none
            || self.margin_end != none
            || self.entered_right_to_left_end_margin != none
            || self.exited_right_to_left_end_margin != none
    }

    /// Text whose whole contribution to a fitting line is its non-negative advance.
    pub(super) fn is_simple_wrapping_text(&self) -> bool {
        self.type_ == ItemType::Text
            && self.has_simple_breaks
            && self.length_in_node != 0
            && self.inline_size >= CssPixels::default()
            && (self.is_collapsible_whitespace || self.trailing_whitespace.length_in_code_units == 0)
            && !self.carries_inline_box_edges()
            && self.bidi_inline_box_edges.is_none()
            && self.owned_glyph_run.is_none()
    }

    /// Whether a line may break between this item and the text or atomic inline before it, if they offer a soft wrap
    /// opportunity there.
    /// https://drafts.csswg.org/css-text-3/#line-break-details
    /// For soft wrap opportunities defined by the boundary between two characters, the white-space property on the
    /// nearest common ancestor of the two characters controls breaking
    pub(crate) fn wraps_at_boundary_with_preceding_node(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        prepared: &PreparedInlineContent,
    ) -> bool {
        // NB: The caret of an empty text node has no characters, so no boundary either.
        if self.length_in_node == 0 {
            return false;
        }
        if self.offset_in_node != 0 {
            return true;
        }
        prepared.items[..self.prepared_item_index as usize]
            .iter()
            .rfind(|item| match item.type_() {
                // NB: The caret of an empty text node has no characters that a boundary could follow.
                ItemType::Text => item.length_in_node() != 0,
                ItemType::Element => true,
                _ => false,
            })
            .is_none_or(|preceding| {
                let ancestor = nearest_common_ancestor(&context.pass, preceding.node(), self.node);
                context.style(ancestor).text_wrap_mode() == text_wrap_mode::WRAP
            })
    }

    /// A text item always takes its style from the text node's parent.
    fn text_style<'a>(&self, context: &inline_formatting_context::InlineFormattingContext<'a>) -> StyleValues<'a> {
        debug_assert_eq!(self.type_, ItemType::Text);
        context.style(context.parent_node(self.node))
    }

    pub(crate) fn is_whitespace(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        prepared: &PreparedInlineContent,
    ) -> bool {
        assert_eq!(self.type_, ItemType::Text);
        if self.is_collapsible_whitespace || self.length_in_node == 0 {
            return true;
        }
        // A split item owns its glyphs and can be all whitespace even if the whole item wasn't.
        if self.owned_glyph_run.is_none() {
            return self
                .prepared_item(prepared)
                .has(PreparedItem::PRESERVED_ASCII_WHITESPACE);
        }
        self.text_is_ascii_whitespace(context)
    }

    #[cold]
    fn text_is_ascii_whitespace(&self, context: &inline_formatting_context::InlineFormattingContext<'_>) -> bool {
        let text = &context.pass.text_content(self.node).text;
        text[self.offset_in_node..self.offset_in_node + self.length_in_node]
            .iter()
            .all(|unit| *unit <= 0x7f && (*unit as u8).is_ascii_whitespace())
    }

    pub(crate) fn ends_in_ascii_space(&self, context: &inline_formatting_context::InlineFormattingContext<'_>) -> bool {
        assert_eq!(self.type_, ItemType::Text);
        // A shape counts every ASCII space in its trailing whitespace. An item split off from it
        // can end earlier, so check the text of such an item.
        if self.owned_glyph_run.is_none() && self.trailing_whitespace.length_in_code_units == 0 {
            return false;
        }
        let text = &context.pass.text_content(self.node).text;
        text[self.offset_in_node..self.offset_in_node + self.length_in_node]
            .last()
            .is_some_and(|unit| is_ascii_space(*unit))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn split_for_overflow_break(
        &mut self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        segmenter: &text_chunker::GraphemeSegmenter,
        letter_spacing: f32,
        word_spacing: f32,
        max_border_box_inline_size: CssPixels,
        take_first_grapheme_when_none_fits: bool,
    ) -> Option<Item> {
        assert_eq!(self.type_, ItemType::Text);
        (!self.prepared_item(prepared).has(PreparedItem::SOFT_WRAPS))
            .then(|| {
                self.split_at_shaped_glyph(
                    prepared,
                    segmenter,
                    max_border_box_inline_size,
                    take_first_grapheme_when_none_fits,
                )
            })
            .flatten()
            .or_else(|| {
                self.split_by_reshaping(
                    prepared,
                    text,
                    segmenter,
                    letter_spacing,
                    word_spacing,
                    max_border_box_inline_size,
                    take_first_grapheme_when_none_fits,
                )
            })
    }

    pub(crate) fn soft_wrap_offsets<'a>(
        &self,
        prepared: &'a PreparedInlineContent,
    ) -> impl Iterator<Item = usize> + 'a {
        self.soft_wrap_offsets_after(prepared, self.offset_in_node)
    }

    fn soft_wrap_offsets_after<'a>(
        &self,
        prepared: &'a PreparedInlineContent,
        start: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        let end = self.offset_in_node + self.length_in_node;
        (self.type_ == ItemType::Text)
            .then(|| prepared.soft_wrap_offsets(self.prepared_item_index as usize, start..end))
            .into_iter()
            .flatten()
    }

    #[inline]
    pub(crate) fn has_soft_wraps(&self, prepared: &PreparedInlineContent) -> bool {
        if self.has_simple_breaks || self.type_ != ItemType::Text {
            return false;
        }
        let item = self.prepared_item(prepared);
        if !item.has(PreparedItem::SOFT_WRAPS) {
            return false;
        }
        // Preparation only marks a word when it has a break inside. Search for a break in the
        // remaining text only after we have taken part of the word onto another line.
        if self.offset_in_node == item.offset_in_node() && self.length_in_node == item.length_in_node() {
            debug_assert!(self.soft_wrap_offsets(prepared).next().is_some());
            return true;
        }
        self.soft_wrap_offsets(prepared).next().is_some()
    }

    /// Whether this item's current start is a shaping boundary inside a grapheme of the same text node.
    pub(super) fn continues_grapheme(&self, prepared: &PreparedInlineContent) -> bool {
        if self.has_simple_breaks || self.type_ != ItemType::Text {
            return false;
        }
        let item = self.prepared_item(prepared);
        item.has(PreparedItem::CONTINUES_GRAPHEME) && self.offset_in_node == item.offset_in_node()
    }

    pub(super) fn is_only_grapheme_continuation(&self, prepared: &PreparedInlineContent) -> bool {
        self.type_ == ItemType::Text
            && self
                .prepared_item(prepared)
                .has(PreparedItem::IS_ONLY_GRAPHEME_CONTINUATION)
    }

    pub(crate) fn soft_wrap_segment_inline_sizes(
        &self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        letter_spacing: f32,
        word_spacing: f32,
        hyphenates: bool,
        breaks_after_item: bool,
    ) -> Vec<CssPixels> {
        let item_end = self.offset_in_node + self.length_in_node;
        let mut start = self.offset_in_node;
        let item = self.prepared_item(prepared);
        let mut hyphen_width = None;
        self.soft_wrap_offsets(prepared)
            .chain(std::iter::once(start + self.length_in_node))
            .map(|end| {
                let mut width = prepared.soft_wrap_segment_width(item, text, start..end, letter_spacing, word_spacing);
                // NB: A segment that ends in a soft hyphen ends its line in a hyphen, unless it ends the item and no break
                //     follows the item.
                if hyphenates
                    && end > start
                    && (end < item_end || breaks_after_item)
                    && text_chunker::breaks_at_soft_hyphen(text, end)
                {
                    width += *hyphen_width.get_or_insert_with(|| {
                        hyphen_glyph_run(
                            prepared.font_of(item),
                            item.text_type(),
                            letter_spacing,
                            word_spacing,
                            prepared.language_of(item),
                        )
                        .width()
                    });
                }
                start = end;
                CssPixels::nearest_value_for_f32(width)
            })
            .collect()
    }

    pub(super) fn first_soft_wrap_with_width(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        prepared: &PreparedInlineContent,
        style: StyleValues<'_>,
    ) -> Option<(usize, CssPixels)> {
        if self.has_simple_breaks || self.type_ != ItemType::Text {
            return None;
        }
        prepared.first_soft_wrap_with_width(
            context,
            style,
            self.prepared_item_index as usize,
            self.offset_in_node..self.offset_in_node + self.length_in_node,
        )
    }

    fn reshaped_range(
        &self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        range: std::ops::Range<usize>,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> OwnedGlyphRun {
        let item = self.prepared_item(prepared);
        reshaped_glyph_run(
            text,
            range,
            prepared.font_of(item),
            item.text_type(),
            letter_spacing,
            word_spacing,
            item.has(PreparedItem::UPRIGHT),
            prepared.language_of(item),
        )
    }

    pub(crate) fn reshaped_fragment(
        &self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        range: std::ops::Range<usize>,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> Item {
        let end = self.offset_in_node + self.length_in_node;
        if range == (self.offset_in_node..end) {
            return self.clone();
        }
        let shape = self.reshaped_range(prepared, text, range.clone(), letter_spacing, word_spacing);
        let mut fragment = self.clone();
        fragment.offset_in_node = range.start;
        fragment.length_in_node = range.len();
        fragment.inline_size = CssPixels::nearest_value_for_f32(shape.width());
        fragment.owned_glyph_run = Some(Box::new(shape));
        if range.start != self.offset_in_node {
            fragment.margin_start = CssPixels::default();
            fragment.carries_autospace_gap = false;
            fragment.border_start = CssPixels::default();
            fragment.padding_start = CssPixels::default();
            fragment.bidi_start_edges_on_left = CssPixels::default();
            if let Some(edges) = &mut fragment.bidi_inline_box_edges {
                edges.leading.clear();
            }
            fragment.entered_right_to_left_end_margin = CssPixels::default();
            fragment.can_break_before = false;
        }
        if range.end != end {
            fragment.margin_end = CssPixels::default();
            fragment.border_end = CssPixels::default();
            fragment.padding_end = CssPixels::default();
            fragment.bidi_end_edges_on_left = CssPixels::default();
            if let Some(edges) = &mut fragment.bidi_inline_box_edges {
                edges.trailing.clear();
            }
            fragment.exited_right_to_left_end_margin = CssPixels::default();
            fragment.trailing_whitespace = Default::default();
        }
        fragment
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fragment_at_soft_wrap(
        &self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        start: usize,
        letter_spacing: f32,
        word_spacing: f32,
        available: CssPixels,
        following_inline_size: CssPixels,
        hyphenates: bool,
    ) -> Item {
        let end = self.offset_in_node + self.length_in_node;
        let mut chosen = None;
        let mut hyphen_inline_size = None;
        for offset in self
            .soft_wrap_offsets_after(prepared, start)
            .chain(std::iter::once(end))
        {
            let fragment = self.reshaped_fragment(prepared, text, start..offset, letter_spacing, word_spacing);
            let following = if offset == end {
                following_inline_size
            } else if hyphenates && text_chunker::breaks_at_soft_hyphen(text, offset) {
                // NB: A line that breaks after a soft hyphen ends in a hyphen, which has to fit too.
                *hyphen_inline_size.get_or_insert_with(|| {
                    let prepared_item = self.prepared_item(prepared);
                    let run = hyphen_glyph_run(
                        prepared.font_of(prepared_item),
                        prepared_item.text_type(),
                        letter_spacing,
                        word_spacing,
                        prepared.language_of(prepared_item),
                    );
                    CssPixels::nearest_value_for_f32(run.width())
                })
            } else {
                CssPixels::default()
            };
            if fragment.inline_extent() + following > available {
                return chosen.unwrap_or(fragment);
            }
            chosen = Some(fragment);
        }
        chosen.expect("a text fragment ends at a soft wrap or the end of its item")
    }

    pub(crate) fn drop_prefix_before(
        &mut self,
        prepared: &PreparedInlineContent,
        split_offset_in_node: usize,
        text: &[u16],
        letter_spacing: f32,
        word_spacing: f32,
    ) {
        let end = self.offset_in_node + self.length_in_node;
        if split_offset_in_node <= self.offset_in_node || split_offset_in_node >= end || self.type_ != ItemType::Text {
            return;
        }
        let remainder_glyphs = (!self.prepared_item(prepared).has(PreparedItem::SOFT_WRAPS))
            .then(|| self.shaped_glyphs_after(prepared, split_offset_in_node - self.offset_in_node))
            .flatten()
            .unwrap_or_else(|| {
                let prepared_item = self.prepared_item(prepared);
                reshaped_glyph_run(
                    text,
                    split_offset_in_node..end,
                    prepared.font_of(prepared_item),
                    prepared_item.text_type(),
                    letter_spacing,
                    word_spacing,
                    prepared_item.has(PreparedItem::UPRIGHT),
                    prepared.language_of(prepared_item),
                )
            });
        self.drop_prefix(split_offset_in_node, remainder_glyphs);
    }

    fn shaped_glyphs_after(&self, prepared: &PreparedInlineContent, code_units: usize) -> Option<OwnedGlyphRun> {
        let run = self.glyph_run(prepared)?;
        if run.text_type == line_box_fragment::GLYPH_TEXT_TYPE_RTL
            || run
                .glyphs
                .iter()
                .map(|glyph| glyph.length_in_code_units())
                .sum::<usize>()
                != self.length_in_node
        {
            return None;
        }
        let mut consumed = 0;
        let split_glyph_index = run.glyphs.iter().position(|glyph| {
            let at_split = consumed == code_units && glyph.length_in_code_units() != 0;
            consumed += glyph.length_in_code_units();
            at_split
        })?;
        let split_x = run.glyphs.placed().nth(split_glyph_index)?.x;
        Some(OwnedGlyphRun {
            glyphs: run.glyphs.remainder_from(split_glyph_index),
            width: f64::from(run.width) - f64::from(split_x),
            is_upright: run.is_upright,
        })
    }

    fn take_prefix_before(
        &mut self,
        split_offset_in_node: usize,
        prefix_glyphs: OwnedGlyphRun,
        remainder_glyphs: OwnedGlyphRun,
    ) -> Item {
        let mut prefix = Item::new(ItemType::Text, self.node, self.prepared_item_index as usize);
        prefix.offset_in_node = self.offset_in_node;
        prefix.length_in_node = split_offset_in_node - self.offset_in_node;
        prefix.inline_size = CssPixels::nearest_value_for_f32(prefix_glyphs.width());
        prefix.margin_start = self.margin_start;
        prefix.carries_autospace_gap = self.carries_autospace_gap;
        prefix.border_start = self.border_start;
        prefix.padding_start = self.padding_start;
        prefix.bidi_start_edges_on_left = self.bidi_start_edges_on_left;
        if let Some(edges) = &mut self.bidi_inline_box_edges
            && !edges.leading.is_empty()
        {
            prefix.bidi_inline_box_edges = Some(Box::new(bidi::InlineBoxEdges {
                leading: std::mem::take(&mut edges.leading),
                ..Default::default()
            }));
        }
        prefix.entered_right_to_left_end_margin = self.entered_right_to_left_end_margin;
        prefix.can_break_before = self.can_break_before;
        prefix.owned_glyph_run = Some(Box::new(prefix_glyphs));
        prefix.trailing_whitespace = self.drop_prefix(split_offset_in_node, remainder_glyphs);
        prefix
    }

    /// Returns the part of the item's trailing whitespace that was in the prefix.
    fn drop_prefix(
        &mut self,
        split_offset_in_node: usize,
        remainder_glyphs: OwnedGlyphRun,
    ) -> line_box_fragment::TrailingWhitespace {
        self.length_in_node -= split_offset_in_node - self.offset_in_node;
        self.offset_in_node = split_offset_in_node;
        self.inline_size = CssPixels::nearest_value_for_f32(remainder_glyphs.width());
        self.owned_glyph_run = Some(Box::new(remainder_glyphs));
        // The trailing whitespace ends the remainder, and reaches back into the prefix only past all of the remainder.
        let whitespace = self.trailing_whitespace;
        let mut prefix_whitespace = line_box_fragment::TrailingWhitespace::default();
        if whitespace.length_in_code_units as usize > self.length_in_node {
            self.trailing_whitespace = line_box_fragment::TrailingWhitespace {
                length_in_code_units: self.length_in_node as u32,
                inline_size: self.inline_size,
                ascii_inline_size: whitespace.ascii_inline_size.min(self.inline_size),
            };
            prefix_whitespace = line_box_fragment::TrailingWhitespace {
                length_in_code_units: whitespace.length_in_code_units - self.length_in_node as u32,
                inline_size: (whitespace.inline_size - self.inline_size).max(CssPixels::default()),
                ascii_inline_size: (whitespace.ascii_inline_size - self.inline_size).max(CssPixels::default()),
            };
        }
        self.margin_start = CssPixels::default();
        self.carries_autospace_gap = false;
        self.border_start = CssPixels::default();
        self.padding_start = CssPixels::default();
        self.bidi_start_edges_on_left = CssPixels::default();
        if let Some(edges) = &mut self.bidi_inline_box_edges {
            edges.leading.clear();
        }
        self.entered_right_to_left_end_margin = CssPixels::default();
        self.can_break_before = false;
        prefix_whitespace
    }

    fn split_at_shaped_glyph(
        &mut self,
        prepared: &PreparedInlineContent,
        segmenter: &text_chunker::GraphemeSegmenter,
        max_border_box_inline_size: CssPixels,
        take_first_grapheme_when_none_fits: bool,
    ) -> Option<Item> {
        let run = self.glyph_run(prepared)?;
        if run.glyphs.len() < 2 {
            return None;
        }
        // Each split takes off exactly the code units of the glyphs it removes, so check the whole word only once.
        if !run.glyphs.is_remainder()
            && run
                .glyphs
                .iter()
                .map(|glyph| glyph.length_in_code_units())
                .sum::<usize>()
                != self.length_in_node
        {
            return None;
        }
        if run.text_type == line_box_fragment::GLYPH_TEXT_TYPE_RTL {
            return self.split_right_to_left_at_shaped_glyph(
                prepared,
                segmenter,
                max_border_box_inline_size,
                take_first_grapheme_when_none_fits,
            );
        }

        let leading_edge_inline_size = self.margin_start + self.border_start + self.padding_start;
        let mut split: Option<(usize, usize)> = None;
        let mut code_units = run.glyphs[0].length_in_code_units();
        for (glyph_index, placed) in run.glyphs.placed().enumerate().skip(1) {
            if placed.glyph.length_in_code_units() == 0 {
                continue;
            }
            let offset = self.offset_in_node + code_units;
            if segmenter.next_boundary(offset, true) == Some(offset) {
                let prefix_inline_size = CssPixels::nearest_value_for_f32(placed.x);
                if leading_edge_inline_size + prefix_inline_size > max_border_box_inline_size {
                    if split.is_none() && take_first_grapheme_when_none_fits {
                        split = Some((glyph_index, code_units));
                    }
                    break;
                }
                split = Some((glyph_index, code_units));
            }
            code_units += placed.glyph.length_in_code_units();
        }
        let (split_glyph_index, split_code_units) = split?;

        let mut prefix = self.take_owned_glyph_run(prepared);
        let split_x = prefix.glyphs.placed().nth(split_glyph_index)?.x;
        let remainder_glyphs = prefix.glyphs.remainder_from(split_glyph_index);
        prefix.glyphs.truncate(split_glyph_index);
        let remainder = OwnedGlyphRun {
            glyphs: remainder_glyphs,
            width: prefix.width - f64::from(split_x),
            is_upright: prefix.is_upright,
        };
        prefix.width = f64::from(split_x);

        Some(self.take_prefix_before(self.offset_in_node + split_code_units, prefix, remainder))
    }

    /// Splits off the longest logical prefix of a right-to-left run that fits `max_border_box_inline_size`, from its
    /// shaped glyphs. Those are in visual order, so the logical prefix is the glyphs at the right end of the run.
    fn split_right_to_left_at_shaped_glyph(
        &mut self,
        prepared: &PreparedInlineContent,
        segmenter: &text_chunker::GraphemeSegmenter,
        max_border_box_inline_size: CssPixels,
        take_first_grapheme_when_none_fits: bool,
    ) -> Option<Item> {
        let run = self.glyph_run(prepared)?;
        // Leading tab spacers have ascending clusters, so leave runs that contain them to reshaping.
        if !run.glyphs.is_remainder()
            && !run
                .glyphs
                .placed()
                .is_sorted_by(|a, b| a.cluster_start >= b.cluster_start)
        {
            return None;
        }
        let leading_edge_inline_size = self.margin_start + self.border_start + self.padding_start;
        // NB: The prefix is the glyphs from the split on, and the cluster just left of the split starts where it ends.
        let mut split = None;
        for glyph_index in (1..run.glyphs.len()).rev() {
            let left = run.glyphs.stored_glyph_at(glyph_index - 1)?;
            let right = run.glyphs.stored_glyph_at(glyph_index)?;
            if left.cluster_start <= right.cluster_start {
                continue;
            }
            let prefix_length = left.cluster_start as usize;
            let offset = self.offset_in_node + prefix_length;
            if segmenter.next_boundary(offset, true) != Some(offset) {
                continue;
            }
            let prefix_inline_size = CssPixels::nearest_value_for_f32(run.width - right.x);
            if leading_edge_inline_size + prefix_inline_size > max_border_box_inline_size {
                if split.is_none() && take_first_grapheme_when_none_fits {
                    split = Some((glyph_index, prefix_length, right.x));
                }
                break;
            }
            split = Some((glyph_index, prefix_length, right.x));
        }
        let (split_glyph_index, prefix_length, split_x) = split?;
        let mut prefix_glyphs = libgfx_rust::text_layout::GlyphBuffer::default();
        for index in split_glyph_index..run.glyphs.len() {
            let placed = run.glyphs.stored_glyph_at(index)?;
            prefix_glyphs.push_placed(libgfx_rust::text_layout::PlacedGlyph {
                x: placed.x - split_x,
                ..placed
            });
        }
        let prefix = OwnedGlyphRun {
            glyphs: prefix_glyphs,
            width: f64::from(run.width) - f64::from(split_x),
            is_upright: run.is_upright,
        };
        let remainder = OwnedGlyphRun {
            glyphs: run.glyphs.remainder_before(split_glyph_index),
            width: f64::from(split_x),
            is_upright: run.is_upright,
        };
        Some(self.take_prefix_before(self.offset_in_node + prefix_length, prefix, remainder))
    }

    #[allow(clippy::too_many_arguments)]
    fn split_by_reshaping(
        &mut self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        segmenter: &text_chunker::GraphemeSegmenter,
        letter_spacing: f32,
        word_spacing: f32,
        max_border_box_inline_size: CssPixels,
        take_first_grapheme_when_none_fits: bool,
    ) -> Option<Item> {
        if self.type_ != ItemType::Text {
            return None;
        }
        let prepared_item = self.prepared_item(prepared);
        let text_type = prepared_item.text_type();
        // NB: A right-to-left run splits at a grapheme boundary from its logical start too, so the part that fits is the
        //     run's logical beginning, which the line then draws at its right end.
        let font = prepared.font_of(prepared_item);
        let language = prepared.language_of(prepared_item);
        let is_upright = prepared_item.has(PreparedItem::UPRIGHT);
        let start = self.offset_in_node;
        let end = start + self.length_in_node;

        let mut boundaries = Vec::with_capacity(end - start);
        let mut boundary = segmenter.next_boundary(start, false)?;
        while boundary < end {
            boundaries.push(boundary);
            let Some(next) = segmenter.next_boundary(boundary, false) else {
                break;
            };
            boundary = next;
        }
        if boundaries.is_empty() {
            return None;
        }

        let shape = |range: std::ops::Range<usize>| {
            reshaped_glyph_run(
                text,
                range,
                font,
                text_type,
                letter_spacing,
                word_spacing,
                is_upright,
                language,
            )
        };

        let leading_edge_inline_size = self.margin_start + self.border_start + self.padding_start;
        let prefix_fits = |boundary: usize| {
            let width = libgfx_rust::text_layout::shaped_text_width(
                font,
                &text[start..boundary],
                libgfx_rust::text_layout::TextType::try_from(text_type).expect("invalid Gfx::GlyphRun::TextType"),
                letter_spacing,
                word_spacing,
                text_chunker::joining_context(text, start..boundary),
                is_upright,
                language,
            );
            leading_edge_inline_size + CssPixels::nearest_value_for_f32(width) <= max_border_box_inline_size
        };
        let mut fitting_count = boundaries.partition_point(|boundary| prefix_fits(*boundary));
        if fitting_count == 0 {
            if !take_first_grapheme_when_none_fits {
                return None;
            }
            fitting_count = 1;
        }
        let split = boundaries[fitting_count - 1];

        Some(self.take_prefix_before(split, shape(start..split), shape(split..end)))
    }

    pub(crate) fn first_grapheme_cluster_inline_size(
        &self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        segmenter: &text_chunker::GraphemeSegmenter,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> Option<CssPixels> {
        assert_eq!(self.type_, ItemType::Text);
        let run = self.glyph_run(prepared)?;
        let start = self.offset_in_node;
        let end = start + self.length_in_node;
        let boundary = segmenter
            .next_boundary(start, false)
            .filter(|boundary| *boundary < end)?;
        if run.text_type != line_box_fragment::GLYPH_TEXT_TYPE_RTL
            && let Some(first_glyph) = run.glyphs.first()
        {
            let mut code_units = first_glyph.length_in_code_units();
            for placed in run.glyphs.placed().skip(1) {
                if placed.glyph.length_in_code_units() == 0 {
                    continue;
                }
                let offset = start + code_units;
                if offset > boundary {
                    break;
                }
                if offset == boundary {
                    return Some(CssPixels::nearest_value_for_f32(placed.x));
                }
                code_units += placed.glyph.length_in_code_units();
            }
        }
        let width = libgfx_rust::text_layout::shaped_text_width(
            run.font,
            &text[start..boundary],
            libgfx_rust::text_layout::TextType::try_from(run.text_type).expect("invalid Gfx::GlyphRun::TextType"),
            letter_spacing,
            word_spacing,
            text_chunker::joining_context(text, start..boundary),
            run.is_upright,
            run.language,
        );
        Some(CssPixels::nearest_value_for_f32(width))
    }

    /// Measure the graphemes that split_for_overflow_break would take at zero available width.
    fn simple_grapheme_inline_sizes(
        &self,
        prepared: &PreparedInlineContent,
        segmenter: &text_chunker::GraphemeSegmenter,
    ) -> Option<GraphemeWidths> {
        let glyphs = self.horizontal_ltr_glyphs(prepared)?;
        let zero = CssPixels::default();
        if !matches!(segmenter, text_chunker::GraphemeSegmenter::SingleCodeUnits { .. })
            || !self.has_simple_breaks
            || glyphs.len() < 2
            || glyphs.len() != self.length_in_node
            || glyphs.stored_glyph_at(0).is_some()
            || self.border_box_inline_size() <= zero
            || self.margin_start + self.border_start + self.padding_start < zero
        {
            return None;
        }
        // With derived placements the second glyph starts at the first glyph's advance.
        // A positive advance forces a break there, including after each split.
        let (last, prefixes) = glyphs.split_last()?;
        let mut remaining = f64::from(self.prepared_item(prepared).shape().width());
        let mut sizes = GraphemeWidths::default();
        for glyph in prefixes {
            let width = CssPixels::nearest_value_for_f32(glyph.advance);
            if glyph.length_in_code_units() != 1 || width <= zero {
                return None;
            }
            sizes.note_prefix(width);
            remaining -= f64::from(glyph.advance);
        }
        // Subtract in the same precision as split_at_shaped_glyph. A positive remainder
        // means none of the earlier splits would have exhausted the run's width.
        let width = CssPixels::nearest_value_for_f32(remaining as f32);
        if last.length_in_code_units() != 1 || width <= zero || width + self.padding_end + self.border_end <= zero {
            return None;
        }
        sizes.last = width;
        Some(sizes)
    }

    pub(super) fn grapheme_cluster_inline_sizes(
        &self,
        prepared: &PreparedInlineContent,
        text: &[u16],
        segmenter: &text_chunker::GraphemeSegmenter,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> GraphemeWidths {
        assert_eq!(self.type_, ItemType::Text);
        if let Some(sizes) = self.simple_grapheme_inline_sizes(prepared, segmenter) {
            return sizes;
        }
        let mut remainder = self.clone();
        let mut sizes = GraphemeWidths::default();
        while remainder.border_box_inline_size() > CssPixels::default()
            && let Some(prefix) = remainder.split_for_overflow_break(
                prepared,
                text,
                segmenter,
                letter_spacing,
                word_spacing,
                CssPixels::default(),
                true,
            )
        {
            sizes.note_prefix(prefix.inline_size);
        }
        sizes.last = remainder.inline_size;
        sizes
    }
}

/// For min-content each split ends a line. Only the first and last pieces
/// can share their line with other content or carry the item's edges.
#[derive(Default)]
pub(super) struct GraphemeWidths {
    /// A single unsplit piece is stored in `last` alone.
    pub(super) first: Option<CssPixels>,
    pub(super) widest_middle: Option<CssPixels>,
    pub(super) last: CssPixels,
}

impl GraphemeWidths {
    fn note_prefix(&mut self, width: CssPixels) {
        if self.first.is_none() {
            self.first = Some(width);
        } else {
            self.widest_middle = self.widest_middle.max(Some(width));
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ExtraBoxMetrics {
    margin: CssPixels,
    border: CssPixels,
    padding: CssPixels,
}

#[derive(Clone, Copy)]
enum InlineEdgeBoundary {
    BeforeBlock(Node),
    BeforeBreak(Option<Node>),
    Closing(Node, Option<Node>),
    End,
}

struct PendingInlineEdge {
    node: Node,
    margin: CssPixels,
    border: CssPixels,
    padding: CssPixels,
    physical: ExtraBoxMetrics,
    right_to_left_end_margin: CssPixels,
    is_start: bool,
    is_low: bool,
    takes_leading_metrics: bool,
}

impl PendingInlineEdge {
    fn bidi_edge(&self) -> bidi::InlineBoxEdge {
        bidi::InlineBoxEdge {
            owner: self.node,
            advance: self.margin + self.border + self.padding,
            is_left: self.is_low,
        }
    }
}

/// An inline box that holds no in-flow item.
#[derive(Clone, Copy)]
pub(crate) struct EmptyInlineBox {
    /// Where the box is among the items: the index of the item it comes before or, once the items are resolved, the
    /// number of items from that one to the last one.
    pub(super) position: usize,
    pub(crate) node: Node,
    /// The start edges between the content before the box and the content of the box, which the item after them
    /// takes: those of the box, of the boxes around it that begin with it, and the end edges of empty boxes before it.
    pub(crate) leading_edges: CssPixels,
}

#[derive(Default)]
struct TextChunkCursor {
    index: usize,
    /// Letters already taken from a run whose chunks have to be measured separately.
    offset: u32,
}

impl TextChunkCursor {
    fn take_one(&mut self, chunk: &mut text_chunker::TextChunk) {
        use text_chunker::{GraphemeContinuation, SoftWraps};

        if chunk.wraps != SoftWraps::AfterEach {
            return;
        }
        // Only the first letter can continue the preceding grapheme.
        if self.offset != 0 {
            chunk.grapheme_continuation = GraphemeContinuation::None;
        } else if chunk.grapheme_continuation == GraphemeContinuation::StartsInside {
            chunk.grapheme_continuation = GraphemeContinuation::EntireChunk;
        }
        chunk.start += self.offset;
        self.offset += 1;
        if self.offset < chunk.length {
            self.index -= 1;
        } else {
            self.offset = 0;
        }
        chunk.length = 1;
        chunk.wraps = SoftWraps::After;
    }
}

struct TextNodeContext<'pass, 'chunks> {
    chunks: &'chunks text_chunker::ChunkedText,
    chunk_style: text_chunker::TextChunkStyle,
    text: &'pass [u16],
    cursor: TextChunkCursor,
    space_shape: Option<(u16, u8, libgfx_rust::text_layout::SharedShape)>,
    interior_space: Option<(u16, u8, PreparedItem)>,
    independent_chunks_until: usize,
    can_memoize_independent_chunks: bool,
    style: StyleValues<'pass>,
    writing_mode: u8,
    text_orientation: u8,
    should_collapse_whitespace: bool,
    is_generated_for_pseudo_element: bool,
    produces_line_box_fragment_when_empty: bool,
    is_text_control_text: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtomicInlineSizing {
    Layout,
    Contributions,
}

struct InlineContentPreparer<'pass> {
    pass: &'pass LayoutPass<'pass>,
    block_container: Node,
    buffers: InlineContentPreparationBuffers,
    current_node: Node,
    next_node: Node,
    bidi: bidi::InlineContent,
    is_unidirectional_left_to_right: bool,
    walks_within_item: bool,
    previous_chunk_can_break_after: bool,
    /// The text of the text node before the current one, when nothing but inline box boundaries and out-of-flow
    /// boxes lies between them.
    previous_text: Option<&'pass [u16]>,
    /// The text node that `previous_text` comes from, or the atomic inline that it stands for.
    previous_node: Option<Node>,
    /// Whether the previous text wraps with `word-break: break-all`.
    previous_text_breaks_all: bool,
    /// The number of regional indicators that end the previous text, including any in the text nodes before it.
    previous_text_regional_indicators: usize,
    /// The number of regional indicators that end the text before the current text node.
    regional_indicators_before_text: usize,
    /// The last code unit of the text before the previous text.
    code_unit_before_previous_text: Option<u16>,
    /// The last code unit of the text before the current text node.
    code_unit_before_text: Option<u16>,
}

impl PreparedInlineContent {
    fn orders_atomic_items_right_to_left(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> bool {
        let style = context.style(context.containing_block);
        if style.direction() != direction::RTL || style.unicode_bidi() == unicode_bidi::PLAINTEXT {
            return false;
        }
        if self
            .box_events
            .iter()
            .filter_map(InlineBoxEvent::entered_box)
            .any(|node| {
                let style = context.style(node);
                style.unicode_bidi() != unicode_bidi::NORMAL || style.direction() != direction::RTL
            })
        {
            return false;
        }

        // https://drafts.csswg.org/css-writing-modes-4/#bidi-atomic-inlines
        // All other atomic inline-level boxes are treated as neutral characters always.
        // FIXME: Resolve paragraph-wide bidi levels for mixed text and atomic boxes, and for explicit embeddings.
        let mut has_atomic_box = false;
        self.items.iter().all(|item| match item.type_() {
            ItemType::Element => {
                let facts = context.facts(item.node());
                if !facts.is_atomic_inline() || bidi::replaced_inline_is_strong(facts, context.style(item.node())) {
                    return false;
                }
                has_atomic_box = true;
                true
            }
            ItemType::Text => item.has(PreparedItem::TRAILING_WHITESPACE_IS_WHOLE_ITEM),
            ItemType::ForcedBreak | ItemType::AbsolutelyPositionedElement | ItemType::FloatingElement => true,
            ItemType::BlockLevelBox | ItemType::InlineEdge | ItemType::Ruby => false,
        }) && has_atomic_box
    }

    pub(super) fn prepare(pass: LayoutPass<'_>, block_container: Node, inline_basis: CssPixels) -> Self {
        InlineContentPreparer::prepare(&pass, block_container, inline_basis)
    }

    /// Text between inline box edges, with no tab stops to position.
    fn resolved_text_items(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = Item> {
        let start = range.start;
        self.items[range].iter().enumerate().map(move |(offset, item)| {
            let mut item = Item::from_prepared_text(start + offset, item);
            item.add_autospace_gap(self);
            item
        })
    }

    pub(super) fn enter_plain_inline_boxes(
        self: &std::sync::Arc<Self>,
        context: &mut inline_formatting_context::InlineFormattingContext<'_>,
    ) -> Vec<Node> {
        debug_assert!(self.can_resolve_text_directly);
        if !self.box_events.is_empty() {
            context.keep_plain_inline_boxes(self.clone());
        }
        let mut entered_box_model_nodes = Vec::with_capacity(self.box_events.len() / 2);
        for node in self.box_events.iter().filter_map(InlineBoxEvent::entered_box) {
            if context.run.fragments.is_some()
                && context.run.fragmentainer.is_none()
                && !context.reads_first_line_styles()
            {
                context.place_inline_box(node);
            }
            entered_box_model_nodes.push(node);
        }
        entered_box_model_nodes
    }

    pub(crate) fn resolve_items_for_run(
        self: std::sync::Arc<Self>,
        context: &mut inline_formatting_context::InlineFormattingContext<'_>,
        atomic_sizing: AtomicInlineSizing,
    ) -> InlineLevelIterator {
        context.atomic_items_are_right_to_left = self.orders_atomic_items_right_to_left(context);
        if !context.atomic_items_are_right_to_left {
            context.bidi_paragraphs = self.bidi_paragraphs();
        }
        // With only text and no inline edges or tabs, every item takes its prepared width.
        // The inline boxes still get placed and contribute their struts and line pieces.
        if self.can_resolve_text_directly && (self.box_events.is_empty() || !context.pass.is_discarded_run()) {
            let entered_box_model_nodes = self.enter_plain_inline_boxes(context);
            let items = self.resolved_text_items(0..self.items.len()).collect::<Vec<_>>();
            return InlineLevelIterator {
                entered_box_model_nodes,
                empty_inline_boxes: Default::default(),
                items: ItemQueue::Owned(items.into_iter()),
                items_kept_for_looking_ahead: 0,
                prepared: self,
            };
        }
        // NB: The items of the lines after a first line with styles of its own had their atomic inlines laid out already.
        let atomic_fork_candidates =
            if atomic_sizing != AtomicInlineSizing::Contributions && !context.reads_first_line_styles() {
                context.atomic_inline_fork_candidates(&self.items)
            } else {
                Vec::new()
            };
        if atomic_sizing != AtomicInlineSizing::Contributions {
            let is_atomic_inline = |item: &&PreparedItem| item.type_() == ItemType::Element;
            context.reserve_atomic_inlines(self.items.iter().filter(is_atomic_inline).count());
        }
        let (entered_box_model_nodes, empty_inline_boxes, items) = RunItemResolver {
            context,
            prepared: &self,
            atomic_sizing,
            atomic_fork_candidates,
            next_atomic_fork_candidate: 0,
            atomic_laid_out_ahead: formatting_context::ChildRunsLaidOutAhead::default(),
            handed_over_atomic_to_runs_laid_out_ahead: false,
            pending_inline_edges: Vec::new(),
            closed_bidi_empty_boxes: Vec::new(),
            box_model_node_stack: Vec::new(),
            entered_box_model_nodes: Vec::new(),
            in_flow_item_count: 0,
            item_count: 0,
            empty_inline_boxes: Vec::new(),
            empty_inline_boxes_after_item: Vec::new(),
            inline_boxes_ending_with_item: Vec::new(),
            accumulated_inline_size_for_tabs: CssPixels::default(),
            next_box_event: 0,
            next_tab_stop: 0,
            forced_break_owner: NodeSlotId::INVALID,
            has_ruby: false,
        }
        .resolve();
        let item_count = items.len();
        InlineLevelIterator {
            entered_box_model_nodes,
            empty_inline_boxes: empty_inline_boxes
                .into_iter()
                .map(|empty_box| EmptyInlineBox {
                    position: item_count - empty_box.position,
                    ..empty_box
                })
                .collect(),
            items: ItemQueue::Owned(items.into_iter()),
            items_kept_for_looking_ahead: 0,
            prepared: self,
        }
    }
}

impl<'pass> InlineContentPreparer<'pass> {
    fn prepare(
        pass: &'pass LayoutPass<'pass>,
        block_container: Node,
        inline_basis: CssPixels,
    ) -> PreparedInlineContent {
        let mut preparer = Self {
            pass,
            block_container,
            buffers: pass.take_inline_content_preparation_buffers(),
            next_node: pass.first_child(block_container),
            current_node: NodeSlotId::INVALID,
            bidi: bidi::InlineContent::default(),
            is_unidirectional_left_to_right: false,
            walks_within_item: false,
            previous_chunk_can_break_after: false,
            previous_text: None,
            previous_node: None,
            previous_text_breaks_all: false,
            previous_text_regional_indicators: 0,
            regional_indicators_before_text: 0,
            code_unit_before_previous_text: None,
            code_unit_before_text: None,
        };
        preparer.next_node = preparer.skip_svg_resources(preparer.next_node);
        preparer.is_unidirectional_left_to_right = preparer.compute_is_unidirectional_left_to_right();
        if !preparer.is_unidirectional_left_to_right {
            preparer.bidi = bidi::InlineContent::resolve(pass, block_container, inline_basis);
        }
        preparer.skip_to_next();
        preparer.prepare_items();
        let bidi_positions = if preparer.bidi.paragraphs.is_empty() {
            Box::default()
        } else {
            preparer
                .buffers
                .items
                .iter()
                .map(|item| preparer.bidi.position(item.node(), item.offset_in_node()))
                .collect()
        };
        let mut prepared = preparer
            .buffers
            .take_prepared_inline_content(super::fc_run_cache::run_root_validity(pass, block_container));
        if !preparer.bidi.paragraphs.is_empty()
            || !preparer.bidi.empty_inline_positions.is_empty()
            || preparer.bidi.inline_edge_basis.is_some()
        {
            prepared.bidi = Some(Box::new(PreparedBidi {
                positions: bidi_positions,
                empty_inline_positions: preparer.bidi.empty_inline_positions,
                paragraphs: preparer.bidi.paragraphs.into(),
                inline_edge_basis: preparer.bidi.inline_edge_basis,
            }));
        }
        prepared.can_resolve_text_directly = Self::can_resolve_text_directly(pass, &prepared);
        let minimum_width = Self::minimum_width_for_prepared_lines(pass, block_container, &prepared);
        let metrics = Self::inline_text_metrics(pass, block_container, &prepared);
        if minimum_width.is_some() || metrics.is_some() {
            prepared.line_layout = Some(Box::new(prepared_inline_content::PreparedLineLayout {
                minimum_width,
                metrics,
                kept_lines: Default::default(),
            }));
        }
        pass.return_inline_content_preparation_buffers(preparer.buffers);
        prepared
    }

    /// Each normal wrap is at a single collapsing space or a boundary
    /// between prepared items. Overflow breaking can still apply to an
    /// oversized word, so the line builder must check the fit at this width.
    fn minimum_width_for_prepared_lines(
        pass: &LayoutPass<'_>,
        block: Node,
        prepared: &PreparedInlineContent,
    ) -> Option<CssPixels> {
        if !prepared.can_resolve_text_directly
            || prepared.box_events.is_empty()
            || !prepared.autospace_gaps.is_empty()
            || prepared.has_soft_hyphen
        {
            return None;
        }
        let block_style = StyleValues::for_node(pass, block);
        if block_style.writing_mode() != writing_mode::HORIZONTAL_TB
            || block_style.text_wrap_mode() != text_wrap_mode::WRAP
            || block_style.white_space_collapse() != white_space_collapse::COLLAPSE
            || block_style.text_wrap_style() == text_wrap_style::BALANCE
            || line_builder::may_justify_lines(block_style)
        {
            return None;
        }
        let mut previous_node = None;
        let mut wraps = true;
        let mut after_space = true;
        let mut minimum = CssPixels::default();
        let mut word = CssPixels::default();
        for item in &prepared.items {
            if item.length_in_node() == 0
                || item.has(
                    PreparedItem::SOFT_WRAPS
                        | PreparedItem::CONTINUES_GRAPHEME
                        | PreparedItem::COLLAPSES_INTO_PRECEDING_SPACE
                        | PreparedItem::PRESERVED_ASCII_WHITESPACE,
                )
            {
                return None;
            }
            if previous_node != Some(item.node()) {
                let style = StyleValues::for_node(pass, pass.parent(item.node()));
                if style.white_space_collapse() != white_space_collapse::COLLAPSE {
                    return None;
                }
                wraps = style.text_wrap_mode() == text_wrap_mode::WRAP;
                previous_node = Some(item.node());
            }
            let space = item.has(PreparedItem::COLLAPSIBLE_WHITESPACE);
            if space {
                // NB: The prepared line breaker wraps at every space. Elsewhere
                //     CAN_BREAK_BEFORE already accounts for nowrap, including
                //     boundaries between text nodes with different styles.
                if after_space || !wraps {
                    return None;
                }
            } else if item.has(PreparedItem::TRAILING_WHITESPACE_IS_WHOLE_ITEM)
                || item.shape().trailing_whitespace_length_in_code_units() != 0
            {
                return None;
            }
            let width = CssPixels::nearest_value_for_f32(item.shape().width());
            if width <= CssPixels::default() {
                return None;
            }
            if space || after_space || item.has(PreparedItem::CAN_BREAK_BEFORE) {
                word = CssPixels::default();
            }
            word += width;
            minimum = minimum.max(word);
            after_space = space;
        }
        if after_space {
            return None;
        }

        // An isolate can require bidi resolution even when it leaves the
        // text in logical order. With no inline edges, the only other use
        // of the positions on these lines is to prevent merging across a
        // gap or a change of shaping level within a text node.
        let Some(bidi) = &prepared.bidi else {
            return Some(minimum);
        };
        if block_style.direction() != direction::LTR
            || bidi
                .paragraphs
                .iter()
                .any(|paragraph| !paragraph.is_unidirectional_ltr || paragraph.alignment_direction != direction::LTR)
        {
            return None;
        }
        prepared
            .items
            .windows(2)
            .enumerate()
            .all(|(index, pair)| {
                pair[0].node() != pair[1].node()
                    || bidi::can_merge_text(
                        prepared.bidi_position(index),
                        pair[0].length_in_node(),
                        prepared
                            .bidi_position(index + 1)
                            .and_then(|pos| bidi.paragraphs.get(pos.paragraph).map(|paragraph| (pos, paragraph))),
                    )
            })
            .then_some(minimum)
    }

    /// For alphabetic baselines and simple vertical-align shifts, placement
    /// relative to the line's baseline is independent of where the text wraps.
    fn inline_text_metrics(
        pass: &LayoutPass<'_>,
        block: Node,
        prepared: &PreparedInlineContent,
    ) -> Option<Box<[prepared_inline_content::InlineTextMetrics]>> {
        use prepared_inline_content::InlineTextMetrics;
        if !prepared.can_resolve_text_directly || prepared.box_events.is_empty() {
            return None;
        }
        let style = StyleValues::for_node(pass, block);
        if style.writing_mode() != writing_mode::HORIZONTAL_TB {
            return None;
        }
        let root = InlineTextMetrics::new(block, style, CssPixels::default(), None)?;
        if root.above + root.below != style.line_height() {
            return None;
        }
        let mut entries = vec![root];
        // Once an inline differs from the block, keep all its descendants:
        // their text can be the only thing giving it a piece on a line.
        let mut ancestors = smallvec::SmallVec::<[InlineTextMetrics; 4]>::new();
        for event in &prepared.box_events {
            let Some(node) = event.entered_box() else {
                ancestors.pop();
                continue;
            };
            let facts = NodeFacts::new(pass, node);
            if !facts.is_fragmented_inline() {
                return None;
            }
            let parent = ancestors.last().copied().unwrap_or(root);
            let style = facts.style();
            let shift = line_builder::shift_alphabetic_baseline(
                parent.shift,
                style,
                StyleValues::for_node(pass, pass.parent(node)),
                style.line_height(),
            )?;
            let metrics = InlineTextMetrics::new(node, style, shift, Some(parent))?;
            if !ancestors.is_empty() || metrics != (InlineTextMetrics { node, ..root }) {
                entries.push(metrics);
                ancestors.push(metrics);
            }
        }
        entries[1..].sort_unstable_by_key(|entry| entry.node.index);
        Some(entries.into_boxed_slice())
    }

    /// Check once, while preparing the text. Subsequent layouts may use different
    /// containing block sizes, so no metrics may depend on a percentage basis.
    fn can_resolve_text_directly(pass: &LayoutPass<'_>, prepared: &PreparedInlineContent) -> bool {
        if !prepared.tab_stops.is_empty() || !prepared.items.iter().all(|item| item.type_() == ItemType::Text) {
            return false;
        }
        for event in &prepared.box_events {
            if event.position() != InlineBoxEvent::position_at(event.item_index(), false) {
                return false;
            }
            let Some(node) = event.entered_box() else {
                // NB: The walk looks one node ahead. A box can open and close at the same
                //     item and still contain it. Leave empty boxes to the resolver.
                if event.leaves_before_item() || event.item_index() == prepared.items.len() {
                    return false;
                }
                continue;
            };
            if prepared.empty_inline_bidi_position(node).is_some() {
                return false;
            }
            let facts = NodeFacts::new(pass, node);
            let style = facts.style();
            // Ruby also qualifies as flow inside, but needs to be grouped into columns.
            if style.display() != FfiDisplay::inline()
                || !style.width().is_auto()
                || !style.height().is_auto()
                || style.position() != crate::css::css_enums::positioning::STATIC
                || facts.insets_use_anchor_functions()
                || style.margin_left().contains_percentage()
                || style.margin_right().contains_percentage()
                || style.margin_top().contains_percentage()
                || style.margin_bottom().contains_percentage()
                || style.padding_left().contains_percentage()
                || style.padding_right().contains_percentage()
                || style.padding_top().contains_percentage()
                || style.padding_bottom().contains_percentage()
            {
                return false;
            }
            // cells_before_sizing leaves both auto sizes indefinite for an inline.
            let mut sides = used_values::RootInputCells::default();
            sides.resolve_box_model(&style, CssPixels::default());
            if sides != used_values::RootInputCells::default() {
                return false;
            }
        }
        true
    }

    fn style(&self, node: Node) -> StyleValues<'pass> {
        StyleValues::for_node(self.pass, node)
    }

    /// https://drafts.csswg.org/css-text-3/#white-space-phase-1
    /// "Any collapsible space immediately following another collapsible space [...] is collapsed to have zero advance
    /// width. (It is invisible, but retains its soft wrap opportunity, if any.)"
    /// NB: This doesn't depend on where lines break, so it's decided once for the inline formatting context, in logical
    ///     order. Out-of-flow boxes aren't in the flow of the text, so spaces collapse across them.
    fn collapse_into_preceding_space(
        item: &mut PreparedItem,
        context: &TextNodeContext<'_, '_>,
        follows_collapsible_space: &mut bool,
    ) {
        if item.type_() == ItemType::ForcedBreak {
            *follows_collapsible_space = false;
        } else if item.has(PreparedItem::COLLAPSIBLE_WHITESPACE) {
            if *follows_collapsible_space {
                item.set(PreparedItem::COLLAPSES_INTO_PRECEDING_SPACE);
            }
            *follows_collapsible_space = true;
        } else if item.length_in_node() > 0 {
            *follows_collapsible_space = context.should_collapse_whitespace
                && is_ascii_space(context.text[item.offset_in_node() + item.length_in_node() - 1]);
        }
    }

    /// Whether the box `node` combines its texts horizontally in vertical text.
    fn is_composition(&self, node: Node) -> bool {
        self.pass.arena().text_wrapper_kind(node) == Some(super::tree_plan::TextWrapperKind::TextCombine)
    }

    /// The first text of the composition `node` that isn't empty.
    fn first_nonempty_combined_text(&self, node: Node) -> Option<Node> {
        let mut text_node = self.pass.first_child(node);
        while !text_node.is_invalid() {
            if !self.pass.text_content(text_node).text.is_empty() {
                return Some(text_node);
            }
            text_node = self.pass.next_sibling(text_node);
        }
        None
    }

    /// Whether there is a soft wrap opportunity before the composition `node`, whose first nonempty text is
    /// `text_node`.
    // https://drafts.csswg.org/css-writing-modes-4/#text-combine-layout
    // "For line breaking before and after the composition, it is treated as a regular inline with its actual contents."
    fn can_break_before_combined_text(&self, node: Node, text_node: Node) -> bool {
        let (Some(previous_node), Some(previous_text)) = (self.previous_node, self.previous_text) else {
            return false;
        };
        let text = &self.pass.text_content(text_node).text;
        let previous_facts = self.facts(previous_node);
        if !previous_facts.is_text_node() && !previous_facts.is_word_break_opportunity_node() {
            return text_chunker::soft_wrap_opportunity_after_atomic_inline(text);
        }
        // NB: The boundary between two texts leaves the opportunity after a space to the space.
        if previous_text.last().is_some_and(|&code_unit| is_ascii_space(code_unit)) {
            return true;
        }
        let style = self.style(self.pass.parent(node));
        let line_break_language = if text_chunker::LineBreakLanguage::matters_for(style.line_break()) {
            self.pass.arena().text_line_break_language(text_node)
        } else {
            text_chunker::LineBreakLanguage::Other
        };
        let opportunity_with = |word_break| {
            text_chunker::soft_wrap_opportunity_between(
                previous_text,
                text,
                self.code_unit_before_previous_text,
                self.previous_text_regional_indicators,
                word_break,
                style.line_break(),
                line_break_language,
                self.style(self.pass.parent(previous_node)).hyphens() != hyphens::NONE,
            )
        };
        opportunity_with(style.word_break())
            || (self.previous_text_breaks_all && opportunity_with(word_break::BREAK_ALL))
    }

    /// Makes the texts of the composition `node`, of which `text_node` is the first nonempty one, the text before what follows it.
    fn leave_combined_texts(&mut self, node: Node, text_node: Node) {
        let mut regional_indicators_before = if self.previous_text.is_some() {
            self.previous_text_regional_indicators
        } else {
            0
        };
        let mut code_unit_before = self.previous_text.and_then(|text| text.last().copied());
        // NB: A composition of generated content can hold several texts.
        let mut text_node = text_node;
        while !text_node.is_invalid() {
            let text = &self.pass.text_content(text_node).text;
            if !text.is_empty() {
                let regional_indicators = text_chunker::trailing_regional_indicator_count(text);
                // NB: Each regional indicator is a surrogate pair.
                if regional_indicators * 2 == text.len() {
                    regional_indicators_before += regional_indicators;
                } else {
                    regional_indicators_before = regional_indicators;
                }
                self.code_unit_before_previous_text = code_unit_before;
                code_unit_before = text.last().copied();
                self.previous_text = Some(text);
                self.previous_node = Some(text_node);
            }
            text_node = self.pass.next_sibling(text_node);
        }
        self.previous_text_regional_indicators = regional_indicators_before;
        let style = self.style(self.pass.parent(node));
        self.previous_text_breaks_all =
            style.text_wrap_mode() == text_wrap_mode::WRAP && style.word_break() == word_break::BREAK_ALL;
    }

    fn nearest_common_ancestor(&self, a: Node, b: Node) -> Node {
        nearest_common_ancestor(self.pass, a, b)
    }

    fn facts(&self, node: Node) -> NodeFacts<'pass> {
        NodeFacts::new(self.pass, node)
    }

    fn is_out_of_flow(&self, node: Node) -> bool {
        self.facts(node).is_floating_or_absolutely_positioned()
    }

    fn compute_is_unidirectional_left_to_right(&mut self) -> bool {
        let containing_block = self.block_container;
        let style = self.style(containing_block);
        if style.direction() == direction::RTL
            || matches!(
                style.unicode_bidi(),
                unicode_bidi::PLAINTEXT | unicode_bidi::BIDI_OVERRIDE | unicode_bidi::ISOLATE_OVERRIDE
            )
        {
            return false;
        }

        let mut node = self.next_node;
        while !node.is_invalid() {
            let facts = self.facts(node);
            if !facts.is_text_node() {
                let style = self.style(node);
                // ::marker has unicode-bidi: isolate, but the bidi resolver
                // leaves an outside marker out of the paragraph altogether.
                if (style.direction() == direction::RTL || style.unicode_bidi() != unicode_bidi::NORMAL)
                    && !facts.is_outside_marker_for_bidi()
                {
                    return false;
                }
            } else if self.pass.text_content(node).features.may_require_bidi_processing {
                return false;
            }

            loop {
                node = self.next_inline_node_in_pre_order(node, containing_block);
                if node.is_invalid() {
                    break;
                }
                let facts = self.facts(node);
                if facts.is_inline() || self.is_out_of_flow(node) || facts.is_inline_flow_interrupting_block() {
                    break;
                }
            }
        }
        true
    }

    fn inline_box_event_position(&self) -> u32 {
        InlineBoxEvent::position_at(self.buffers.items.len(), self.walks_within_item)
    }

    fn enter_node_with_box_model_metrics(&mut self, node: Node) {
        let event = InlineBoxEvent::entering(self.inline_box_event_position(), node);
        self.buffers.box_events.push(event);
        self.buffers.box_stack.push(node);
    }

    fn exit_node_with_box_model_metrics(&mut self) {
        self.buffers.box_stack.pop().unwrap();
        // The walk looks one node ahead, so a box usually ends while its last item is the current node. An inline box,
        // an empty text node without a caret fragment or a composition without any text has no item of its own. Its end
        // edges precede the next item rather than follow that item's content.
        let before_item = !self.current_node.is_invalid() && {
            let facts = self.facts(self.current_node);
            facts.is_fragmented_inline()
                || (facts.is_text_node()
                    && !facts.produces_line_box_fragment_when_empty()
                    && self.pass.text_content(self.current_node).text.is_empty())
                || (facts.is_atomic_inline()
                    && self.is_composition(self.current_node)
                    && self.first_nonempty_combined_text(self.current_node).is_none())
        };
        // NB: A wbr has no item, so a box that ends right after one ends with the item before the wbr instead, and its
        //     end edges stay on the line of that item when the line breaks at the wbr.
        let mut position = self.inline_box_event_position();
        if !self.current_node.is_invalid()
            && self.facts(self.current_node).is_word_break_opportunity_node()
            && let Some(previous_item_index) = self.buffers.items.len().checked_sub(1)
        {
            let previous_item_position = InlineBoxEvent::position_at(previous_item_index, false);
            if self
                .buffers
                .box_events
                .last()
                .is_none_or(|event| event.position() <= previous_item_position)
            {
                position = previous_item_position;
            }
        }
        let event = InlineBoxEvent::leaving_innermost_box(position, before_item);
        self.buffers.box_events.push(event);
    }

    fn skip_svg_resources(&self, mut node: Node) -> Node {
        while !node.is_invalid() && self.facts(node).is_svg_resource_box() {
            node = self.pass.next_sibling(node);
        }
        node
    }

    fn next_inline_node_in_pre_order(&mut self, current: Node, stay_within: Node) -> Node {
        let child = self.skip_svg_resources(bidi::first_inline_child(self.pass, current));
        if !child.is_invalid() {
            return child;
        }

        let mut node = current;
        loop {
            if self.buffers.box_stack.last().copied() == Some(node) {
                self.exit_node_with_box_model_metrics();
            }
            let next = self.skip_svg_resources(self.pass.next_sibling(node));
            if !next.is_invalid() {
                return next;
            }
            node = self.pass.parent(node);
            if node.is_invalid() || node == stay_within {
                return NodeSlotId::INVALID;
            }
        }
    }

    fn compute_next(&mut self) {
        if self.next_node.is_invalid() {
            return;
        }
        loop {
            self.next_node = self.next_inline_node_in_pre_order(self.next_node, self.block_container);
            if self.next_node.is_invalid() {
                break;
            }
            let facts = self.facts(self.next_node);
            if facts.is_inline() || self.is_out_of_flow(self.next_node) || facts.is_inline_flow_interrupting_block() {
                break;
            }
        }
    }

    fn skip_to_next(&mut self) {
        if !self.next_node.is_invalid() {
            let facts = self.facts(self.next_node);
            if facts.is_inline()
                && facts.has_box_model_metrics()
                && !facts.is_break_node()
                && !facts.is_word_break_opportunity_node()
                && self.style(self.next_node).display().is_flow_inside()
                && !self.is_out_of_flow(self.next_node)
                && !facts.is_atomic_inline()
            {
                self.enter_node_with_box_model_metrics(self.next_node);
            }
        }
        self.current_node = self.next_node;
        self.compute_next();
    }

    fn skip_to_next_within_item(&mut self) {
        self.walks_within_item = true;
        self.skip_to_next();
        self.walks_within_item = false;
    }

    fn enter_text_node<'chunks>(
        &mut self,
        text_node: Node,
        facts: NodeFacts<'pass>,
        chunks: &'chunks mut text_chunker::ChunkedText,
    ) -> TextNodeContext<'pass, 'chunks> {
        let style = self.style(self.pass.parent(text_node));
        let content = self.pass.text_content(text_node);
        let should_collapse_whitespace = matches!(
            style.white_space_collapse(),
            white_space_collapse::COLLAPSE | white_space_collapse::PRESERVE_BREAKS
        );
        let chunk_style = text_chunker::TextChunkStyle::for_node(self.pass, text_node, &style);
        chunks.collect(
            &content.text,
            &chunk_style,
            self.bidi.levels_for_node(text_node).as_deref(),
        );
        let can_memoize_independent_chunks =
            self.is_unidirectional_left_to_right && style.writing_mode() == writing_mode::HORIZONTAL_TB;
        let independent_chunks_until =
            if can_memoize_independent_chunks && self.pass.has_independent_chunks(text_node, &chunk_style) {
                usize::MAX
            } else {
                0
            };
        // Where no text node in the paragraph holds a soft hyphen, line breaking
        // needn't look up the text again to check for one at the end of each word.
        self.buffers.has_soft_hyphen |= content.features.has_soft_hyphen;
        self.buffers.has_autospace |= chunk_style.autospace != 0;
        self.buffers.note_language(text_node, chunk_style.shaping_language);
        TextNodeContext {
            chunks,
            chunk_style,
            text: &content.text,
            cursor: TextChunkCursor::default(),
            space_shape: None,
            interior_space: None,
            independent_chunks_until,
            can_memoize_independent_chunks,
            style,
            writing_mode: style.writing_mode(),
            text_orientation: style.text_orientation(),
            should_collapse_whitespace,
            is_generated_for_pseudo_element: facts.is_generated_for_pseudo_element(),
            produces_line_box_fragment_when_empty: facts.produces_line_box_fragment_when_empty(),
            is_text_control_text: facts.is_text_control_text(),
        }
    }

    /// The text node's next item, or none once it has no more and the preparer has moved past it.
    fn prepare_text_item(
        &mut self,
        text_node: Node,
        text_context: &mut TextNodeContext<'pass, '_>,
    ) -> Option<PreparedItem> {
        use text_chunker::{GraphemeContinuation, SoftWraps};

        let cursor = &mut text_context.cursor;

        let chunks = text_context.chunks;
        let chunk_style = &text_context.chunk_style;
        let is_first_chunk = cursor.index == 0 && cursor.offset == 0;
        let chunk = chunks.get(cursor.index);
        if chunk.is_some() {
            cursor.index += 1;
        }
        let mut is_last_chunk = cursor.index >= chunks.len();
        let synthesize_zero_length_chunk = chunk.is_none()
            && is_first_chunk
            && is_last_chunk
            && text_context.text.is_empty()
            && text_context.produces_line_box_fragment_when_empty;
        // INTEROP: A text control's text that ends in a preserved newline keeps the empty line after it, which gives
        //          that line its height and the caret on it a fragment.
        let synthesize_chunk_after_trailing_newline = chunk.is_none()
            && cursor.index == chunks.len()
            && chunk_style.should_respect_linebreaks
            && chunks.last().is_some_and(|last| last.has_breaking_newline)
            && text_context.is_text_control_text;
        let (mut chunk, font) = if let Some(chunk) = chunk {
            (*chunk, chunks.font_of(chunk))
        } else if synthesize_zero_length_chunk || synthesize_chunk_after_trailing_newline {
            cursor.index = chunks.len() + 1;
            let chunk = text_chunker::TextChunk {
                start: text_chunker::TextChunk::code_units(text_context.text.len()),
                length: 0,
                font_index: text_chunker::TextChunk::FONT_INDEX_OUTSIDE_ANY_CHUNKED_TEXT,
                has_breaking_newline: false,
                has_breaking_tab: false,
                is_all_whitespace: true,
                wraps: SoftWraps::None,
                grapheme_continuation: GraphemeContinuation::None,
                bidi_level: 0,
            };
            let first_available_font = text_context
                .style
                .font()
                .first_available_font()
                .expect("layout read a font group that never received a frozen font list");
            (chunk, first_available_font)
        } else {
            if !text_context.text.is_empty() {
                let regional_indicators = text_chunker::trailing_regional_indicator_count(text_context.text);
                // NB: Each regional indicator is a surrogate pair.
                self.previous_text_regional_indicators = if regional_indicators * 2 == text_context.text.len() {
                    self.regional_indicators_before_text + regional_indicators
                } else {
                    regional_indicators
                };
                self.code_unit_before_previous_text = self.code_unit_before_text;
                self.previous_text = Some(text_context.text);
                self.previous_node = Some(text_node);
                self.previous_text_breaks_all =
                    chunk_style.should_wrap_lines && text_context.style.word_break() == word_break::BREAK_ALL;
            }
            self.previous_chunk_can_break_after = false;
            self.skip_to_next();
            return None;
        };

        let is_set_upright =
            |text: &[u16]| text_is_set_upright(text_context.writing_mode, text_context.text_orientation, text);

        // Interior spaces in the same font and direction share their shape, whitespace flags and
        // index in the prepared font list. Keep the item before collapsing adjacent spaces. Leave
        // edges, wrap opportunities and grapheme continuations to the normal path.
        let interior_space = chunk.is_all_whitespace
            && chunk.length == 1
            && !is_first_chunk
            && !is_last_chunk
            && chunk.wraps == SoftWraps::None
            && chunk.grapheme_continuation == GraphemeContinuation::None
            && !self.previous_chunk_can_break_after
            && text_context.text[chunk.start()] == 0x20;
        if interior_space
            && let Some((font, level, item)) = &text_context.interior_space
            && *font == chunk.font_index
            && *level == chunk.bidi_level
        {
            self.previous_node = None;
            self.previous_text = None;
            return Some(item.at_offset(chunk.start));
        }

        // A possible line break doesn't end the shaping context. Keep compatible non-whitespace chunks together,
        // and retain their break offsets so that line fitting can reshape the text at a break it actually takes.
        let first_chunk = chunk;
        let next_chunk_index = cursor.index;
        let first_soft_wrap = self.buffers.soft_wraps.len();
        let combine = cursor.index >= text_context.independent_chunks_until
            && cursor.offset == 0
            && !chunk.is_all_whitespace
            && !chunk.has_breaking_newline
            && !chunk.has_breaking_tab
            && !is_set_upright(&text_context.text[chunk.start()..]);
        if !combine {
            cursor.take_one(&mut chunk);
        } else {
            if chunk.wraps == SoftWraps::AfterEach {
                self.buffers
                    .note_soft_wraps(chunk.start + 1..chunk.start + chunk.length);
            }
            while let Some(next) = chunks.get(cursor.index) {
                if next.is_all_whitespace
                    || next.has_breaking_newline
                    || next.has_breaking_tab
                    || next.font_index != chunk.font_index
                    || next.bidi_level != chunk.bidi_level
                    || next.start != chunk.start + chunk.length
                    || is_set_upright(&text_context.text[next.start()..])
                    || text_chunker::autospace_may_apply_before(
                        text_context.text,
                        next.start(),
                        text_context.chunk_style.autospace,
                    )
                {
                    break;
                }
                let first = next.start + u32::from(chunk.wraps == SoftWraps::None);
                let end = next.start
                    + if next.wraps == SoftWraps::AfterEach {
                        next.length
                    } else {
                        1
                    };
                self.buffers.note_soft_wraps(first..end);
                chunk.length += next.length;
                chunk.wraps = next.wraps;
                if chunk.grapheme_continuation == GraphemeContinuation::EntireChunk
                    && next.grapheme_continuation != GraphemeContinuation::EntireChunk
                {
                    chunk.grapheme_continuation = GraphemeContinuation::StartsInside;
                }
                cursor.index += 1;
            }
        }
        let mut has_soft_wraps = self.buffers.soft_wraps.len() != first_soft_wrap;
        is_last_chunk = cursor.index >= chunks.len();

        if chunk.has_breaking_newline {
            return Some(PreparedItem::newline(text_node, chunk.start()));
        }
        let text_type = if bidi::direction_of_level(chunk.bidi_level) == direction::RTL {
            line_box_fragment::GLYPH_TEXT_TYPE_RTL
        } else {
            line_box_fragment::GLYPH_TEXT_TYPE_LTR
        };

        let full_text = text_context.text;
        let mut shaped_start = chunk.start();
        let mut shaped_length = chunk.length();
        let mut tab_stop = None;
        if chunk.has_breaking_tab {
            let style = text_context.style;
            // https://drafts.csswg.org/css-text-3/#tab-size-property
            // "Represents the measure as a multiple of the advance width of the space character (U+0020) of the
            // nearest block container ancestor of the preserved tab, including its associated letter-spacing and
            // word-spacing."
            // NB: That's the space of the block container's first available font, whatever font the tab itself would
            //     be drawn with. The zeros that set the least distance to a tab stop are of that font too.
            let text_font = self
                .style(self.block_container)
                .font()
                .first_available_font()
                .expect("layout read a font group that never received a frozen font list");
            let tab_inline_size = if style.tab_size_is_number() {
                let space = text_font.glyph_width(b' ' as u32);
                CssPixels::nearest_value_for(
                    style.tab_size_number() * (space + chunk_style.word_spacing + chunk_style.letter_spacing) as f64,
                )
            } else {
                style.tab_size()
            };
            let tab_count = full_text[chunk.start()..chunk.start() + chunk.length()]
                .iter()
                .take_while(|unit| **unit == b'\t' as u16)
                .count();
            shaped_start += tab_count;
            shaped_length -= tab_count;
            tab_stop = Some(PreparedTabStop {
                item_index: u32::try_from(self.buffers.items.len()).expect("prepared item indices fit in 32 bits"),
                tab_count: u32::try_from(tab_count).expect("tab counts fit in 32 bits"),
                tab_inline_size,
                zero_advance: text_font.glyph_width(b'0' as u32),
                upright_advance: None,
            });
        }
        let shaped_range = shaped_start..shaped_start + shaped_length;
        let mut shaped_text = &full_text[shaped_range.clone()];
        let shape_chunk = |text, range| {
            libgfx_rust::text_layout::shape_text_shared(
                font,
                text,
                libgfx_rust::text_layout::TextType::try_from(text_type).expect("invalid Gfx::GlyphRun::TextType"),
                chunk_style.letter_spacing,
                chunk_style.word_spacing,
                text_chunker::joining_context(full_text, range),
                is_set_upright(text),
                chunk_style.shaping_language,
            )
        };
        // A space doesn't join its neighbors. Within one text node only the font and
        // direction can differ between spaces, so we can reuse the last one's shape.
        let mut shape = if shaped_text == [0x20] {
            if let Some((font_index, direction, shape)) = &text_context.space_shape
                && *font_index == chunk.font_index
                && *direction == text_type
            {
                shape.clone()
            } else {
                let shape = shape_chunk(shaped_text, shaped_range);
                text_context.space_shape = Some((chunk.font_index, text_type, shape.clone()));
                shape
            }
        } else {
            shape_chunk(shaped_text, shaped_range)
        };
        // Keep short words together even when each letter could stand alone. With word-break: break-all this
        // lets line fitting append a fitting word in one go. Keep the length bounded since fitting a word that
        // does break can require shaping every prefix in turn.
        let split_into_chunks = has_soft_wraps
            && !shape.requires_context_for_breaks()
            && !(shaped_length <= 16
                && self.is_unidirectional_left_to_right
                && text_context.writing_mode == writing_mode::HORIZONTAL_TB
                && chunk_style.letter_spacing == 0.0
                && shaped_text
                    .iter()
                    .all(|&unit| unit <= 0x7f && (unit as u8).is_ascii_alphanumeric()));
        // Only remember that chunks can be shaped independently if every combined run was split back up.
        if combine && (cursor.index != next_chunk_index || has_soft_wraps) && !split_into_chunks {
            text_context.can_memoize_independent_chunks = false;
        }
        if split_into_chunks {
            // Independent glyphs can keep their small, separately measured chunks. Remember the end of this run so
            // that preparing each following chunk doesn't shape the same suffix again.
            text_context.independent_chunks_until = cursor.index;
            cursor.index = next_chunk_index;
            chunk = first_chunk;
            cursor.take_one(&mut chunk);
            is_last_chunk = cursor.index >= chunks.len();
            self.buffers.soft_wraps.truncate(first_soft_wrap);
            has_soft_wraps = false;
            shaped_text = &full_text[chunk.start()..chunk.start() + chunk.length()];
            shape = shape_chunk(shaped_text, chunk.start()..chunk.start() + chunk.length());
        }
        let mut flags = if has_soft_wraps { PreparedItem::SOFT_WRAPS } else { 0 };
        if chunk.grapheme_continuation != GraphemeContinuation::None {
            flags |= PreparedItem::CONTINUES_GRAPHEME;
        }
        if chunk.grapheme_continuation == GraphemeContinuation::EntireChunk {
            flags |= PreparedItem::IS_ONLY_GRAPHEME_CONTINUATION;
        }
        if is_set_upright(shaped_text) {
            // NB: The font's own size takes any font-size-adjust into account.
            let advance = font.facts().pixel_size + chunk_style.letter_spacing;
            match &mut tab_stop {
                Some(tab_stop) => tab_stop.upright_advance = Some(advance),
                None => shape = shape_set_upright(&shape, advance),
            }
            flags |= PreparedItem::UPRIGHT;
        }
        let generated_empty = synthesize_zero_length_chunk
            || synthesize_chunk_after_trailing_newline
            || (text_context.is_generated_for_pseudo_element && chunk.length == 0);
        if chunk.is_all_whitespace {
            flags |= PreparedItem::TRAILING_WHITESPACE_IS_WHOLE_ITEM;
            if text_context.should_collapse_whitespace && !generated_empty {
                flags |= PreparedItem::COLLAPSIBLE_WHITESPACE;
            } else if !full_text[chunk.start()..chunk.start() + chunk.length()].contains(&0x0b) {
                // The chunker's is_ascii_space() includes vertical tabs, unlike u8::is_ascii_whitespace().
                flags |= PreparedItem::PRESERVED_ASCII_WHITESPACE;
            }
        }
        let mut can_break_before = self.previous_chunk_can_break_after;
        // NB: Look for a soft wrap opportunity between the texts of two text nodes, which the chunker of either text
        //     cannot see. This uses the line breaking properties of the text after it, and `word-break: break-all` text
        //     before it also breaks there.
        if is_first_chunk {
            self.regional_indicators_before_text = if self.previous_text.is_some() {
                self.previous_text_regional_indicators
            } else {
                0
            };
            self.code_unit_before_text = self.previous_text.and_then(|text| text.last().copied());
        }
        // https://drafts.csswg.org/css-text-3/#valdef-white-space-nowrap
        // "For soft wrap opportunities defined by the boundary between two characters or atomic inlines, the
        // white-space property on the nearest common ancestor of the two characters controls breaking"
        // NB: The caret chunk of an empty text node has no characters to break before, so the boundary stays for the
        //     text after it.
        let keeps_boundary = text_context.text.is_empty();
        let previous_node = if keeps_boundary {
            None
        } else {
            self.previous_node.take()
        };
        let wraps_at_boundary = match previous_node {
            Some(previous_node) if is_first_chunk => {
                self.style(self.nearest_common_ancestor(previous_node, text_node))
                    .text_wrap_mode()
                    == text_wrap_mode::WRAP
            }
            _ => chunk_style.should_wrap_lines,
        };
        if is_first_chunk
            && !can_break_before
            && !keeps_boundary
            && let Some(previous_text) = self.previous_text.take()
            && wraps_at_boundary
        {
            if previous_node.is_some_and(|node| {
                let facts = self.facts(node);
                if facts.is_text_node() {
                    return false;
                }
                if facts.is_word_break_opportunity_node() {
                    if !ruby::inside_annotation(self.pass, self.block_container, node) {
                        flags |= PreparedItem::BREAK_AFTER_WBR;
                    }
                    return false;
                }
                true
            }) {
                can_break_before = text_chunker::soft_wrap_opportunity_after_atomic_inline(&full_text[chunk.start()..]);
            } else {
                let style = text_context.style;
                let line_break_language = if text_chunker::LineBreakLanguage::matters_for(style.line_break()) {
                    self.pass.arena().text_line_break_language(text_node)
                } else {
                    text_chunker::LineBreakLanguage::Other
                };
                // NB: A soft hyphen ending the previous text is a hyphenation opportunity of that text, by its own style.
                let breaks_after_soft_hyphen =
                    previous_node.is_none_or(|node| self.style(self.pass.parent(node)).hyphens() != hyphens::NONE);
                let opportunity_with = |word_break| {
                    text_chunker::soft_wrap_opportunity_between(
                        previous_text,
                        &full_text[chunk.start()..],
                        self.code_unit_before_previous_text,
                        self.regional_indicators_before_text,
                        word_break,
                        style.line_break(),
                        line_break_language,
                        breaks_after_soft_hyphen,
                    )
                };
                // NB: A space at the end of ordinary text has an item that gives its opportunity. One in a composition
                //     doesn't.
                let follows_space_in_composition =
                    previous_text.last().is_some_and(|&code_unit| is_ascii_space(code_unit))
                        && previous_node.is_some_and(|node| self.is_composition(self.pass.parent(node)));
                can_break_before = follows_space_in_composition
                    || opportunity_with(style.word_break())
                    || (self.previous_text_breaks_all && opportunity_with(word_break::BREAK_ALL));
            }
        }
        if !keeps_boundary {
            self.previous_text = None;
            self.previous_chunk_can_break_after = chunk.wraps != SoftWraps::None;
        }
        if can_break_before {
            flags |= PreparedItem::CAN_BREAK_BEFORE;
        }
        if is_first_chunk {
            flags |= PreparedItem::TAKES_LEADING_EDGES;
        }
        if is_last_chunk {
            flags |= PreparedItem::TAKES_TRAILING_EDGES;
        }
        if let Some(tab_stop) = tab_stop {
            flags |= PreparedItem::TAB_STOP;
            self.buffers.tab_stops.push(tab_stop);
        }
        let font_index = text_chunker::index_of_font(&mut self.buffers.fonts, std::borrow::Cow::Borrowed(font));
        let item = PreparedItem::text(
            text_node,
            chunk.start()..chunk.start() + chunk.length(),
            shape,
            text_type,
            font_index,
            flags,
        );
        if interior_space {
            // OPTIMIZATION: Every space of a long text takes a reference to this shape, which threads laying out other
            //               texts would do as well if it was the one from the shape cache.
            const CHUNKS_WORTH_A_REFERENCE_COUNT: usize = 64;
            let item = if text_context.chunks.len() >= CHUNKS_WORTH_A_REFERENCE_COUNT {
                item.with_own_shape_reference_count()
            } else {
                item.clone()
            };
            text_context.interior_space = Some((chunk.font_index, chunk.bidi_level, item));
        }
        Some(item)
    }

    // Between two spaces a single word has no joining context. Take a run of
    // such words with their spaces in one pass, reusing the prepared font and
    // direction. Stop before the last chunk so it can take the trailing edges.
    fn prepare_words_after_space(&mut self, context: &mut TextNodeContext<'pass, '_>) {
        use text_chunker::{GraphemeContinuation, SoftWraps};

        let Some((font_index, level, space)) = &context.interior_space else {
            return;
        };
        let chunks = context.chunks;
        let cursor = &mut context.cursor;
        if cursor.offset != 0 || context.writing_mode != writing_mode::HORIZONTAL_TB {
            return;
        }
        let same_run = |chunk: &text_chunker::TextChunk| {
            chunk.font_index == *font_index
                && chunk.bidi_level == *level
                && chunk.wraps == SoftWraps::None
                && chunk.grapheme_continuation == GraphemeContinuation::None
                && !chunk.has_breaking_newline
                && !chunk.has_breaking_tab
        };
        let style = &context.chunk_style;
        let text_type =
            libgfx_rust::text_layout::TextType::try_from(space.text_type()).expect("invalid Gfx::GlyphRun::TextType");
        while let Some([word, next, _, ..]) = chunks.get(cursor.index..) {
            let start = word.start();
            let end = start + word.length();
            if !same_run(word)
                || !same_run(next)
                || word.is_all_whitespace
                || !next.is_all_whitespace
                || next.length != 1
                || next.start() != end
                || start == 0
                || context.text[start - 1] != 0x20
                || context.text[end] != 0x20
                || is_ascii_space(context.text[end - 1])
            {
                break;
            }
            let text = &context.text[start..end];
            let shape = libgfx_rust::text_layout::shape_text_shared(
                chunks.font_of(word),
                text,
                text_type,
                style.letter_spacing,
                style.word_spacing,
                Default::default(),
                false,
                style.shaping_language,
            );
            self.buffers.items.push(PreparedItem::text(
                space.node(),
                start..end,
                shape,
                space.text_type(),
                space.font_index(),
                0,
            ));
            // The word ends in a non-space, so the following space cannot collapse
            // into a preceding space and leaves the collapse state unchanged.
            self.buffers.items.push(space.at_offset(next.start));
            cursor.index += 2;
        }
    }

    fn prepare_items(&mut self) {
        let mut chunks = text_chunker::ChunkedText::default();
        let mut follows_collapsible_space = false;
        while !self.current_node.is_invalid() {
            let node = self.current_node;
            let facts = self.facts(node);
            if facts.is_text_node() {
                let mut context = self.enter_text_node(node, facts, &mut chunks);
                while let Some(mut item) = self.prepare_text_item(node, &mut context) {
                    Self::collapse_into_preceding_space(&mut item, &context, &mut follows_collapsible_space);
                    let after_space = item.has(PreparedItem::TRAILING_WHITESPACE_IS_WHOLE_ITEM)
                        && item.length_in_node() == 1
                        && context.text[item.offset_in_node()] == 0x20
                        && !self.previous_chunk_can_break_after;
                    self.buffers.items.push(item);
                    if after_space {
                        self.prepare_words_after_space(&mut context);
                    }
                }
                // A node with no combined runs has no shaping work to save on the next preparation.
                if context.can_memoize_independent_chunks && (1..usize::MAX).contains(&context.independent_chunks_until)
                {
                    self.pass.note_independent_chunks(node, context.chunk_style);
                }
            } else if let Some(item) = self.prepare_non_text_item(node, facts) {
                if !matches!(
                    item.type_(),
                    ItemType::AbsolutelyPositionedElement | ItemType::FloatingElement
                ) {
                    follows_collapsible_space = false;
                }
                self.buffers.items.push(item);
            }
        }
        self.note_autospace_gaps();
    }

    /// Notes the space that text-autospace inserts before the text items that start where it applies.
    // https://drafts.csswg.org/css-text-4/#text-autospace-property
    // NB: Inline box boundaries don't separate the characters on either side, but atomic inlines and forced breaks do.
    //     The space goes where both sides have autospacing enabled, and takes its amount from the later side's font.
    fn note_autospace_gaps(&mut self) {
        if !std::mem::take(&mut self.buffers.has_autospace) {
            return;
        }
        let mut gaps = Vec::<prepared_inline_content::AutospaceGap>::new();
        let mut previous_class = None;
        let mut previous_item_index = 0;
        let mut previous_item_has_one_base = false;
        let mut last_style = None::<(Node, u8, Option<CssPixels>)>;
        for (index, item) in self.buffers.items.iter().enumerate() {
            match item.type_() {
                ItemType::Text => {}
                ItemType::InlineEdge | ItemType::AbsolutelyPositionedElement | ItemType::FloatingElement => continue,
                _ => {
                    previous_class = None;
                    continue;
                }
            }
            let node = item.node();
            let range = item.offset_in_node()..item.offset_in_node() + item.length_in_node();
            if range.is_empty() {
                continue;
            }
            let (flags, gap) = match &mut last_style {
                Some((style_node, flags, gap)) if *style_node == node => (*flags, gap),
                _ => {
                    let flags = text_chunker::autospace_flags(&self.style(self.pass.parent(node)));
                    let (_, flags, gap) = last_style.insert((node, flags, None));
                    (*flags, gap)
                }
            };
            let text = &self.pass.text_content(node).text[range];
            if flags == 0 {
                previous_class = None;
                continue;
            }
            // NB: An enclosing mark that continues the unit before this item makes that unit a symbol. Where the unit was
            //     all the previous item held, that takes back the space before it too.
            if previous_class.is_some() && text_chunker::leading_marks_enclose(text) {
                previous_class = Some(0);
                if previous_item_has_one_base && gaps.last().is_some_and(|gap| gap.item_index == previous_item_index) {
                    gaps.pop();
                }
            }
            if let Some(before) = previous_class
                && let Some(after) = text_chunker::first_autospace_class(text)
                && text_chunker::autospace_applies_between(
                    before,
                    text_chunker::autospace_class_in(after, flags),
                    flags,
                )
            {
                let gap = *gap.get_or_insert_with(|| {
                    // "Creates 1/8ic spacing", where 1ic is the advance measure of the “水” (CJK water ideograph,
                    // U+6C34) glyph found in the first available font, or 1em where it is impossible to measure it.
                    let style = self.style(self.pass.parent(node));
                    let Some(font) = style.font().first_available_font() else {
                        return CssPixels::default();
                    };
                    let ideographic_advance = if font.contains_glyph(0x6C34) {
                        font.glyph_width(0x6C34)
                    } else {
                        font.facts().pixel_size
                    };
                    CssPixels::nearest_value_for_f32(ideographic_advance / 8.0)
                });
                gaps.push(prepared_inline_content::AutospaceGap {
                    item_index: u32::try_from(index).expect("item indices fit in 32 bits"),
                    previous_item_index,
                    inline_size: gap,
                });
            }
            if let Some(last) = text_chunker::last_autospace_class(text) {
                previous_class = Some(text_chunker::autospace_class_in(last, flags));
                previous_item_index = u32::try_from(index).expect("item indices fit in 32 bits");
                previous_item_has_one_base = text_chunker::has_at_most_one_base(text);
            }
        }
        self.buffers.autospace_gaps = gaps;
    }

    fn prepare_non_text_item(&mut self, node: Node, facts: NodeFacts<'pass>) -> Option<PreparedItem> {
        if facts.is_absolutely_positioned() {
            self.skip_to_next_within_item();
            return Some(PreparedItem::new(ItemType::AbsolutelyPositionedElement, node, 0));
        }
        if facts.is_box() && facts.is_floating() {
            self.skip_to_next_within_item();
            return Some(PreparedItem::new(ItemType::FloatingElement, node, 0));
        }
        if facts.is_break_node() {
            self.previous_text = None;
            self.previous_node = None;
            self.skip_to_next_within_item();
            return Some(PreparedItem::new(ItemType::ForcedBreak, node, 0));
        }
        if facts.is_fragmented_inline() {
            self.skip_to_next();
            return None;
        }
        if facts.is_list_item_marker_box() && !facts.list_marker_is_inside() {
            let parent = self.pass.parent(node);
            if parent.is_invalid()
                || !self.facts(parent).is_list_item_box()
                || !self.facts(parent).is_fragmented_inline()
            {
                self.skip_to_next();
                return None;
            }
        }
        if facts.is_word_break_opportunity_node() {
            // https://html.spec.whatwg.org/multipage/text-level-semantics.html#the-wbr-element
            // "The wbr element represents a line break opportunity."
            // NB: The wbr stands in the text before the text after it as U+200B ZERO WIDTH SPACE, which the line
            //     breaker allows a break after, if the nearest common ancestor of the wbr and that text wraps.
            self.previous_text = Some(&ZERO_WIDTH_SPACE);
            self.previous_node = Some(node);
            self.previous_text_breaks_all = false;
            self.previous_text_regional_indicators = 0;
            self.code_unit_before_previous_text = None;
            self.skip_to_next();
            return None;
        }
        if !facts.is_box() {
            self.skip_to_next();
            return None;
        }
        if facts.is_inline_flow_interrupting_block() {
            self.previous_text = None;
            self.previous_node = None;
            self.skip_to_next_within_item();
            return Some(PreparedItem::new(ItemType::BlockLevelBox, node, 0));
        }
        // https://drafts.csswg.org/css-text-3/#line-break-details
        // "For Web-compatibility there is a soft wrap opportunity before and after each replaced element or other
        // atomic inline, even when adjacent to a character that would normally suppress them, including U+00A0
        // NO-BREAK SPACE. However, with the exception of U+00A0 NO-BREAK SPACE, there must be no soft wrap
        // opportunity between atomic inlines and adjacent characters belonging to the Unicode GL, WJ, or ZWJ line
        // breaking classes."
        // https://drafts.csswg.org/css-text-3/#valdef-white-space-nowrap
        // "For soft wrap opportunities defined by the boundary between two characters or atomic inlines, the
        // white-space property on the nearest common ancestor of the two characters controls breaking"
        // NB: The opportunity before the box is decided here, and the text after it looks for the one after it.
        //     The box stands in the text before that text as U+FFFC OBJECT REPLACEMENT CHARACTER.
        let can_break_before = self.previous_node.is_some_and(|previous_node| {
            self.style(self.nearest_common_ancestor(previous_node, node))
                .text_wrap_mode()
                == text_wrap_mode::WRAP
        });
        if self.is_composition(node) {
            // NB: A composition without any text takes no space. Its text can be empty from the start, as that of
            //     generated content is, or be emptied later.
            let Some(text_node) = self.first_nonempty_combined_text(node) else {
                self.skip_to_next();
                return None;
            };
            let can_break_before = can_break_before && self.can_break_before_combined_text(node, text_node);
            self.leave_combined_texts(node, text_node);
            self.skip_to_next_within_item();
            let mut flags = PreparedItem::TAKES_LEADING_EDGES | PreparedItem::TAKES_TRAILING_EDGES;
            if can_break_before {
                flags |= PreparedItem::CAN_BREAK_BEFORE;
            }
            return Some(PreparedItem::new(ItemType::Element, node, flags));
        }
        self.previous_text = Some(&OBJECT_REPLACEMENT_CHARACTER);
        self.previous_node = Some(node);
        self.previous_text_breaks_all = false;
        self.previous_text_regional_indicators = 0;
        self.code_unit_before_previous_text = None;
        self.skip_to_next_within_item();
        let mut flags = PreparedItem::TAKES_LEADING_EDGES | PreparedItem::TAKES_TRAILING_EDGES;
        if can_break_before {
            flags |= PreparedItem::CAN_BREAK_BEFORE;
        }
        Some(PreparedItem::new(ItemType::Element, node, flags))
    }
}

struct RunItemResolver<'resolver, 'context> {
    context: &'resolver mut inline_formatting_context::InlineFormattingContext<'context>,
    prepared: &'resolver PreparedInlineContent,
    atomic_sizing: AtomicInlineSizing,
    atomic_fork_candidates: Vec<(usize, Node)>,
    next_atomic_fork_candidate: usize,
    atomic_laid_out_ahead: formatting_context::ChildRunsLaidOutAhead,
    handed_over_atomic_to_runs_laid_out_ahead: bool,
    pending_inline_edges: Vec<PendingInlineEdge>,
    closed_bidi_empty_boxes: Vec<Node>,
    /// The inline boxes the resolver is inside, each with the number of in-flow items there were when it began.
    box_model_node_stack: Vec<(Node, usize)>,
    entered_box_model_nodes: Vec<Node>,
    in_flow_item_count: usize,
    item_count: usize,
    empty_inline_boxes: Vec<EmptyInlineBox>,
    /// The inline boxes that hold no in-flow item and come right after the item being resolved.
    empty_inline_boxes_after_item: Vec<EmptyInlineBox>,
    /// The inline boxes that end with the item about to be resolved, and hold no in-flow item before it.
    inline_boxes_ending_with_item: Vec<EmptyInlineBox>,
    accumulated_inline_size_for_tabs: CssPixels,
    next_box_event: usize,
    next_tab_stop: usize,
    forced_break_owner: Node,
    has_ruby: bool,
}

impl<'context> RunItemResolver<'_, 'context> {
    fn context(&self) -> &inline_formatting_context::InlineFormattingContext<'context> {
        self.context
    }

    /// The inline boxes the items enter, the ones among them that hold no in-flow item (each with the index of the
    /// item it comes before), and the items.
    fn resolve(mut self) -> (Vec<Node>, Vec<EmptyInlineBox>, Vec<Item>) {
        let prepared = self.prepared;
        let mut items: Vec<Item> = Vec::with_capacity(prepared.items.len());
        let mut next_non_whitespace = 0;
        let mut next_item = 0;
        while let Some(prepared_item) = prepared.items.get(next_item) {
            let index = next_item;
            next_item += 1;
            self.item_count = items.len();
            self.apply_inline_box_events_at(index, false);
            // Between inline box edges, text already has its final metrics. Once past the last tab
            // stop there's no need to accumulate an advance for later items either.
            if prepared_item.type_() == ItemType::Text
                && self.pending_inline_edges.is_empty()
                && self.closed_bidi_empty_boxes.is_empty()
                && self.next_tab_stop == prepared.tab_stops.len()
            {
                // No box can open or close until the next event. Resolve the whole
                // run of text before it without checking the edges of every word.
                let end = prepared
                    .box_events
                    .get(self.next_box_event)
                    .map_or(prepared.items.len(), InlineBoxEvent::item_index);
                while next_item < end && prepared.items[next_item].type_() == ItemType::Text {
                    next_item += 1;
                }
                self.in_flow_item_count += next_item - index;
                self.inline_boxes_ending_with_item.clear();
                items.extend(prepared.resolved_text_items(index..next_item));
                continue;
            }
            if !self.pending_inline_edges.is_empty()
                && prepared_item.type_() == ItemType::Text
                && prepared_item.has(PreparedItem::COLLAPSIBLE_WHITESPACE)
            {
                if next_non_whitespace <= index {
                    next_non_whitespace = index + 1;
                    while let Some(next) = prepared.items.get(next_non_whitespace)
                        && next.type_() == ItemType::Text
                        && next.has(PreparedItem::COLLAPSIBLE_WHITESPACE)
                    {
                        next_non_whitespace += 1;
                    }
                }
                if prepared
                    .items
                    .get(next_non_whitespace)
                    .is_none_or(|next| matches!(next.type_(), ItemType::BlockLevelBox | ItemType::ForcedBreak))
                {
                    // Whitespace at a line end disappears, but its inline box edges still belong on that line.
                    self.apply_inline_box_events_at(index, true);
                    self.append_bidi_empty_inline_edges(&mut items, true);
                    self.empty_inline_boxes.append(&mut self.empty_inline_boxes_after_item);
                    self.keep_inline_boxes_ending_with_item_as_empty();
                    continue;
                }
            }
            self.append_bidi_empty_inline_edges(&mut items, prepared_item.type_() != ItemType::Text);
            self.item_count = items.len();
            if let Some(last) = items.last()
                && last.type_ == ItemType::ForcedBreak
            {
                let boundary = InlineEdgeBoundary::Closing(self.forced_break_owner, Some(prepared_item.node()));
                self.append_unattached_edges(&mut items, boundary);
            }
            if prepared_item.type_() == ItemType::BlockLevelBox {
                self.append_unattached_edges(&mut items, InlineEdgeBoundary::BeforeBlock(prepared_item.node()));
            } else if prepared_item.type_() == ItemType::ForcedBreak {
                let next = prepared.items.get(index + 1).map(PreparedItem::node);
                self.append_unattached_edges(&mut items, InlineEdgeBoundary::BeforeBreak(next));
            }
            // NB: The boxes that begin or end within an item do so after its content, so they count it.
            if matches!(
                prepared_item.type_(),
                ItemType::Text | ItemType::Element | ItemType::ForcedBreak | ItemType::BlockLevelBox
            ) {
                self.in_flow_item_count += 1;
                self.inline_boxes_ending_with_item.clear();
            } else {
                self.keep_inline_boxes_ending_with_item_as_empty();
            }
            let item = self.resolve_item(index, prepared_item);
            if matches!(item.type_, ItemType::ForcedBreak | ItemType::BlockLevelBox) {
                self.accumulated_inline_size_for_tabs = CssPixels::default();
            } else if item.type_ != ItemType::FloatingElement {
                self.accumulated_inline_size_for_tabs += item.border_box_inline_size();
            }
            let closes_boundary = matches!(item.type_, ItemType::BlockLevelBox | ItemType::ForcedBreak);
            if item.type_ == ItemType::ForcedBreak {
                self.forced_break_owner = prepared_item.node();
            }
            items.push(item);
            let position = items.len();
            self.empty_inline_boxes.extend(
                self.empty_inline_boxes_after_item
                    .drain(..)
                    .map(|empty_box| EmptyInlineBox { position, ..empty_box }),
            );
            if closes_boundary {
                let next = prepared.items.get(index + 1).map(PreparedItem::node);
                self.append_unattached_edges(&mut items, InlineEdgeBoundary::Closing(prepared_item.node(), next));
            }
        }
        self.item_count = items.len();
        self.apply_inline_box_events_at(prepared.items.len(), false);
        self.append_bidi_empty_inline_edges(&mut items, true);
        self.keep_inline_boxes_ending_with_item_as_empty();
        self.append_unattached_edges(&mut items, InlineEdgeBoundary::End);
        debug_assert_eq!(self.next_box_event, prepared.box_events.len());
        if self.has_ruby {
            items = ruby::group_items(self.context, prepared, items, &mut self.empty_inline_boxes);
        }
        (self.entered_box_model_nodes, self.empty_inline_boxes, items)
    }

    /// The item that these inline boxes end with isn't in-flow content, so they hold none.
    fn keep_inline_boxes_ending_with_item_as_empty(&mut self) {
        self.empty_inline_boxes.append(&mut self.inline_boxes_ending_with_item);
    }

    fn append_bidi_empty_inline_edges(&mut self, items: &mut Vec<Item>, whitespace_is_absent: bool) {
        if self.closed_bidi_empty_boxes.is_empty() {
            return;
        }
        let mut positions = HashMap::default();
        let mut closed_items = Vec::new();
        for node in self.closed_bidi_empty_boxes.drain(..) {
            let empty = self
                .prepared
                .empty_inline_bidi_position(node)
                .expect("a closed bidi inline has a position");
            if empty.requires_whitespace_collapse && !whitespace_is_absent {
                continue;
            }
            positions.insert(node, closed_items.len());
            closed_items.push(Item::new(
                ItemType::InlineEdge,
                node,
                Item::NOT_RESOLVED_FROM_A_PREPARED_ITEM,
            ));
        }
        if closed_items.is_empty() {
            return;
        }
        self.pending_inline_edges.retain(|edge| {
            let Some(&index) = positions.get(&edge.node) else {
                return true;
            };
            let item = &mut closed_items[index];
            if edge.is_low {
                item.margin_start += edge.margin;
                item.border_start += edge.border;
                item.padding_start += edge.padding;
            } else {
                item.margin_end += edge.margin;
                item.border_end += edge.border;
                item.padding_end += edge.padding;
            }
            false
        });
        for mut item in closed_items {
            if item.carries_inline_box_edges() {
                item.bidi_start_edges_on_left = item.margin_start + item.border_start + item.padding_start;
                self.accumulated_inline_size_for_tabs += item.border_box_inline_size();
                items.push(item);
            }
        }
    }

    fn append_unattached_edges(&mut self, items: &mut Vec<Item>, boundary: InlineEdgeBoundary) {
        // Nonzero inline-axis edges keep a line box even when it contains no text. Preserve their presence
        // independently of their sum, since negative margins can cancel other margins, borders, or padding.
        // https://drafts.csswg.org/css-inline-3/#invisible-line-boxes
        let context = &*self.context;
        let is_ancestor = |ancestor: Node, mut node: Node| {
            while !node.is_invalid() {
                node = context.parent_node(node);
                if node == ancestor {
                    return true;
                }
            }
            false
        };
        let closing_prefix = if let InlineEdgeBoundary::Closing(node, next) = boundary {
            self.pending_inline_edges.iter().rposition(|edge| {
                !edge.is_start && is_ancestor(edge.node, node) && next.is_none_or(|next| !is_ancestor(edge.node, next))
            })
        } else {
            None
        };
        let mut edge_index = 0;
        let mut advance = CssPixels::default();
        self.pending_inline_edges.retain(|edge| {
            let emit = match boundary {
                InlineEdgeBoundary::End => true,
                InlineEdgeBoundary::BeforeBlock(node) => edge.is_start || !is_ancestor(edge.node, node),
                InlineEdgeBoundary::BeforeBreak(next) => {
                    edge.is_start || next.is_none_or(|next| !is_ancestor(edge.node, next))
                }
                InlineEdgeBoundary::Closing(_, _) => closing_prefix.is_some_and(|last| edge_index <= last),
            };
            edge_index += 1;
            if !emit {
                return true;
            }
            if edge.margin == CssPixels::default()
                && edge.border == CssPixels::default()
                && edge.padding == CssPixels::default()
            {
                return false;
            }
            let mut item = Item::new(ItemType::InlineEdge, edge.node, Item::NOT_RESOLVED_FROM_A_PREPARED_ITEM);
            let takes_leading_metrics = edge.is_low != context.atomic_items_are_right_to_left;
            if takes_leading_metrics {
                item.margin_start = edge.margin;
                item.border_start = edge.border;
                item.padding_start = edge.padding;
            } else {
                item.margin_end = edge.margin;
                item.border_end = edge.border;
                item.padding_end = edge.padding;
            }
            if edge.is_low {
                item.bidi_start_edges_on_left = edge.margin + edge.border + edge.padding;
            }
            let bidi_edge = edge.bidi_edge();
            if !context.bidi_paragraphs.is_empty() && bidi_edge.advance != CssPixels::default() {
                let edges = item.bidi_inline_box_edges.get_or_insert_default();
                if takes_leading_metrics {
                    edges.leading.push(bidi_edge);
                } else {
                    edges.trailing.push(bidi_edge);
                }
            }
            if !edge.is_start
                && items.last().is_some_and(|last| {
                    last.type_ == ItemType::ForcedBreak && is_ancestor(edge.node, self.forced_break_owner)
                })
            {
                let forced_break_index = items.len() - 1;
                items.insert(forced_break_index, item);
                for empty_box in &mut self.empty_inline_boxes {
                    if empty_box.position > forced_break_index {
                        empty_box.position += 1;
                    }
                }
            } else {
                advance += item.border_box_inline_size();
                items.push(item);
            }
            false
        });
        self.accumulated_inline_size_for_tabs += advance;
    }

    fn keep_inline_edge(
        &mut self,
        node: Node,
        sides: &used_values::RootInputCells,
        is_start: bool,
        takes_leading_metrics: bool,
    ) {
        let reversed = self.context().facts(node).inline_axis_is_reverse();
        let (margin, border, padding) = if is_start != reversed {
            (sides.margin_left, sides.border_left, sides.padding_left)
        } else {
            (sides.margin_right, sides.border_right, sides.padding_right)
        };
        let uses_logical_sides = !self.context().bidi_paragraphs.is_empty();
        let physical = if uses_logical_sides {
            ExtraBoxMetrics {
                margin,
                border,
                padding,
            }
        } else if is_start != self.context().atomic_items_are_right_to_left {
            ExtraBoxMetrics {
                margin: sides.margin_left,
                border: sides.border_left,
                padding: sides.padding_left,
            }
        } else {
            ExtraBoxMetrics {
                margin: sides.margin_right,
                border: sides.border_right,
                padding: sides.padding_right,
            }
        };
        // Only the legacy path initially counts an RTL end margin on the physical left.
        let right_to_left_end_margin = if uses_logical_sides {
            CssPixels::default()
        } else {
            self.negative_right_to_left_end_margin(node, sides.margin_left)
        };
        if margin != CssPixels::default()
            || border != CssPixels::default()
            || padding != CssPixels::default()
            || physical.margin != CssPixels::default()
            || physical.border != CssPixels::default()
            || physical.padding != CssPixels::default()
        {
            self.pending_inline_edges.push(PendingInlineEdge {
                node,
                margin,
                border,
                padding,
                physical,
                right_to_left_end_margin,
                is_start,
                is_low: is_start != reversed,
                takes_leading_metrics,
            });
        }
    }

    fn apply_inline_box_events_at(&mut self, item_index: usize, within_item: bool) {
        let position = InlineBoxEvent::position_at(item_index, within_item);
        let prepared = self.prepared;
        while let Some(event) = prepared.box_events.get(self.next_box_event)
            && event.position() == position
        {
            self.next_box_event += 1;
            match event.entered_box() {
                Some(node) => self.enter_node_with_box_model_metrics(node),
                None => self.exit_node_with_box_model_metrics(event.leaves_before_item(), within_item),
            }
        }
    }

    fn enter_node_with_box_model_metrics(&mut self, node: Node) {
        self.entered_box_model_nodes.push(node);
        let (sides, display) = lay_out_entered_inline_box(self.context, node);
        self.has_ruby |= display.is_ruby_inside();
        self.keep_inline_edge(node, &sides, true, true);
        self.box_model_node_stack.push((node, self.in_flow_item_count));
    }

    fn exit_node_with_box_model_metrics(&mut self, before_item: bool, within_item: bool) {
        let (node, in_flow_item_count_at_start) = self.box_model_node_stack.pop().unwrap();
        let sides = self.context().sides_of_entered_inline_box(node);
        // NB: No item tells the line builder about an inline box that holds no in-flow item, so it's kept apart, for
        //     the line it's on to place it and take its strut from.
        let is_empty = in_flow_item_count_at_start == self.in_flow_item_count;
        if !self.context().atomic_items_are_right_to_left
            && self
                .prepared
                .empty_inline_bidi_position(node)
                .is_some_and(|empty| is_empty || empty.requires_whitespace_collapse)
        {
            self.closed_bidi_empty_boxes.push(node);
        }
        if is_empty {
            let empty_box = EmptyInlineBox {
                position: self.item_count,
                node,
                leading_edges: self
                    .pending_inline_edges
                    .iter()
                    .filter(|edge| edge.takes_leading_metrics)
                    .map(|edge| edge.physical.margin + edge.physical.border + edge.physical.padding)
                    .fold(CssPixels::default(), |sum, edge| sum + edge),
            };
            if within_item {
                self.empty_inline_boxes_after_item.push(empty_box);
            } else if before_item {
                self.empty_inline_boxes.push(empty_box);
            } else {
                self.inline_boxes_ending_with_item.push(empty_box);
            }
        }
        self.keep_inline_edge(node, &sides, false, before_item);
    }

    fn negative_right_to_left_end_margin(&self, node: Node, margin_left: CssPixels) -> CssPixels {
        if margin_left < CssPixels::default() && self.context().style(node).direction() == direction::RTL {
            margin_left
        } else {
            CssPixels::default()
        }
    }

    /// The end edges of inline boxes that end right after an out-of-flow box are pending when the resolver reaches
    /// that box. It takes no edges itself, so they precede the next item rather than follow its content.
    fn carry_trailing_metrics_past_out_of_flow_box(&mut self) {
        for edge in &mut self.pending_inline_edges {
            edge.takes_leading_metrics = true;
        }
    }

    fn add_extra_box_model_metrics_to_item(
        &mut self,
        item: &mut Item,
        add_leading_metrics: bool,
        add_trailing_metrics: bool,
    ) {
        let has_bidi_paragraphs = !self.context().bidi_paragraphs.is_empty();
        self.pending_inline_edges.retain(|edge| {
            if edge.takes_leading_metrics && add_leading_metrics {
                item.margin_start += edge.physical.margin;
                item.border_start += edge.physical.border;
                item.padding_start += edge.physical.padding;
                if edge.is_low {
                    item.bidi_start_edges_on_left += edge.margin + edge.border + edge.padding;
                }
            } else if !edge.takes_leading_metrics && add_trailing_metrics {
                item.margin_end += edge.physical.margin;
                item.border_end += edge.physical.border;
                item.padding_end += edge.physical.padding;
                if edge.is_low {
                    item.bidi_end_edges_on_left += edge.margin + edge.border + edge.padding;
                }
            } else {
                return true;
            }
            let bidi_edge = edge.bidi_edge();
            if has_bidi_paragraphs && bidi_edge.advance != CssPixels::default() {
                let edges = item.bidi_inline_box_edges.get_or_insert_default();
                if edge.takes_leading_metrics {
                    edges.leading.push(bidi_edge);
                } else {
                    edges.trailing.push(bidi_edge);
                }
            }
            if edge.is_start {
                item.entered_right_to_left_end_margin += edge.right_to_left_end_margin;
            } else {
                item.exited_right_to_left_end_margin += edge.right_to_left_end_margin;
            }
            false
        });
    }

    fn resolve_item(&mut self, item_index: usize, prepared_item: &PreparedItem) -> Item {
        let node = prepared_item.node();
        match prepared_item.type_() {
            ItemType::InlineEdge | ItemType::Ruby => unreachable!("only emitted while resolving items"),
            ItemType::Text => self.resolve_text_item(item_index, prepared_item),
            ItemType::ForcedBreak => {
                self.apply_inline_box_events_at(item_index, true);
                Item::new(
                    ItemType::ForcedBreak,
                    if self.context().facts(node).is_text_node() {
                        NodeSlotId::INVALID
                    } else {
                        node
                    },
                    item_index,
                )
            }
            ItemType::AbsolutelyPositionedElement => {
                let leading = self
                    .pending_inline_edges
                    .iter()
                    .filter(|edge| edge.takes_leading_metrics)
                    .fold(ExtraBoxMetrics::default(), |mut sum, edge| {
                        sum.margin += edge.physical.margin;
                        sum.border += edge.physical.border;
                        sum.padding += edge.physical.padding;
                        sum
                    });
                let preceded = leading.margin != CssPixels::default()
                    || leading.border != CssPixels::default()
                    || leading.padding != CssPixels::default();
                self.carry_trailing_metrics_past_out_of_flow_box();
                self.apply_inline_box_events_at(item_index, true);
                let mut item = Item::new(ItemType::AbsolutelyPositionedElement, node, item_index);
                item.preceded_by_unattached_inline_start_edges = preceded;
                item
            }
            ItemType::FloatingElement => {
                self.carry_trailing_metrics_past_out_of_flow_box();
                self.apply_inline_box_events_at(item_index, true);
                let mut item = Item::new(ItemType::FloatingElement, node, item_index);
                if self.atomic_sizing == AtomicInlineSizing::Contributions {
                    self.size_item_by_outer_inline_contributions(&mut item);
                }
                item
            }
            ItemType::BlockLevelBox => {
                self.apply_inline_box_events_at(item_index, true);
                let mut item = Item::new(ItemType::BlockLevelBox, node, item_index);
                if self.atomic_sizing == AtomicInlineSizing::Contributions {
                    self.size_item_by_outer_inline_contributions(&mut item);
                }
                item
            }
            ItemType::Element => {
                let item = self.resolve_element_item(item_index, prepared_item);
                self.apply_inline_box_events_at(item_index, true);
                item
            }
        }
    }

    fn resolve_text_item(&mut self, item_index: usize, prepared_item: &PreparedItem) -> Item {
        let prepared = self.prepared;
        let mut inline_offset = 0.0f32;
        let mut upright_advance_after_tabs = None;
        let mut tab_advances = Vec::new();
        if prepared_item.has(PreparedItem::TAB_STOP) {
            let tab_stop = prepared.tab_stops[self.next_tab_stop];
            self.next_tab_stop += 1;
            // NB: The tabs are placed as if the paragraph didn't wrap, and the line builder moves them once it knows
            //     where the item starts on its line.
            tab_advances = advances_of_tabs(&tab_stop, self.accumulated_inline_size_for_tabs);
            inline_offset = tab_advances.iter().sum();
            upright_advance_after_tabs = tab_stop.upright_advance;
        }
        let shape = prepared_item.shape();
        let mut width = shape.width();
        let mut owned_glyph_run = None;
        // NB: Tabs that tab-size: 0 doesn't render still get the spacer glyph, so that the code units of the item's
        //     glyphs line up with those of its text.
        if inline_offset != 0.0 || upright_advance_after_tabs.is_some() || !tab_advances.is_empty() {
            let mut glyphs = shaped_glyphs_from(shape, inline_offset);
            if let Some(advance) = upright_advance_after_tabs {
                width = set_glyphs_upright(&mut glyphs, inline_offset, advance);
            } else if !tab_advances.is_empty() {
                glyphs = glyphs_after_tab_spacers(&glyphs, &tab_advances);
            }
            owned_glyph_run = Some(Box::new(OwnedGlyphRun {
                glyphs,
                width: f64::from(width),
                is_upright: prepared_item.has(PreparedItem::UPRIGHT),
            }));
        }
        let mut item = Item::from_text(
            item_index,
            prepared_item,
            CssPixels::nearest_value_for_f32(width + inline_offset),
        );
        item.owned_glyph_run = owned_glyph_run;
        self.add_extra_box_model_metrics_to_item(
            &mut item,
            prepared_item.has(PreparedItem::TAKES_LEADING_EDGES),
            prepared_item.has(PreparedItem::TAKES_TRAILING_EDGES),
        );
        item.add_autospace_gap(prepared);
        item
    }

    fn size_item_by_outer_inline_contributions(&self, item: &mut Item) {
        let context = self.context();
        let contributions = context.sizing().outer_inline_contributions(
            item.node,
            context.input.available_space.block_size,
            context.input.containing_block_constraints,
        );
        item.inline_size = contributions.max_content_inline_size;
        item.atomic_mut().min_content_inline_size = Some(contributions.min_content_inline_size);
        item.padding_start = contributions.padding_start;
        item.padding_end = contributions.padding_end;
        item.border_start = contributions.border_start;
        item.border_end = contributions.border_end;
        item.margin_start = contributions.margin_start;
        item.margin_end = contributions.margin_end;
        item.entered_right_to_left_end_margin = self.negative_right_to_left_end_margin(item.node, item.margin_start);
        item.exited_right_to_left_end_margin = item.entered_right_to_left_end_margin;
    }

    fn resolve_element_item(&mut self, item_index: usize, prepared_item: &PreparedItem) -> Item {
        let node = prepared_item.node();
        let mut item = Item::new(ItemType::Element, node, item_index);
        item.can_break_before = prepared_item.has(PreparedItem::CAN_BREAK_BEFORE);
        if self.atomic_sizing == AtomicInlineSizing::Contributions {
            self.size_item_by_outer_inline_contributions(&mut item);
        } else {
            let laid_out = self.context.atomic_inline_laid_out_for_other_lines(node);
            let (content_baselines, box_cells) = laid_out.unwrap_or_else(|| {
                self.context.dimension_box_on_line_with_ahead(
                    item_index,
                    node,
                    &self.atomic_fork_candidates,
                    &mut self.next_atomic_fork_candidate,
                    &mut self.atomic_laid_out_ahead,
                    &mut self.handed_over_atomic_to_runs_laid_out_ahead,
                )
            });
            item.inline_size = box_cells.content_inline_size;
            item.padding_start = box_cells.padding_left;
            item.padding_end = box_cells.padding_right;
            item.border_start = box_cells.border_left;
            item.border_end = box_cells.border_right;
            item.margin_start = box_cells.margin_left;
            item.margin_end = box_cells.margin_right;
            item.entered_right_to_left_end_margin = self.negative_right_to_left_end_margin(node, item.margin_start);
            item.exited_right_to_left_end_margin = item.entered_right_to_left_end_margin;
            *item.atomic_mut() = AtomicItemMetrics {
                min_content_inline_size: None,
                content_baselines,
                box_cells: Some(box_cells),
            };
        }
        let position = self.prepared.bidi_position(item_index);
        let is_rtl = position
            .and_then(|position| {
                self.context()
                    .bidi_paragraphs
                    .get(position.paragraph)
                    .map(|paragraph| bidi::direction_of_level(paragraph.level_at(position.offset)) == direction::RTL)
            })
            .unwrap_or(false);
        if self.context().facts(node).list_marker_is_inside()
            && generated_content::marker_shows_list_style_image(*self.context().style(node))
        {
            let spacing = CssPixels::from_integer(generated_content::IMAGE_MARKER_END_SPACING);
            if self.context().facts(node).inline_axis_is_reverse() {
                item.margin_start += spacing;
            } else {
                item.margin_end += spacing;
            }
        }
        let physical_left = item.margin_start + item.border_start + item.padding_start;
        if is_rtl {
            item.bidi_end_edges_on_left = physical_left;
            // The swap below places the box's own left margin at logical end.
            item.entered_right_to_left_end_margin = CssPixels::default();
            item.exited_right_to_left_end_margin = CssPixels::default();
        } else {
            item.bidi_start_edges_on_left = physical_left;
        }
        if self.context().atomic_items_are_right_to_left || is_rtl {
            std::mem::swap(&mut item.margin_start, &mut item.margin_end);
            std::mem::swap(&mut item.border_start, &mut item.border_end);
            std::mem::swap(&mut item.padding_start, &mut item.padding_end);
        }
        self.add_extra_box_model_metrics_to_item(
            &mut item,
            prepared_item.has(PreparedItem::TAKES_LEADING_EDGES),
            prepared_item.has(PreparedItem::TAKES_TRAILING_EDGES),
        );
        item
    }
}

/// Lays out `node`, a fragmented inline the context enters, resolves its box sides and returns them.
fn lay_out_entered_inline_box(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    node: Node,
) -> (used_values::RootInputCells, FfiDisplay) {
    let constraints = context.input.containing_block_constraints;
    let mut sides = used_values::cells_before_sizing(&context.pass, node, constraints);
    let style = context.style(node);
    let basis = constraints.inline_basis();
    sides.resolve_box_model(&style, basis);
    let insets = context.compute_inset(node);
    context.keep_entered_inline_box(node, sides, insets);
    place_entered_inline_box(context, node, sides, insets);
    (sides, style.display())
}

fn place_entered_inline_box(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    node: Node,
    sides: used_values::RootInputCells,
    insets: abspos_engine::InFlowBoxInsets,
) {
    // NB: The items of the lines after a first line with styles of its own placed the box already.
    if context.run.fragments.is_some() && context.run.fragmentainer.is_none() && !context.reads_first_line_styles() {
        formatting_context::place_child(
            context.run,
            node,
            formatting_context::PlacedChild::new(fragment_tree::FragmentGeometry {
                cells: sides.in_frame(context.pass.frame, context.run.pass.frame),
                line_data: None,
            })
            .with_in_flow_box_insets(insets),
            FfiCssPixelPoint::default(),
            None,
            None,
        );
    }
}

struct SharedInlineItems {
    inline_basis: CssPixels,
    items: std::rc::Rc<[Item]>,
    entered_box_model_nodes: std::rc::Rc<[Node]>,
    empty_inline_boxes: std::rc::Rc<[EmptyInlineBox]>,
    prepared: std::sync::Arc<PreparedInlineContent>,
}

#[derive(Default)]
pub(crate) struct InlineItemCache {
    items_by_block_container: RefCell<HashMap<Node, SharedInlineItems>>,
}

enum ItemQueue {
    Owned(std::vec::IntoIter<Item>),
    Shared { items: std::rc::Rc<[Item]>, next: usize },
}

impl ItemQueue {
    fn as_slice(&self) -> &[Item] {
        match self {
            Self::Owned(items) => items.as_slice(),
            Self::Shared { items, next } => &items[*next..],
        }
    }

    fn take_next(&mut self) -> Item {
        match self {
            Self::Owned(items) => items.next().expect("the queue still holds an item"),
            Self::Shared { items, next } => {
                let item = items[*next].clone();
                *next += 1;
                item
            }
        }
    }

    fn skip(&mut self, count: usize) {
        assert!(count <= self.as_slice().len());
        match self {
            Self::Owned(items) => items.by_ref().take(count).for_each(drop),
            Self::Shared { next, .. } => *next += count,
        }
    }

    fn into_vec(self) -> Vec<Item> {
        match self {
            Self::Owned(items) => items.collect(),
            Self::Shared { items, next } => items[next..].to_vec(),
        }
    }
}

pub(crate) struct InlineLevelIterator {
    entered_box_model_nodes: Vec<Node>,
    /// The inline boxes that hold no in-flow item, in item order.
    empty_inline_boxes: std::rc::Rc<[EmptyInlineBox]>,
    items: ItemQueue,
    /// The number of items at the end that this iterator only shows to look ahead, and does not hand out.
    items_kept_for_looking_ahead: usize,
    /// The content the items were resolved from, which holds the shapes and fonts of their text.
    prepared: std::sync::Arc<PreparedInlineContent>,
}

impl InlineLevelIterator {
    /// Reuse the column's resolved items if available. Return None if the
    /// paragraph could be laid out directly without resolving the items.
    pub(crate) fn shared_items_for_layout(
        context: &mut inline_formatting_context::InlineFormattingContext<'_>,
        cache: &InlineItemCache,
    ) -> Option<Self> {
        let containing_block = context.containing_block;
        let inline_basis = context.input.containing_block_constraints.inline_basis();
        let shared = cache
            .items_by_block_container
            .borrow()
            .get(&containing_block)
            .filter(|shared| shared.inline_basis == inline_basis)
            .map(|shared| {
                (
                    shared.items.clone(),
                    shared.entered_box_model_nodes.clone(),
                    shared.empty_inline_boxes.clone(),
                    shared.prepared.clone(),
                )
            });
        if let Some((items, entered_box_model_nodes, empty_inline_boxes, prepared)) = shared {
            context.atomic_items_are_right_to_left = prepared.orders_atomic_items_right_to_left(context);
            if !context.atomic_items_are_right_to_left {
                context.bidi_paragraphs = prepared.bidi_paragraphs();
            }
            for node in entered_box_model_nodes.iter() {
                lay_out_entered_inline_box(context, *node);
            }
            return Some(Self {
                entered_box_model_nodes: entered_box_model_nodes.to_vec(),
                empty_inline_boxes,
                items: ItemQueue::Shared { items, next: 0 },
                items_kept_for_looking_ahead: 0,
                prepared,
            });
        }
        let prepared = context.prepare_inline_content();
        if context.try_prepared_inline_lines(&prepared) {
            return None;
        }
        let iterator = prepared.resolve_items_for_run(context, AtomicInlineSizing::Layout);
        // The column measurement keeps whole block layouts. If the lines
        // can't split, the next pass normally places that block directly.
        // Leave the smaller prepared text in the cache and avoid copying
        // every word to a second buffer in case we have to rewrap it.
        if iterator.prepared.can_resolve_text_directly
            && context.parent.keeps_column_box_layouts()
            && !context.parent.allows_unforced_breaks()
            && !context.pass.is_discarded_run()
        {
            return Some(iterator);
        }
        if !iterator.items.as_slice().iter().all(|item| item.type_.stays_on_lines()) {
            return Some(iterator);
        }
        let items = iterator.items.into_vec();
        // A run that laid out atomic inlines still needs its own queue. Otherwise
        // give the items to the cache and use the shared queue from the first run.
        let (shared_items, items) = if items.iter().any(|item| item.type_ == ItemType::Element) {
            (std::rc::Rc::from(items.as_slice()), ItemQueue::Owned(items.into_iter()))
        } else {
            let shared: std::rc::Rc<[Item]> = items.into();
            (shared.clone(), ItemQueue::Shared { items: shared, next: 0 })
        };
        cache.items_by_block_container.borrow_mut().insert(
            containing_block,
            SharedInlineItems {
                inline_basis,
                items: shared_items,
                entered_box_model_nodes: iterator.entered_box_model_nodes.as_slice().into(),
                empty_inline_boxes: iterator.empty_inline_boxes.clone(),
                prepared: iterator.prepared.clone(),
            },
        );
        Some(Self { items, ..iterator })
    }

    /// The next index among the original `item_count` items, unless all that remains
    /// is for lookahead.
    pub(super) fn next_item_index(&self, item_count: usize) -> Option<usize> {
        let left = self.items.as_slice().len();
        (left > self.items_kept_for_looking_ahead).then(|| item_count - left)
    }

    pub(super) fn take_next_item(&mut self) -> Item {
        debug_assert!(self.items.as_slice().len() > self.items_kept_for_looking_ahead);
        self.items.take_next()
    }

    pub(crate) fn entered_inline_boxes(&self) -> &[Node] {
        &self.entered_box_model_nodes
    }

    /// How the layout of each atomic inline among the items left it.
    pub(super) fn laid_out_atomic_inlines(&self) -> HashMap<Node, (DerivedBaselines, used_values::RootInputCells)> {
        fn collect(items: &[Item], laid_out: &mut HashMap<Node, (DerivedBaselines, used_values::RootInputCells)>) {
            for item in items {
                if let Some(metrics) = item.atomic()
                    && let Some(cells) = metrics.box_cells
                {
                    laid_out.insert(item.node, (metrics.content_baselines, cells));
                } else if let Some(column) = item.ruby_column() {
                    for child in column.items() {
                        collect(std::slice::from_ref(child), laid_out);
                    }
                }
            }
        }
        let mut laid_out = HashMap::default();
        collect(self.items(), &mut laid_out);
        laid_out
    }

    pub(crate) fn has_empty_inline_boxes(&self) -> bool {
        !self.empty_inline_boxes.is_empty()
    }

    /// The inline boxes that hold no in-flow item and come right before the item this iterator handed out last.
    pub(crate) fn empty_inline_boxes_before_last_item(&self) -> impl Iterator<Item = EmptyInlineBox> + '_ {
        self.empty_inline_boxes_before_items_left(self.items.as_slice().len() + 1)
    }

    /// The inline boxes that hold no in-flow item and come right after the item this iterator handed out last.
    pub(crate) fn empty_inline_boxes_after_last_item(&self) -> impl Iterator<Item = EmptyInlineBox> + '_ {
        self.empty_inline_boxes_before_items_left(self.items.as_slice().len())
    }

    fn empty_inline_boxes_before_items_left(&self, item_count: usize) -> impl Iterator<Item = EmptyInlineBox> + '_ {
        let boxes = &self.empty_inline_boxes;
        let start = if boxes.is_empty() {
            0
        } else {
            boxes.partition_point(|empty_box| empty_box.position > item_count)
        };
        boxes[start..]
            .iter()
            .take_while(move |empty_box| empty_box.position == item_count)
            .copied()
    }

    /// The content the items were resolved from, which their glyph runs are read against.
    pub(crate) fn prepared_content(&self) -> &PreparedInlineContent {
        &self.prepared
    }

    /// The <br> or the preserved newline that the forced break `item` stands for.
    pub(crate) fn forced_break_position(&self, item: &Item) -> inline_content::ForcedBreakPosition {
        // NB: The item of a preserved newline has no node, so its prepared item cannot be checked against it.
        let prepared = &self.prepared.items[item.prepared_item_index as usize];
        debug_assert_eq!(prepared.type_(), ItemType::ForcedBreak);
        inline_content::ForcedBreakPosition {
            node: prepared.node(),
            rendered_offset: prepared.offset_in_node() as u32,
        }
    }

    pub(crate) fn shares_items(&self) -> bool {
        matches!(self.items, ItemQueue::Shared { .. })
    }

    pub(crate) fn items(&self) -> &[Item] {
        self.items.as_slice()
    }

    /// The items this iterator will hand out, excluding those kept only for looking ahead.
    pub(super) fn remaining_items(&self) -> &[Item] {
        let items = self.items();
        &items[..items.len() - self.items_kept_for_looking_ahead]
    }

    pub(crate) fn contains_only_unbreakable_text(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> bool {
        self.items().iter().all(|item| item.type_ == ItemType::Text)
            && sequence_length(context, &self.prepared, self.items(), false, false).0 == self.items().len()
    }

    pub(crate) fn skip_items(&mut self, count: usize) {
        self.items.skip(count);
    }

    /// An iterator over a copy of the items left in `range`, which leaves the items of this one in place. It looks
    /// ahead at the items after `range` up to `look_ahead_end`, without handing them out.
    pub(crate) fn duplicate(&self, range: std::ops::Range<usize>, look_ahead_end: usize) -> Self {
        let items: Vec<Item> = self.items()[range.start..look_ahead_end].to_vec();
        let empty_inline_boxes = if self.empty_inline_boxes.is_empty() {
            self.empty_inline_boxes.clone()
        } else {
            // NB: The copy ends at `look_ahead_end`, so each box counts the items left from there.
            let items_after_copy = self.items().len() - look_ahead_end;
            self.empty_inline_boxes
                .iter()
                .filter(|empty_box| (items_after_copy..=items_after_copy + items.len()).contains(&empty_box.position))
                .map(|empty_box| EmptyInlineBox {
                    position: empty_box.position - items_after_copy,
                    ..*empty_box
                })
                .collect()
        };
        Self {
            entered_box_model_nodes: self.entered_box_model_nodes.clone(),
            empty_inline_boxes,
            items: ItemQueue::Owned(items.into_iter()),
            items_kept_for_looking_ahead: look_ahead_end - range.end,
            prepared: self.prepared.clone(),
        }
    }

    pub(crate) fn next_inline_run_size(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> Option<CssPixels> {
        sequence_inline_size(context, &self.prepared, self.items(), false)
    }

    pub(crate) fn next_unbreakable_run_inline_size(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> Option<CssPixels> {
        sequence_inline_size(context, &self.prepared, self.items(), true)
    }

    /// The inline size of the content that has to fit after the current item for the line not to break there: the
    /// inline box edges up to the next text or atomic inline, past any out-of-flow items, and then the unbreakable run
    /// that text starts, or that atomic inline.
    pub(crate) fn next_line_content_inline_size(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> CssPixels {
        let items = self.items();
        let start = items
            .iter()
            .position(|item| !sits_between_line_content(item))
            .unwrap_or(items.len());
        let edges = sequence_inline_extent(
            context,
            &self.prepared,
            items[..start].iter().filter(|item| item.type_ == ItemType::InlineEdge),
            None,
        );
        let content = match items.get(start) {
            Some(item) if matches!(item.type_, ItemType::Element | ItemType::Ruby) => item.inline_extent(),
            Some(item) if item.type_ == ItemType::Text => {
                sequence_inline_size(context, &self.prepared, &items[start..], true).unwrap_or_default()
            }
            _ => CssPixels::default(),
        };
        edges + content
    }

    /// The node of the next item that's line content, past any out-of-flow items and inline box edges.
    pub(crate) fn next_line_content_node(&self) -> Option<Node> {
        self.items()
            .iter()
            .find(|item| !sits_between_line_content(item))
            .map(|item| item.node)
    }

    /// Whether the next text or atomic inline is part of the same unbreakable run as the item before it.
    pub(crate) fn next_line_content_continues_run(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> bool {
        self.items()
            .iter()
            .find(|item| !sits_between_line_content(item))
            .is_some_and(|next| match next.type_ {
                ItemType::Element | ItemType::Ruby => !next.can_break_before,
                // NB: White space ends the run only where it wraps.
                ItemType::Text => {
                    !next.can_break_before
                        && (!next.is_whitespace(context, &self.prepared)
                            || context.style(context.parent_node(next.node)).text_wrap_mode() != text_wrap_mode::WRAP)
                }
                _ => false,
            })
    }

    pub(crate) fn unbreakable_text_run_inline_size(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        item: &Item,
        style: StyleValues,
        stop_at_overflow_breakable_text: bool,
    ) -> CssPixels {
        // A word with no internal break is the whole run if the next item wraps or is wrapping white space. Overflow
        // breaking stays on the segment-measuring path. The extent includes every inline edge, and the hyphen that a
        // soft hyphen at the item's end draws if the line breaks there.
        debug_assert_eq!(item.type_, ItemType::Text);
        if item.trailing_whitespace.length_in_code_units == 0
            && !item.has_soft_wraps(&self.prepared)
            && !item.is_whitespace(context, &self.prepared)
            && (!stop_at_overflow_breakable_text || !context.overflow_break_applies_to_style(style))
        {
            if let Some(next) = self.items().first()
                && !next.can_break_before
            {
                // Wrapping white space ends the sequence without a hyphen. It can still
                // contribute to the extent under break-spaces or when it carries box edges.
                if next.type_ == ItemType::Text && next.is_whitespace(context, &self.prepared) {
                    let space_style = if next.node == item.node {
                        style
                    } else {
                        next.text_style(context)
                    };
                    if space_style.text_wrap_mode() != text_wrap_mode::WRAP {
                        return self.unbreakable_run_inline_size(context, item, stop_at_overflow_breakable_text);
                    }
                    // The word has no trailing whitespace, so only the following space
                    // can hang. There's no need to find the last non-space in the run.
                    let space = next;
                    let Some(hanging) =
                        hanging_whitespace_at_end_of_sequence(context, &self.prepared, space, space_style)
                    else {
                        return item.inline_extent();
                    };
                    if !item.carries_inline_box_edges() && !space.carries_inline_box_edges() {
                        // With negative spacing the end of the word can be farther along than
                        // the end of the space. A hanging space without edges was omitted above.
                        return item.inline_size.max(item.inline_size + space.inline_size);
                    }
                    return inline_extent_without_removed_whitespace([(item, CssPixels::default()), (space, hanging)]);
                }
            } else {
                let hyphen = hyphen_ending_sequence(
                    context,
                    &self.prepared,
                    SequenceEnd::Other,
                    None,
                    std::iter::once(item),
                    self.items().iter(),
                );
                return item.inline_extent() + hyphen;
            }
        }
        self.unbreakable_run_inline_size(context, item, stop_at_overflow_breakable_text)
    }

    pub(crate) fn unbreakable_run_inline_size(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        item: &Item,
        stop_at_overflow_breakable_text: bool,
    ) -> CssPixels {
        let items = std::iter::once(item).chain(self.items());
        let (length, end) = sequence_length(
            context,
            &self.prepared,
            items.clone(),
            stop_at_overflow_breakable_text,
            false,
        );
        if matches!(end, SequenceEnd::OverflowBreakableText | SequenceEnd::SoftWrapInText) {
            let first_grapheme_cluster = items
                .clone()
                .nth(length)
                .map(|item| first_breakable_segment(context, &self.prepared, item, end));
            let hyphen = hyphen_ending_sequence(
                context,
                &self.prepared,
                end,
                first_grapheme_cluster.as_ref(),
                std::iter::empty(),
                std::iter::empty(),
            );
            return sequence_inline_extent(
                context,
                &self.prepared,
                items.take(length).chain(first_grapheme_cluster.as_ref()),
                None,
            ) + hyphen;
        }
        let whitespace_after = end.whitespace_after(length, |index| &self.items()[index - 1]);
        let length = length.max(1);
        let hyphen = hyphen_ending_sequence(
            context,
            &self.prepared,
            end,
            None,
            items.clone().take(length),
            items.clone().skip(length),
        );
        sequence_inline_extent(context, &self.prepared, items.take(length), whitespace_after) + hyphen
    }

    pub(crate) fn inline_size_following_text(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        item: &Item,
    ) -> CssPixels {
        let items = std::iter::once(item).chain(self.items());
        let (length, end) = sequence_length(context, &self.prepared, items.clone(), false, true);
        let prefix = (end == SequenceEnd::SoftWrapInText)
            .then(|| first_breakable_segment(context, &self.prepared, self.items().get(length - 1).unwrap(), end));
        // NB: The following text ends in a hyphen where it ends at a soft hyphen that a line can break after.
        let hyphen = if prefix.is_some() || length > 1 {
            hyphen_ending_sequence(
                context,
                &self.prepared,
                end,
                prefix.as_ref(),
                items.clone().take(length),
                items.clone().skip(length),
            )
        } else {
            CssPixels::default()
        };
        sequence_inline_extent(context, &self.prepared, items.take(length).chain(prefix.as_ref()), None) + hyphen
            - item.inline_extent()
    }

    /// The advance still needed to finish the grapheme when shaping splits it across items.
    pub(super) fn grapheme_continuation_inline_size(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        item: &Item,
    ) -> CssPixels {
        let mut offset = item.offset_in_node + item.length_in_node;
        if !self.items().first().is_some_and(|next| {
            next.node == item.node && next.offset_in_node == offset && next.continues_grapheme(&self.prepared)
        }) {
            return CssPixels::default();
        }
        let style = context.style(context.parent_node(item.node));
        let text = context.pass.text_content(item.node);
        context.pass.with_grapheme_segmenter(item.node, |segmenter| {
            let end = segmenter
                .next_boundary(offset, false)
                .expect("the grapheme ends after the shaping boundary");
            let mut advance = CssPixels::default();
            for next in self.items() {
                if next.type_ != ItemType::Text || next.node != item.node || next.offset_in_node != offset {
                    break;
                }
                offset += next.length_in_node;
                if offset > end {
                    let prefix_size = next
                        .first_grapheme_cluster_inline_size(
                            &self.prepared,
                            &text.text,
                            segmenter,
                            style.letter_spacing().to_double() as f32,
                            style.word_spacing().to_double() as f32,
                        )
                        .expect("a grapheme boundary falls within the last item");
                    advance += next.border_start + next.padding_start + prefix_size;
                    break;
                }
                advance += next.border_box_inline_size();
                if offset == end {
                    break;
                }
            }
            advance
        })
    }

    pub(crate) fn next_non_whitespace_text_allows_overflow_break(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        node: Node,
        style: StyleValues,
    ) -> bool {
        self.items().first().is_some_and(|item| {
            item.type_ == ItemType::Text
                && !item.is_whitespace(context, &self.prepared)
                && if item.node == node {
                    context.overflow_break_applies_to_style(style)
                } else {
                    context.overflow_break_applies(item.node)
                }
        })
    }

    pub(crate) fn fragmented_inlines_in_pre_order(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
    ) -> Vec<Node> {
        self.entered_box_model_nodes
            .iter()
            .copied()
            .filter(|node| context.facts(*node).is_fragmented_inline())
            .collect()
    }
}

/// How far the first item after a space extends, if it reaches past the space.
fn extent_past_whitespace(prepared: &PreparedInlineContent, whitespace: &Item, item: &Item) -> Option<CssPixels> {
    // With no inline boxes a text item has no edges or margins to include. The
    // second item contributes only if it advances past the end of the first.
    if prepared.box_events.is_empty() && item.type_ == ItemType::Text {
        debug_assert!(!whitespace.carries_inline_box_edges() && !item.carries_inline_box_edges());
        let end = whitespace.inline_size + item.inline_size;
        return (end > whitespace.inline_size).then_some(end);
    }
    let extent = inline_extent([whitespace, item]);
    (extent > whitespace.inline_extent()).then_some(extent)
}

/// Min-content sizing only needs to know if a line can end at this white space.
/// The sequence's extent is the furthest edge of any of its items. If the first
/// word already extends past the space, later items cannot change the answer.
pub(super) fn can_break_before_whitespace(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    whitespace: &Item,
    items: &[Item],
) -> bool {
    if let Some(word) = items.first()
        && word.type_ == ItemType::Text
        && word.trailing_whitespace.length_in_code_units == 0
        && !word.is_whitespace(context, prepared)
        && !word.has_soft_wraps(prepared)
        && !word.collapses_into_preceding_space(prepared)
        && !whitespace.collapses_into_preceding_space(prepared)
        && extent_past_whitespace(prepared, whitespace, word).is_some()
    {
        debug_assert!(whitespace_and_sequence_inline_size(context, prepared, whitespace, items).is_some());
        return true;
    }
    whitespace_and_sequence_inline_size(context, prepared, whitespace, items).is_some()
}

pub(crate) fn whitespace_and_sequence_inline_size(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    whitespace: &Item,
    items: &[Item],
) -> Option<CssPixels> {
    // Empty inline edges at the end of a line stay with the preceding content. An atomic inline that can wrap
    // decides the break itself, leaving the whitespace on the preceding line.
    if items
        .iter()
        .find(|item| !sits_between_line_content(item))
        .is_none_or(|item| {
            item.type_ == ItemType::ForcedBreak
                || (matches!(item.type_, ItemType::Element | ItemType::Ruby) && item.can_break_before)
        })
    {
        return None;
    }
    let (length, end) = sequence_length(context, prepared, items, false, false);
    // A word between spaces usually has no trailing white space of its own. If the
    // following space hangs without any edges, only the first space and the word
    // contribute to the extent. There is no hyphen at a break before white space.
    if length == 1
        && end == SequenceEnd::Whitespace(None)
        && items[0].trailing_whitespace.length_in_code_units == 0
        && !whitespace.collapses_into_preceding_space(prepared)
        && !items[0].collapses_into_preceding_space(prepared)
    {
        return extent_past_whitespace(prepared, whitespace, &items[0]);
    }

    let prefix =
        (end == SequenceEnd::SoftWrapInText).then(|| first_breakable_segment(context, prepared, &items[length], end));
    if length == 0 && prefix.is_none() {
        return None;
    }
    let whitespace_after = end.whitespace_after(length, |index| &items[index]);
    let size = sequence_inline_extent(
        context,
        prepared,
        std::iter::once(whitespace)
            .chain(&items[..length])
            .chain(prefix.as_ref()),
        whitespace_after,
    );
    let hyphen = hyphen_ending_sequence(
        context,
        prepared,
        end,
        prefix.as_ref(),
        items[..length].iter(),
        items[length..].iter(),
    );
    (size > whitespace.inline_extent()).then_some(size + hyphen)
}

pub(crate) fn sequence_inline_size(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    items: &[Item],
    stop_at_overflow_breakable_text: bool,
) -> Option<CssPixels> {
    let (length, end) = sequence_length(context, prepared, items, stop_at_overflow_breakable_text, false);
    let first_grapheme_cluster = matches!(end, SequenceEnd::OverflowBreakableText | SequenceEnd::SoftWrapInText)
        .then(|| first_breakable_segment(context, prepared, &items[length], end));
    let whitespace_after = end.whitespace_after(length, |index| &items[index]);
    let size = sequence_inline_extent(
        context,
        prepared,
        items[..length].iter().chain(first_grapheme_cluster.as_ref()),
        whitespace_after,
    );
    let hyphen = hyphen_ending_sequence(
        context,
        prepared,
        end,
        first_grapheme_cluster.as_ref(),
        items[..length].iter(),
        items[length..].iter(),
    );
    (end == SequenceEnd::ForcedBreak || size > CssPixels::default()).then_some(size + hyphen)
}

/// Whether `item` sits between the text and atomic inlines of a line without being line content of its own: an
/// out-of-flow item or an inline box edge.
fn sits_between_line_content(item: &Item) -> bool {
    matches!(
        item.type_,
        ItemType::InlineEdge | ItemType::AbsolutelyPositionedElement | ItemType::FloatingElement
    )
}

/// The last text or atomic inline of a measured run, which a hyphen after the run follows, past any out-of-flow items
/// and inline box edges after it.
fn last_line_content<'item>(items: impl Iterator<Item = &'item Item>) -> Option<&'item Item> {
    items.filter(|item| !sits_between_line_content(item)).last()
}

/// Whether the content after a measured run can start a line there: Out-of-flow items and inline box edges sit between
/// them without a line of their own, so the next text or atomic inline after them decides.
pub(super) fn starts_line_content<'item>(mut items: impl Iterator<Item = &'item Item>) -> bool {
    items
        .find(|item| !sits_between_line_content(item))
        .is_some_and(|item| match item.type_ {
            ItemType::Text | ItemType::Element | ItemType::Ruby => item.can_break_before,
            _ => false,
        })
}

/// The width of a hyphen shown at a break inside a text item, at the end of `segment`, or after
/// the last content of `sequence` when the following content can start a line.
fn hyphen_ending_sequence<'item>(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    end: SequenceEnd,
    segment: Option<&Item>,
    sequence: impl Iterator<Item = &'item Item>,
    following: impl Iterator<Item = &'item Item>,
) -> CssPixels {
    // Only look for the content on either side of the break when a soft hyphen could end this sequence.
    if !prepared.has_soft_hyphen {
        return CssPixels::default();
    }
    let item = match end {
        SequenceEnd::SoftWrapInText => segment,
        SequenceEnd::Other if starts_line_content(following) => last_line_content(sequence),
        _ => None,
    };
    item.map_or(CssPixels::default(), |item| {
        hyphen_inline_size_after(context, prepared, item)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum SequenceEnd {
    ForcedBreak,
    OverflowBreakableText,
    SoftWrapInText,
    /// White space that wraps ends the sequence. Keep how much of its advance hangs
    /// while we have its style. None means it can be left out altogether.
    Whitespace(Option<CssPixels>),
    Other,
}

impl SequenceEnd {
    fn whitespace_after<'item>(
        self,
        length: usize,
        item_at: impl FnOnce(usize) -> &'item Item,
    ) -> Option<(&'item Item, CssPixels)> {
        if let Self::Whitespace(Some(hanging)) = self
            && length > 0
        {
            Some((item_at(length), hanging))
        } else {
            None
        }
    }
}

fn sequence_length<'item>(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    items: impl IntoIterator<Item = &'item Item>,
    stop_at_overflow_breakable_text: bool,
    include_first_whole_item: bool,
) -> (usize, SequenceEnd) {
    let mut length = 0;
    let mut has_content = false;
    for item in items {
        match item.type_ {
            ItemType::ForcedBreak => return (length, SequenceEnd::ForcedBreak),
            ItemType::BlockLevelBox => break,
            // NB: The edges of an inline box that no item took, such as those after white space that was removed at
            //     the end of the block, offer no soft wrap opportunity: They stay on the line with the content
            //     before them. Neither does an absolutely positioned box, which takes no room on the line.
            ItemType::InlineEdge | ItemType::AbsolutelyPositionedElement => {
                length += 1;
                continue;
            }
            // NB: A float offers no opportunity within a word either. One before the word goes beside the line it is on,
            //     whether or not the word fits there.
            // FIXME: A float that fits beside the start of the word leaves less room for the rest of it.
            ItemType::FloatingElement if has_content => {
                length += 1;
                continue;
            }
            _ => {}
        }
        // NB: The sequence ends at its next soft wrap opportunity, such as the one after a hyphen.
        if length > 0 && item.can_break_before {
            break;
        }
        match item.type_ {
            ItemType::Text => {
                if item.is_whitespace(context, prepared) {
                    let style = item.text_style(context);
                    if style.text_wrap_mode() == text_wrap_mode::WRAP {
                        let hanging = hanging_whitespace_at_end_of_sequence(context, prepared, item, style);
                        return (length, SequenceEnd::Whitespace(hanging));
                    }
                } else if stop_at_overflow_breakable_text
                    && context.overflow_break_applies_to_style(item.text_style(context))
                {
                    return (length, SequenceEnd::OverflowBreakableText);
                }
            }
            // NB: Whether a line can break before an atomic inline is what its item records, as checked above.
            ItemType::Element | ItemType::Ruby => {}
            _ => {
                if context.style(context.style_source(item.node)).text_wrap_mode() == text_wrap_mode::WRAP {
                    break;
                }
            }
        }
        if !(length == 0 && include_first_whole_item) && item.has_soft_wraps(prepared) {
            return (length, SequenceEnd::SoftWrapInText);
        }
        length += 1;
        has_content = true;
    }
    (length, SequenceEnd::Other)
}

fn first_breakable_segment(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    item: &Item,
    end: SequenceEnd,
) -> Item {
    let style = item.text_style(context);
    let mut cluster = Item::new(ItemType::Text, item.node, item.prepared_item_index as usize);
    cluster.margin_start = item.margin_start;
    cluster.border_start = item.border_start;
    cluster.padding_start = item.padding_start;
    cluster.entered_right_to_left_end_margin = item.entered_right_to_left_end_margin;
    if end == SequenceEnd::SoftWrapInText {
        // Only a fragment that actually ends up on a line needs its glyphs. The
        // prefix ends inside this item, so it only carries the starting edges.
        let (end, width) = item
            .first_soft_wrap_with_width(context, prepared, style)
            .expect("a soft wrap ends the measured segment");
        cluster.offset_in_node = item.offset_in_node;
        cluster.length_in_node = end - item.offset_in_node;
        cluster.inline_size = width;
        return cluster;
    }
    let text_content = context.pass.text_content(item.node);
    let first_grapheme_cluster_inline_size = context.pass.with_grapheme_segmenter(item.node, |segmenter| {
        item.first_grapheme_cluster_inline_size(
            prepared,
            &text_content.text,
            segmenter,
            style.letter_spacing().to_double() as f32,
            style.word_spacing().to_double() as f32,
        )
    });
    match first_grapheme_cluster_inline_size {
        Some(inline_size) => cluster.inline_size = inline_size,
        None => {
            cluster.inline_size = item.inline_size;
            cluster.padding_end = item.padding_end;
            cluster.border_end = item.border_end;
            cluster.margin_end = item.margin_end;
            cluster.exited_right_to_left_end_margin = item.exited_right_to_left_end_margin;
        }
    }
    cluster
}

/// How much of the white space's advance hangs. White space that hangs
/// and carries no box edges can be left out of the measurement altogether,
/// and so can white space that a line can break before.
fn hanging_whitespace_at_end_of_sequence(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    item: &Item,
    style: StyleValues<'_>,
) -> Option<CssPixels> {
    if inline_formatting_context::breaks_before_preserved_spaces(style)
        && item.wraps_at_boundary_with_preceding_node(context, prepared)
    {
        return None;
    }
    let hangs = item.is_collapsible_whitespace || style.white_space_collapse() != white_space_collapse::BREAK_SPACES;
    (!hangs || item.carries_inline_box_edges()).then_some(if hangs { item.inline_size } else { CssPixels::default() })
}

/// The inline extent of `items`, without the white space that collapses or hangs at their end. `whitespace_after` is the
/// white space that ends the sequence, if any: The line breaks after it, so the edges of the inline boxes it starts or
/// ends are on the line too, while the white space itself collapses or hangs there.
fn sequence_inline_extent<'item>(
    context: &inline_formatting_context::InlineFormattingContext<'_>,
    prepared: &PreparedInlineContent,
    items: impl Iterator<Item = &'item Item> + Clone,
    whitespace_after: Option<(&'item Item, CssPixels)>,
) -> CssPixels {
    let mut last_content = None::<(usize, CssPixels)>;
    for (index, item) in items.clone().enumerate() {
        // NB: White space at the end of a line hangs or is removed no matter which boxes out of flow come after it.
        if matches!(
            item.type_,
            ItemType::AbsolutelyPositionedElement | ItemType::FloatingElement
        ) {
            continue;
        }
        let whitespace = item.trailing_whitespace;
        if whitespace.length_in_code_units == 0 {
            last_content = Some((index, CssPixels::default()));
            continue;
        }
        let is_collapsible = item.is_collapsible_whitespace
            || matches!(
                item.text_style(context).white_space_collapse(),
                white_space_collapse::COLLAPSE | white_space_collapse::PRESERVE_BREAKS
            );
        if !is_collapsible {
            last_content = Some((index, CssPixels::default()));
        } else if (whitespace.length_in_code_units as usize) < item.length_in_node {
            last_content = Some((index, whitespace.inline_size));
        }
    }
    inline_extent_without_removed_whitespace(
        items
            .enumerate()
            .map(move |(index, item)| {
                let removed_inline_size = match last_content {
                    _ if item.collapses_into_preceding_space(prepared) => item.inline_size,
                    Some((last_index, _)) if index < last_index => CssPixels::default(),
                    Some((last_index, whitespace_inline_size)) if index == last_index => whitespace_inline_size,
                    _ => item.inline_size,
                };
                (item, removed_inline_size)
            })
            .chain(whitespace_after),
    )
}

pub(crate) fn inline_extent<'item>(items: impl IntoIterator<Item = &'item Item>) -> CssPixels {
    inline_extent_without_removed_whitespace(items.into_iter().map(|item| (item, CssPixels::default())))
}

fn inline_extent_without_removed_whitespace<'item>(
    items: impl IntoIterator<Item = (&'item Item, CssPixels)>,
) -> CssPixels {
    let mut position = CssPixels::default();
    let mut extent = None::<CssPixels>;
    let mut held_end_margin = CssPixels::default();
    for (item, removed_inline_size) in items {
        held_end_margin += item.entered_right_to_left_end_margin;
        position += item.margin_start - item.entered_right_to_left_end_margin + item.border_box_inline_size()
            - removed_inline_size;
        let end = (position - item.padding_end - item.border_end).max(position + item.margin_end);
        extent = Some(extent.map_or(end, |extent| extent.max(end)));
        position += item.margin_end;
        // NB: The end margin of a box that started before these items is already part of the line.
        let released_end_margin = item.exited_right_to_left_end_margin.max(held_end_margin);
        position += released_end_margin;
        held_end_margin -= released_end_margin;
    }
    extent.unwrap_or_default()
}

/// What an atomic inline stands for in the text around it when looking for soft wrap opportunities.
static OBJECT_REPLACEMENT_CHARACTER: [u16; 1] = [0xFFFC];

/// What a `<wbr>` stands for in the text before the text after it when looking for soft wrap opportunities.
static ZERO_WIDTH_SPACE: [u16; 1] = [0x200B];
