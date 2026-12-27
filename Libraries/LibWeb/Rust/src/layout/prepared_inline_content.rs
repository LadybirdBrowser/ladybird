/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::fc_run_cache::{FcRunCacheValidity, run_root_validity};
use super::inline_level_iterator::ItemType;
use super::*;
use libgfx_rust::font::FontHandle;
use libgfx_rust::text_layout::{ShapingLanguage, SharedShape};
use std::sync::Arc;

/// Lines at the widths for which every item makes the same fit decision.
/// A weak reference lets the last fragment using them free their contents.
pub(super) struct KeptLines {
    pub(super) widths: std::ops::Range<CssPixels>,
    pub(super) marker: Option<block_formatting_context::OutsideMarkerLine>,
    pub(super) baselines: formatting_context::DerivedBaselines,
    pub(super) content: std::sync::Weak<inline_content::InlineContent>,
}

/// Only text with plain inline boxes needs these metrics and retained lines.
pub(super) struct PreparedLineLayout {
    /// The widest unbreakable word, which can span several text nodes.
    pub(super) minimum_width: Option<CssPixels>,
    /// The block's metrics followed by any differing inline subtrees,
    /// ordered by node index for lookup after line breaking.
    pub(super) metrics: Option<Box<[InlineTextMetrics]>>,
    pub(super) kept_lines: std::sync::Mutex<Option<KeptLines>>,
}

impl PreparedLineLayout {
    pub(super) fn lines_at(
        &self,
        available: CssPixels,
        marker: Option<block_formatting_context::OutsideMarkerLine>,
    ) -> Option<(Arc<inline_content::InlineContent>, formatting_context::DerivedBaselines)> {
        let lines = self.kept_lines();
        let kept = lines.as_ref()?;
        if kept.marker != marker || !kept.widths.contains(&available) {
            return None;
        }
        Some((kept.content.upgrade()?, kept.baselines))
    }

    pub(super) fn kept_lines(&self) -> std::sync::MutexGuard<'_, Option<KeptLines>> {
        self.kept_lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub(crate) struct PreparedInlineContent {
    pub(super) validity: FcRunCacheValidity,
    pub(super) items: Box<[PreparedItem]>,
    pub(super) box_events: Box<[InlineBoxEvent]>,
    pub(super) fonts: smallvec::SmallVec<[FontHandle; 1]>,
    /// The language the text is shaped in, other than in the text nodes of [`Self::other_languages`].
    pub(super) language: ShapingLanguage,
    pub(super) other_languages: Option<Box<HashMap<Node, ShapingLanguage>>>,
    pub(super) tab_stops: Box<[PreparedTabStop]>,
    /// Prepared item indices paired with runs of consecutive soft wraps in their text nodes,
    /// ordered by item and then UTF-16 offset.
    pub(super) soft_wraps: Box<[(u32, std::ops::Range<u32>)]>,
    pub(super) has_soft_hyphen: bool,
    pub(super) can_resolve_text_directly: bool,
    pub(super) line_layout: Option<Box<PreparedLineLayout>>,
    pub(super) bidi: Option<Box<PreparedBidi>>,
    /// The spaces that text-autospace inserts before text items, ordered by item.
    pub(super) autospace_gaps: Box<[AutospaceGap]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct InlineTextMetrics {
    pub(super) node: Node,
    pub(super) shift: CssPixels,
    pub(super) font_baseline: CssPixels,
    pub(super) font_box_size: CssPixels,
    pub(super) normal_line_height: bool,
    /// How far this box and its ancestors reach from the line's baseline.
    pub(super) above: CssPixels,
    pub(super) below: CssPixels,
}

impl InlineTextMetrics {
    pub(super) fn new(node: Node, style: StyleValues, shift: CssPixels, enclosing: Option<Self>) -> Option<Self> {
        if text_emphasis::text_is_marked(*style) {
            return None;
        }
        let font = style.font().first_available_font_metrics();
        let font_baseline = line_builder::font_metric_in_whole_pixels(font.ascent);
        let font_descent = line_builder::font_metric_in_whole_pixels(font.descent);
        let font_box_size = font_baseline + font_descent;
        let bounds =
            line_builder::TextLayoutBounds::from_rounded_metrics(font_baseline, font_descent, style.line_height());
        // Accumulating baseline shifts outside-in instead of inside-out
        // must not change the result through saturation. Allow half the
        // coordinate range for the line's origin and the rest for the
        // extents, font metrics and differences of accumulated shifts.
        if [bounds.ascent, bounds.descent, font_baseline, font_box_size, shift]
            .into_iter()
            .any(|value| value.raw_value().unsigned_abs() > i32::MAX as u32 / 16)
        {
            return None;
        }
        let mut above = bounds.ascent - shift;
        let mut below = bounds.descent + shift;
        if let Some(parent) = enclosing {
            above = above.max(parent.above);
            below = below.max(parent.below);
        }
        Some(Self {
            node,
            shift,
            font_baseline,
            font_box_size,
            normal_line_height: style.line_height_is_normal(),
            above,
            below,
        })
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct PreparedBidi {
    pub(super) positions: Box<[Option<bidi::Position>]>,
    pub(super) empty_inline_positions: HashMap<Node, bidi::EmptyInlinePosition>,
    pub(super) paragraphs: Arc<[bidi::Paragraph]>,
    /// The basis used to resolve percentage edges of otherwise empty inlines, if any.
    pub(super) inline_edge_basis: Option<CssPixels>,
}

const _: () = {
    const fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<PreparedInlineContent>();
};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PreparedItem {
    shape: Option<SharedShape>,
    node: Node,
    offset_in_node: u32,
    length_in_node: u32,
    bits: u16,
    /// For a text item, which of [`PreparedInlineContent::fonts`] its text is set in.
    font_index: u16,
}

const _: () = assert!(size_of::<PreparedItem>() == 24);

const ITEM_TYPES_BY_DISCRIMINANT: [ItemType; 6] = [
    ItemType::Text,
    ItemType::Element,
    ItemType::BlockLevelBox,
    ItemType::ForcedBreak,
    ItemType::AbsolutelyPositionedElement,
    ItemType::FloatingElement,
];

const _: () = {
    let mut discriminant = 0;
    while discriminant < ITEM_TYPES_BY_DISCRIMINANT.len() {
        assert!(ITEM_TYPES_BY_DISCRIMINANT[discriminant] as usize == discriminant);
        discriminant += 1;
    }
};

impl PreparedItem {
    // The three low bits store either the item type or, when the item has a shape, the glyph run's text type.
    const TYPE_MASK: u16 = 0b111;
    pub(super) const PRESERVED_ASCII_WHITESPACE: u16 = 1 << 3;
    pub(super) const COLLAPSIBLE_WHITESPACE: u16 = 1 << 4;
    pub(super) const CAN_BREAK_BEFORE: u16 = 1 << 5;
    pub(super) const TRAILING_WHITESPACE_IS_WHOLE_ITEM: u16 = 1 << 6;
    pub(super) const TAKES_LEADING_EDGES: u16 = 1 << 7;
    pub(super) const TAKES_TRAILING_EDGES: u16 = 1 << 8;
    pub(super) const UPRIGHT: u16 = 1 << 9;
    pub(super) const TAB_STOP: u16 = 1 << 10;
    pub(super) const SOFT_WRAPS: u16 = 1 << 11;
    pub(super) const CONTINUES_GRAPHEME: u16 = 1 << 12;
    pub(super) const IS_ONLY_GRAPHEME_CONTINUATION: u16 = 1 << 13;
    /// Collapsible white space that follows another collapsible space, which it collapses into.
    pub(super) const COLLAPSES_INTO_PRECEDING_SPACE: u16 = 1 << 14;
    pub(super) const BREAK_AFTER_WBR: u16 = 1 << 15;

    pub(super) fn new(type_: ItemType, node: Node, flags: u16) -> Self {
        debug_assert_ne!(type_, ItemType::Text);
        Self {
            shape: None,
            node,
            offset_in_node: 0,
            length_in_node: 0,
            bits: type_ as u16 | flags,
            font_index: 0,
        }
    }

    /// The forced break of a preserved newline at `offset_in_node` in the text of `node`.
    pub(super) fn newline(node: Node, offset_in_node: usize) -> Self {
        Self {
            offset_in_node: u32::try_from(offset_in_node).expect("text offsets fit in 32 bits"),
            ..Self::new(ItemType::ForcedBreak, node, 0)
        }
    }

    pub(super) fn text(
        node: Node,
        text_range: std::ops::Range<usize>,
        shape: SharedShape,
        text_type: u8,
        font_index: u16,
        flags: u16,
    ) -> Self {
        debug_assert!(u16::from(text_type) <= Self::TYPE_MASK);
        Self {
            shape: Some(shape),
            node,
            offset_in_node: u32::try_from(text_range.start).expect("text offsets fit in 32 bits"),
            length_in_node: u32::try_from(text_range.len()).expect("text lengths fit in 32 bits"),
            bits: u16::from(text_type) | flags,
            font_index,
        }
    }

    pub(super) fn type_(&self) -> ItemType {
        if self.shape.is_some() {
            ItemType::Text
        } else {
            ITEM_TYPES_BY_DISCRIMINANT[usize::from(self.bits & Self::TYPE_MASK)]
        }
    }

    pub(super) fn node(&self) -> Node {
        self.node
    }

    pub(super) fn font_index(&self) -> u16 {
        self.font_index
    }

    pub(super) fn at_offset(&self, offset_in_node: u32) -> Self {
        Self {
            offset_in_node,
            ..self.clone()
        }
    }

    /// The same item with a shape that shares no reference count with others (see `SharedShape`).
    pub(super) fn with_own_shape_reference_count(&self) -> Self {
        Self {
            shape: self.shape.as_ref().map(SharedShape::with_own_reference_count),
            ..self.clone()
        }
    }

    pub(super) fn offset_in_node(&self) -> usize {
        self.offset_in_node as usize
    }

    pub(super) fn length_in_node(&self) -> usize {
        self.length_in_node as usize
    }

    #[track_caller]
    pub(super) fn shape(&self) -> &SharedShape {
        self.shape.as_ref().expect("a text item carries its shaped text")
    }

    pub(super) fn trailing_whitespace(&self, inline_size: CssPixels) -> line_box_fragment::TrailingWhitespace {
        if self.has(PreparedItem::TRAILING_WHITESPACE_IS_WHOLE_ITEM) {
            line_box_fragment::TrailingWhitespace {
                length_in_code_units: line_box_fragment::code_units_u32(self.length_in_node()),
                inline_size,
                ascii_inline_size: inline_size,
            }
        } else {
            let shape = self.shape();
            let length_in_code_units = shape.trailing_whitespace_length_in_code_units();
            if length_in_code_units == 0 {
                line_box_fragment::TrailingWhitespace::default()
            } else {
                line_box_fragment::TrailingWhitespace {
                    length_in_code_units: line_box_fragment::code_units_u32(length_in_code_units),
                    inline_size: CssPixels::nearest_value_for_f32(shape.trailing_whitespace_advance()),
                    ascii_inline_size: CssPixels::nearest_value_for_f32(shape.trailing_ascii_whitespace_advance()),
                }
            }
        }
    }

    pub(super) fn text_type(&self) -> u8 {
        debug_assert!(self.shape.is_some());
        (self.bits & Self::TYPE_MASK) as u8
    }

    pub(super) fn has(&self, flag: u16) -> bool {
        self.bits & flag != 0
    }

    pub(super) fn set(&mut self, flag: u16) {
        self.bits |= flag;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct InlineBoxEvent {
    position: u32,
    entered_box: Node,
}

const _: () = assert!(size_of::<InlineBoxEvent>() == 8);

impl InlineBoxEvent {
    const LEAVES_BEFORE_ITEM: u32 = 1 << 31;

    pub(super) fn position_at(item_index: usize, within_item: bool) -> u32 {
        let position = u32::try_from(item_index << 1 | usize::from(within_item)).expect("item indices fit in 31 bits");
        assert!(position < Self::LEAVES_BEFORE_ITEM, "item indices fit in 30 bits");
        position
    }

    pub(super) fn entering(position: u32, node: Node) -> Self {
        Self {
            position,
            entered_box: node,
        }
    }

    pub(super) fn leaving_innermost_box(position: u32, before_item: bool) -> Self {
        Self {
            position: position | if before_item { Self::LEAVES_BEFORE_ITEM } else { 0 },
            entered_box: NodeSlotId::INVALID,
        }
    }

    pub(super) fn position(&self) -> u32 {
        self.position & !Self::LEAVES_BEFORE_ITEM
    }

    pub(super) fn item_index(&self) -> usize {
        (self.position() >> 1) as usize
    }

    /// Whether the box ended before the item at this position began, instead of with that item.
    pub(super) fn leaves_before_item(&self) -> bool {
        self.position & Self::LEAVES_BEFORE_ITEM != 0
    }

    pub(super) fn entered_box(&self) -> Option<Node> {
        (!self.entered_box.is_invalid()).then_some(self.entered_box)
    }
}

/// The words and spaces of a text node that would make one fragment.
pub(super) struct JoinedText {
    pub(super) glyphs: libgfx_rust::text_layout::GlyphBuffer,
    pub(super) length: usize,
    pub(super) width: CssPixels,
    pub(super) first_space: Option<CssPixels>,
    pub(super) trailing_whitespace: line_box_fragment::TrailingWhitespace,
}

impl JoinedText {
    pub(super) fn from_items(items: &[PreparedItem]) -> Option<Self> {
        let first = &items[0];
        let mut length = 0;
        let mut width = CssPixels::default();
        let mut first_space = None;
        let mut trailing_whitespace = line_box_fragment::TrailingWhitespace::default();
        for text in items {
            // The caller grouped these by node, so they share a language.
            // A simple run puts one glyph at each UTF-16 code unit. Offsets
            // in the joined run must agree with the text at every boundary.
            if first.font_index != text.font_index
                || first.offset_in_node() + length != text.offset_in_node()
                || text.text_type() == line_box_fragment::GLYPH_TEXT_TYPE_RTL
                || text.has(PreparedItem::UPRIGHT)
                || text.shape().glyphs().len() != text.length_in_node()
            {
                return None;
            }
            if first_space.is_none() && text.has(PreparedItem::COLLAPSIBLE_WHITESPACE) {
                first_space = Some(width);
            }
            let size = CssPixels::nearest_value_for_f32(text.shape().width());
            trailing_whitespace.append_text(text.length_in_node(), text.trailing_whitespace(size));
            length += text.length_in_node();
            width += size;
        }
        let glyphs =
            libgfx_rust::text_layout::GlyphBuffer::join_simple_shapes(items.iter().map(PreparedItem::shape), length)?;
        Some(Self {
            glyphs,
            length,
            width,
            first_space,
            trailing_whitespace,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PreparedTabStop {
    pub(super) item_index: u32,
    pub(super) tab_count: u32,
    pub(super) tab_inline_size: CssPixels,
    pub(super) zero_advance: f32,
    pub(super) upright_advance: Option<f32>,
}

const _: () = assert!(size_of::<PreparedTabStop>() == 24);

/// The space that text-autospace inserts before a text item, after the text item `previous_item_index` ends.
// https://drafts.csswg.org/css-text-4/#text-autospace-property
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AutospaceGap {
    pub(super) item_index: u32,
    pub(super) previous_item_index: u32,
    pub(super) inline_size: CssPixels,
}

#[derive(Default)]
pub(crate) struct InlineContentPreparationBuffers {
    pub(super) items: Vec<PreparedItem>,
    pub(super) box_events: Vec<InlineBoxEvent>,
    pub(super) fonts: smallvec::SmallVec<[FontHandle; 1]>,
    /// The first text node's language and the nodes that use another one.
    language: Option<ShapingLanguage>,
    other_languages: Option<Box<HashMap<Node, ShapingLanguage>>>,
    pub(super) tab_stops: Vec<PreparedTabStop>,
    pub(super) soft_wraps: Vec<(u32, std::ops::Range<u32>)>,
    pub(super) has_soft_hyphen: bool,
    pub(super) box_stack: Vec<Node>,
    pub(super) autospace_gaps: Vec<AutospaceGap>,
    /// Whether text-autospace applies to any text node prepared so far.
    pub(super) has_autospace: bool,
}

impl InlineContentPreparationBuffers {
    pub(super) fn note_soft_wraps(&mut self, range: std::ops::Range<u32>) {
        if range.is_empty() {
            return;
        }
        let item = u32::try_from(self.items.len()).expect("item indices fit in 32 bits");
        if let Some((last, offsets)) = self.soft_wraps.last_mut()
            && *last == item
            && offsets.end == range.start
        {
            offsets.end = range.end;
        } else {
            self.soft_wraps.push((item, range));
        }
    }

    pub(super) fn note_language(&mut self, text_node: Node, language: ShapingLanguage) {
        if *self.language.get_or_insert(language) != language {
            self.other_languages.get_or_insert_default().insert(text_node, language);
        }
    }

    pub(super) fn take_prepared_inline_content(&mut self, validity: FcRunCacheValidity) -> PreparedInlineContent {
        self.box_stack.clear();
        PreparedInlineContent {
            validity,
            items: self.items.drain(..).collect(),
            box_events: self.box_events.drain(..).collect(),
            fonts: std::mem::take(&mut self.fonts),
            language: self.language.take().unwrap_or_default(),
            other_languages: self.other_languages.take(),
            tab_stops: self.tab_stops.drain(..).collect(),
            soft_wraps: self.soft_wraps.drain(..).collect(),
            has_soft_hyphen: std::mem::take(&mut self.has_soft_hyphen),
            can_resolve_text_directly: false,
            line_layout: None,
            bidi: None,
            autospace_gaps: self.autospace_gaps.drain(..).collect(),
        }
    }
}

impl PreparedInlineContent {
    /// An empty inline box or one with padding may need the full item resolver.
    /// Both can still be measured outside a column when the lines stay together.
    /// Absolutely positioned children only leave their static positions on the lines.
    pub(super) fn can_measure_as_unbroken_text(&self, pass: &LayoutPass<'_>) -> bool {
        self.items
            .iter()
            .all(|item| matches!(item.type_(), ItemType::Text | ItemType::AbsolutelyPositionedElement))
            && self
                .box_events
                .iter()
                .filter_map(InlineBoxEvent::entered_box)
                .all(|node| {
                    let facts = NodeFacts::new(pass, node);
                    let style = facts.style();
                    style.display() == FfiDisplay::inline()
                        && style.position() == crate::css::css_enums::positioning::STATIC
                        && !facts.insets_use_anchor_functions()
                        && !crate::painting::style_queries::references_svg_resource(style.mask())
                })
    }

    pub(super) fn minimum_width_for_prepared_lines(&self) -> Option<CssPixels> {
        self.line_layout.as_deref()?.minimum_width
    }

    pub(super) fn inline_text_metrics(&self) -> Option<&[InlineTextMetrics]> {
        self.line_layout.as_deref()?.metrics.as_deref()
    }

    pub(super) fn bidi_position(&self, item_index: usize) -> Option<bidi::Position> {
        self.bidi.as_ref()?.positions.get(item_index).copied().flatten()
    }

    pub(super) fn empty_inline_bidi_position(&self, node: Node) -> Option<&bidi::EmptyInlinePosition> {
        self.bidi.as_ref()?.empty_inline_positions.get(&node)
    }

    pub(super) fn bidi_paragraphs(&self) -> Arc<[bidi::Paragraph]> {
        self.bidi
            .as_ref()
            .map_or_else(Arc::default, |bidi| bidi.paragraphs.clone())
    }

    /// The tab stop of `item`, a text item that starts with tabs.
    pub(super) fn tab_stop_of_item(&self, item: u32) -> Option<&PreparedTabStop> {
        let index = self
            .tab_stops
            .binary_search_by_key(&item, |stop| stop.item_index)
            .ok()?;
        self.tab_stops.get(index)
    }

    /// The space that text-autospace inserts before the text item `item`, which goes before its first line fragment
    /// unless that starts a line.
    pub(super) fn autospace_gap_before_item(&self, item: usize) -> Option<&AutospaceGap> {
        if self.autospace_gaps.is_empty() {
            return None;
        }
        let item = u32::try_from(item).ok()?;
        let index = self
            .autospace_gaps
            .binary_search_by_key(&item, |gap| gap.item_index)
            .ok()?;
        self.autospace_gaps.get(index)
    }

    /// Whether the space that text-autospace inserts before a text item goes on the left of its text.
    // https://drafts.csswg.org/css-text-4/#text-autospace-property
    // "Spacing introduced by 'text-autospace' is inserted after bidi reordering."
    // NB: The space goes between the item and the text before it, wherever the bidi reordering puts them. Of the two
    //     bidi levels, the lower one is the run that holds them both, so its direction decides which side that is.
    pub(super) fn autospace_gap_is_on_left(&self, gap: &AutospaceGap) -> bool {
        let level_at = |item_index: u32, at_end: bool| {
            let bidi = self.bidi.as_ref()?;
            let position = (*bidi.positions.get(item_index as usize)?)?;
            let paragraph = bidi.paragraphs.get(position.paragraph)?;
            let item = &self.items[item_index as usize];
            let offset = position.offset
                + if at_end {
                    item.length_in_node().saturating_sub(1)
                } else {
                    0
                };
            Some(paragraph.level_at(offset))
        };
        match (level_at(gap.item_index, false), level_at(gap.previous_item_index, true)) {
            (Some(level), Some(previous_level)) => {
                bidi::direction_of_level(level.min(previous_level)) != direction::RTL
            }
            _ => self.items[gap.item_index as usize].text_type() != line_box_fragment::GLYPH_TEXT_TYPE_RTL,
        }
    }

    pub(super) fn soft_wrap_offsets(
        &self,
        item_index: usize,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = usize> + '_ {
        let first_offset = range.start.saturating_add(1);
        let end = range.end;
        let wraps = if self.items[item_index].has(PreparedItem::SOFT_WRAPS) {
            let first = self.soft_wraps.partition_point(|(index, offsets)| {
                (*index as usize, offsets.end as usize) <= (item_index, first_offset)
            });
            &self.soft_wraps[first..]
        } else {
            &[]
        };
        wraps
            .iter()
            .take_while(move |(index, offsets)| *index as usize == item_index && (offsets.start as usize) < end)
            .flat_map(move |(_, offsets)| (offsets.start as usize).max(first_offset)..(offsets.end as usize).min(end))
    }

    /// The first break in this item and the width of the prefix if we break there. Shaping
    /// the prefix alone can make it wider than the whole word.
    pub(super) fn first_soft_wrap_with_width(
        &self,
        context: &inline_formatting_context::InlineFormattingContext<'_>,
        style: StyleValues<'_>,
        item_index: usize,
        range: std::ops::Range<usize>,
    ) -> Option<(usize, CssPixels)> {
        let start = range.start;
        let end = self.soft_wrap_offsets(item_index, range).next()?;
        let item = &self.items[item_index];
        let text_content = context.pass.text_content(item.node());
        // We keep short Latin words together even when their letters shape independently.
        // If a single letter makes up both the prefix and the first glyph, its advance
        // is the width we'd get shaping the prefix alone.
        if end == start + 1
            && start == item.offset_in_node()
            && item.text_type() == line_box_fragment::GLYPH_TEXT_TYPE_LTR
            && !item.has(PreparedItem::TAB_STOP | PreparedItem::UPRIGHT)
            && !item.shape().requires_context_for_breaks()
            && style.letter_spacing() == CssPixels::default()
            && let Ok(letter) = u8::try_from(text_content.text[start])
            && letter.is_ascii_alphabetic()
            && let [first, next, ..] = &item.shape().glyphs()[..]
            && first.length_in_code_units() == 1
            && next.length_in_code_units() != 0
        {
            return Some((end, CssPixels::nearest_value_for_f32(first.advance)));
        }
        let width = self.soft_wrap_segment_width(
            item,
            &text_content.text,
            start..end,
            style.letter_spacing().to_double() as f32,
            style.word_spacing().to_double() as f32,
        );
        Some((end, CssPixels::nearest_value_for_f32(width)))
    }

    pub(super) fn soft_wrap_segment_width(
        &self,
        item: &PreparedItem,
        text: &[u16],
        range: std::ops::Range<usize>,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> f32 {
        libgfx_rust::text_layout::shaped_text_width(
            self.font_of(item),
            &text[range.clone()],
            libgfx_rust::text_layout::TextType::try_from(item.text_type()).expect("invalid Gfx::GlyphRun::TextType"),
            letter_spacing,
            word_spacing,
            text_chunker::joining_context(text, range),
            item.has(PreparedItem::UPRIGHT),
            self.language_of(item),
        )
    }

    /// The glyphs of one of this content's text items before any line breaks split it.
    pub(super) fn glyph_run<'a>(&'a self, item: &'a PreparedItem) -> line_box_fragment::ItemGlyphRun<'a> {
        let shape = item.shape();
        line_box_fragment::ItemGlyphRun {
            glyphs: std::borrow::Cow::Borrowed(shape.glyphs()),
            font: self.font_of(item),
            language: self.language_of(item),
            text_type: item.text_type(),
            width: shape.width(),
            is_upright: item.has(PreparedItem::UPRIGHT),
        }
    }

    /// The font the text of `item`, one of this content's text items, is set in.
    pub(super) fn font_of(&self, item: &PreparedItem) -> &FontHandle {
        &self.fonts[usize::from(item.font_index)]
    }

    /// The language the text of `item`, one of this content's text items, is shaped in.
    pub(super) fn language_of(&self, item: &PreparedItem) -> ShapingLanguage {
        self.other_languages
            .as_ref()
            .and_then(|languages| languages.get(&item.node()).copied())
            .unwrap_or(self.language)
    }

    pub(crate) fn for_block_container(
        pass: LayoutPass<'_>,
        block_container: Node,
        inline_basis: CssPixels,
    ) -> Arc<Self> {
        let Some(memos) = pass
            .prepared_inline_content_memos()
            .filter(|_| !pass.lays_out_with_position_option() && !pass.reads_first_line_styles())
        else {
            return Arc::new(Self::prepare(pass, block_container, inline_basis));
        };
        if let Some(kept) = memos.kept(block_container, run_root_validity(&pass, block_container), inline_basis) {
            if cfg!(debug_assertions) || run_repeatability::verification_is_enabled() {
                kept.verify_against_fresh_preparation(pass, block_container, inline_basis);
            }
            return kept;
        }
        let prepared = Arc::new(Self::prepare(pass, block_container, inline_basis));
        if !prepared.is_empty() {
            memos.keep(block_container, prepared.clone());
        }
        prepared
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty() && self.box_events.is_empty()
    }

    fn verify_against_fresh_preparation(&self, pass: LayoutPass<'_>, block_container: Node, inline_basis: CssPixels) {
        let fresh = Self::prepare(pass, block_container, inline_basis);
        if let Some(difference) = self.first_difference_from(&fresh) {
            panic!(
                "the inline content kept for {block_container:?} differs from its fresh preparation in {difference}"
            );
        }
    }

    fn first_difference_from(&self, fresh: &Self) -> Option<String> {
        fn first_difference<T: PartialEq + std::fmt::Debug>(name: &str, kept: &[T], fresh: &[T]) -> Option<String> {
            let index = (0..kept.len().max(fresh.len())).find(|index| kept.get(*index) != fresh.get(*index))?;
            Some(format!(
                "{name} {index}: kept {:?}, prepared {:?}",
                kept.get(index),
                fresh.get(index)
            ))
        }
        first_difference("item", &self.items, &fresh.items)
            .or_else(|| first_difference("inline box event", &self.box_events, &fresh.box_events))
            .or_else(|| first_difference("font", &self.fonts, &fresh.fonts))
            .or_else(|| first_difference("tab stop", &self.tab_stops, &fresh.tab_stops))
            .or_else(|| first_difference("soft wrap", &self.soft_wraps, &fresh.soft_wraps))
            .or_else(|| first_difference("autospace gap", &self.autospace_gaps, &fresh.autospace_gaps))
            .or_else(|| {
                (self.has_soft_hyphen != fresh.has_soft_hyphen).then(|| "different soft hyphen presence".to_owned())
            })
            .or_else(|| {
                (self.can_resolve_text_directly != fresh.can_resolve_text_directly)
                    .then(|| "different text item resolution".to_owned())
            })
            .or_else(|| {
                (self.minimum_width_for_prepared_lines() != fresh.minimum_width_for_prepared_lines())
                    .then(|| "different item breaks".to_owned())
            })
            .or_else(|| {
                (self.inline_text_metrics() != fresh.inline_text_metrics())
                    .then(|| "different inline alignment".to_owned())
            })
            .or_else(|| (self.bidi != fresh.bidi).then(|| "different paragraph bidi data".to_owned()))
    }
}

#[derive(Default)]
pub(crate) struct PreparedInlineContentMemos {
    by_slot: super::pass_column::ForkSharedRows<Option<Arc<PreparedInlineContent>>>,
}

impl PreparedInlineContentMemos {
    /// The bytes of the rows and of the prepared content they hold.
    pub(crate) fn heap_size(&self, sizer: &mut crate::heap_size::HeapSizer) -> usize {
        self.by_slot.heap_size(|row| {
            row.as_ref().map_or(0, |content| {
                let shallow = sizer.arc_shallow(content);
                if shallow == 0 {
                    return 0;
                }
                shallow
                    + content.line_layout.as_deref().map_or(0, size_of_val)
                    + size_of_val(&*content.items)
                    + size_of_val(&*content.box_events)
                    + content.inline_text_metrics().map_or(0, size_of_val)
                    + crate::heap_size::small_vec_bytes(&content.fonts)
                    + size_of_val(&*content.tab_stops)
                    + size_of_val(&*content.soft_wraps)
                    + size_of_val(&*content.autospace_gaps)
                    + content.bidi.as_deref().map_or(0, |bidi| {
                        size_of::<PreparedBidi>()
                            + size_of_val(&*bidi.positions)
                            + crate::heap_size::map_bytes(&bidi.empty_inline_positions)
                            + sizer.arc(&bidi.paragraphs)
                    })
            })
        })
    }

    pub(crate) fn fork(&self) -> Self {
        Self {
            by_slot: self.by_slot.fork(),
        }
    }

    pub(crate) fn kept(
        &self,
        block_container: Node,
        validity: FcRunCacheValidity,
        inline_basis: CssPixels,
    ) -> Option<Arc<PreparedInlineContent>> {
        self.by_slot.with_row(block_container.slot_index() as usize, |kept| {
            kept?
                .as_ref()
                .filter(|kept| {
                    kept.validity == validity
                        && kept
                            .bidi
                            .as_ref()
                            .and_then(|bidi| bidi.inline_edge_basis)
                            .is_none_or(|basis| basis == inline_basis)
                })
                .cloned()
        })
    }

    pub(crate) fn keep(&self, block_container: Node, prepared: Arc<PreparedInlineContent>) {
        self.by_slot
            .with_row_mut(block_container.slot_index() as usize, |kept| *kept = Some(prepared));
    }

    pub(super) fn cover_slots(&mut self, slot_count: usize) {
        self.by_slot.cover_slots(slot_count);
    }

    pub(crate) fn forget(&mut self, slot: u32) {
        self.by_slot.reset_row_where(slot as usize, Option::is_some);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaping_languages_belong_to_one_preparation() {
        let first = Node::new(1, 1);
        let other = Node::new(2, 1);
        let english = ShapingLanguage::from_tag(&"en".encode_utf16().collect::<Vec<_>>());
        let turkish = ShapingLanguage::from_tag(&"tr".encode_utf16().collect::<Vec<_>>());
        let validity = FcRunCacheValidity {
            slot_generation: 1,
            fragment_cache_epoch: 0,
        };
        let mut buffers = InlineContentPreparationBuffers::default();
        buffers.note_language(first, english);
        buffers.note_language(other, turkish);
        let mixed = buffers.take_prepared_inline_content(validity);
        assert_eq!(mixed.language, english);
        assert_eq!(mixed.other_languages.as_deref().unwrap().get(&other), Some(&turkish));

        buffers.note_language(first, turkish);
        buffers.note_language(other, turkish);
        let single = buffers.take_prepared_inline_content(validity);
        assert_eq!(single.language, turkish);
        assert!(single.other_languages.is_none());
    }

    #[test]
    fn soft_wraps_exclude_both_ends_of_the_remaining_text() {
        let mut buffers = InlineContentPreparationBuffers::default();
        let wraps_by_item = [&[2, 3, 4, 8, 10, 11][..], &[12, 13]];
        for (item, wraps) in wraps_by_item.into_iter().enumerate() {
            for &offset in wraps {
                buffers.note_soft_wraps(offset..offset + 1);
            }
            buffers.items.push(PreparedItem::text(
                Node::new(item as u32 + 1, 1),
                0..15,
                SharedShape::from_glyphs(Default::default(), 0., 0, 0., 0.),
                0,
                0,
                PreparedItem::SOFT_WRAPS,
            ));
        }
        let content = buffers.take_prepared_inline_content(FcRunCacheValidity {
            slot_generation: 1,
            fragment_cache_epoch: 0,
        });
        assert_eq!(content.soft_wraps.len(), 4);
        for (item, expected) in wraps_by_item.into_iter().enumerate() {
            for start in 0..=15 {
                for end in start..=15 {
                    assert!(
                        content.soft_wrap_offsets(item, start..end).eq(expected
                            .iter()
                            .copied()
                            .filter(|&offset| (offset as usize) > start && (offset as usize) < end)
                            .map(|offset| offset as usize))
                    );
                }
            }
        }
    }
}
