/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Layout styles share the style engine's immutable records. Derivation edits only the
//! affected groups, and publishes final animated payloads as an independent base record.

use super::StyleEngine;
use crate::css::computed_value_types::*;
use crate::css::css_enums;
use crate::css::css_enums::{
    display_inside, display_internal, display_outside, flex_direction, justify_content, vertical_align,
};
use crate::css::display::FfiDisplay;
use crate::css::table_group_builder::group_index;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnonymousStyleKind {
    Wrapper,
    TableRow,
    TableCell,
    Table,
    InlineTable,
    MissingTableCell,
    TableWrapper,
    ButtonFlexWrapper,
    ButtonContentBox,
    FieldsetContentWrapper,
    InlineStyleWrapper,
    /// The inline box a writing suggestion's text renders in after the caret.
    WritingSuggestion,
    /// The inline-block a text is set in as a horizontal-in-vertical composition.
    TextCombine,
    GeneratedImage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AnonymousStyleOverrides {
    pub overflow_x: u8,
    pub overflow_y: u8,
    pub columns_from_parent: bool,
}

/// What an anonymous box derives its record from as it is styled again: the record it held, its parent's, and the one
/// it takes its column properties from, if any.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Reinheritance {
    record: u64,
    parent: u64,
    column_source: Option<u64>,
}

#[derive(Clone, Copy)]
pub(crate) struct DerivedStyleRecord {
    pub record: u64,
    pub payloads: crate::layout::node_data::LayoutStyleRef,
}

impl DerivedStyleRecord {
    /// Pins `record` for a layout row and names its group payloads.
    pub(crate) fn pin(engine: &mut StyleEngine, record: u64) -> Self {
        engine.pin_layout_style_record(record);
        let payloads = engine
            .style_record_payloads(record)
            .expect("a layout style record is live");
        Self {
            record,
            payloads: crate::layout::node_data::LayoutStyleRef::of_groups(payloads),
        }
    }
}

/// A style record that a layout row pins, whose values stay alive for whoever reads the row as it was published, after
/// the row let go of the record too.
pub(crate) struct HeldLayoutStyle {
    derived: DerivedStyleRecord,
    held: std::sync::Arc<super::pipeline::Record>,
}

impl HeldLayoutStyle {
    /// Pins `record`, which stays pinned until the row unpins it.
    pub(crate) fn pin(engine: &mut StyleEngine, record: u64) -> Self {
        let derived = DerivedStyleRecord::pin(engine, record);
        Self::adopt(engine, derived)
    }

    /// Holds `derived`, taking over its pin.
    pub(crate) fn adopt(engine: &StyleEngine, derived: DerivedStyleRecord) -> Self {
        let held = engine
            .host_record(derived.record)
            .expect("a layout style record is live")
            .clone();
        Self { derived, held }
    }

    pub(crate) fn record(&self) -> u64 {
        self.derived.record
    }

    pub(crate) fn style(&self) -> crate::layout::node_data::LayoutStyleRef {
        self.derived.payloads
    }

    pub(crate) fn view(&self) -> crate::css::computed_value_views::ComputedValuesView<'_> {
        crate::css::computed_value_views::ComputedValuesView::of_record_groups(
            crate::css::computed_value_views::StyleRecordGroups::of(&self.held.payloads),
        )
    }
}

/// The inner display type of the anonymous fieldset content box of a fieldset whose display is `fieldset_display`.
// https://html.spec.whatwg.org/multipage/rendering.html#anonymous-fieldset-content-box
// If the computed value of 'display' on the fieldset element is 'grid' or 'inline-grid', then set the used value to
// 'grid'. If the computed value of 'display' on the fieldset element is 'flex' or 'inline-flex', then set the used
// value to 'flex'. Otherwise, set the used value to 'flow-root'.
pub(crate) fn fieldset_content_display_inside(fieldset_display: FfiDisplay) -> u8 {
    if fieldset_display.is_grid_lanes_inside() {
        display_inside::GRID_LANES
    } else if fieldset_display.is_grid_inside() {
        display_inside::GRID
    } else if fieldset_display.is_flex_inside() && !fieldset_display.is_webkit_box_inside() {
        display_inside::FLEX
    } else {
        display_inside::FLOW_ROOT
    }
}

trait LayoutStyleGroup: Clone + PartialEq {
    const INDEX: usize;
}

macro_rules! groups {
    ($($ty:ty => $index:ident),+ $(,)?) => {
        $(impl LayoutStyleGroup for $ty { const INDEX: usize = group_index::$index; })+
    };
}

groups! {
    BoxValues => BOX,
    AlignmentValues => ALIGNMENT,
    SurroundValues => SURROUND,
    SizingValues => SIZING,
    GridValues => GRID,
    MiscLayoutValues => MISC_LAYOUT,
    MiscInteractionValues => MISC_INTERACTION,
    EffectsValues => EFFECTS,
    AnchorValues => ANCHOR,
    BorderValues => BORDER,
    InheritedTextValues => INHERITED_TEXT,
    TransformValues => TRANSFORM,
    FontValues => FONT,
}

/// A style for layout's own use, which no record holds: a base style's groups, with those an edit
/// wrote replaced by copies. It is never interned or installed.
#[cfg(test)]
pub(crate) struct LayoutScratchStyle(crate::css::computed_values::StyleGroups);

#[cfg(test)]
impl LayoutScratchStyle {
    /// `base`, with the groups `edit` writes replaced, the rest shared.
    pub(crate) fn over(
        base: crate::css::computed_value_views::ComputedValuesView<'_>,
        edit: impl FnOnce(&mut ScratchGroups),
    ) -> Self {
        let mut groups = ScratchGroups {
            groups: base.record_groups().0.clone(),
            written: [false; group_index::COUNT],
        };
        edit(&mut groups);
        Self(groups.groups)
    }

    /// The default groups, with the groups `edit` writes replaced.
    pub(crate) fn over_defaults(edit: impl FnOnce(&mut ScratchGroups)) -> Self {
        let defaults = crate::css::computed_values::DefaultGroups::default();
        Self::over(
            crate::css::computed_value_views::ComputedValuesView::of(defaults.groups()),
            edit,
        )
    }

    /// The style, for a row to read while this stays in place.
    pub(crate) fn style(&self) -> crate::layout::node_data::LayoutStyleRef {
        crate::layout::node_data::LayoutStyleRef::of_groups(&self.0)
    }
}

/// The groups of a [`LayoutScratchStyle`] being written: each group is copied the first time it is
/// written, and the copy is the scratch style's own.
#[cfg(test)]
pub(crate) struct ScratchGroups {
    groups: crate::css::computed_values::StyleGroups,
    written: [bool; group_index::COUNT],
}

#[cfg(test)]
impl ScratchGroups {
    fn group_mut<T: LayoutStyleGroup>(&mut self) -> &mut T {
        if !self.written[T::INDEX] {
            // SAFETY: The private trait pairs each type with its registered group index.
            unsafe { self.groups.write_group::<T>(T::INDEX, |_| {}) };
            self.written[T::INDEX] = true;
        }
        // SAFETY: The group is a copy only these groups hold, written through `&mut self` alone, and
        //         the private trait pairs each type with its registered group index.
        unsafe { &mut *self.groups[T::INDEX].as_ptr().cast_mut().cast::<T>() }
    }

    pub(crate) fn box_mut(&mut self) -> &mut BoxValues {
        self.group_mut()
    }

    pub(crate) fn sizing_mut(&mut self) -> &mut SizingValues {
        self.group_mut()
    }

    pub(crate) fn surround_mut(&mut self) -> &mut SurroundValues {
        self.group_mut()
    }

    pub(crate) fn alignment_mut(&mut self) -> &mut AlignmentValues {
        self.group_mut()
    }

    pub(crate) fn border_mut(&mut self) -> &mut BorderValues {
        self.group_mut()
    }

    pub(crate) fn anchor_mut(&mut self) -> &mut AnchorValues {
        self.group_mut()
    }

    pub(crate) fn set_position(&mut self, position: u8) {
        let reset = self
            .groups
            .reset_bits()
            .with(crate::css::computed_values::StyleBitField::Position, position);
        self.groups.set_reset_bits(reset);
    }

    pub(crate) fn set_white_space_collapse(&mut self, collapse: u8) {
        let mut values = self.groups.inherited_values();
        values.bits = values
            .bits
            .with(crate::css::computed_values::StyleBitField::WhiteSpaceCollapse, collapse);
        self.groups.set_inherited_values(values);
    }

    pub(crate) fn set_writing_mode(&mut self, writing_mode: u8) {
        let mut values = self.groups.inherited_values();
        values.bits = values
            .bits
            .with(crate::css::computed_values::StyleBitField::WritingMode, writing_mode);
        self.groups.set_inherited_values(values);
    }

    pub(crate) fn set_overflow(&mut self, x: u8, y: u8) {
        use crate::css::computed_values::StyleBitField;
        let reset = self
            .groups
            .reset_bits()
            .with(StyleBitField::OverflowX, x)
            .with(StyleBitField::OverflowY, y);
        self.groups.set_reset_bits(reset);
    }
}

pub(crate) struct LayoutStyle {
    payloads: crate::css::computed_values::StyleGroups,
    /// The record whose longhands the style carries, which is read only once the style is interned.
    longhand_source: Option<u64>,
    changed: bool,
}

impl LayoutStyle {
    pub(crate) fn from_record(engine: &super::RetainedState, record: u64) -> Self {
        let view = engine
            .style_record_view(record)
            .expect("layout style record must be live");
        Self {
            payloads: view.payloads.clone(),
            longhand_source: Some(record),
            changed: false,
        }
    }

    fn inherited(engine: &StyleEngine, parent: u64) -> Self {
        let parent = engine
            .style_record_payloads(parent)
            .expect("anonymous box parent style must be live");
        let mut payloads = engine.default_groups().groups().clone();
        for index in
            crate::css::computed_values::StyleGroupIndex::all().take(super::computed::ENGINE_INHERITED_GROUP_COUNT)
        {
            payloads.share_group(parent, index);
        }
        payloads.set_inherited_values(parent.inherited_values());
        Self {
            payloads,
            longhand_source: None,
            changed: false,
        }
    }

    pub(crate) fn inherit_from(&mut self, engine: &StyleEngine, parent: u64) {
        let parent = engine
            .style_record_payloads(parent)
            .expect("anonymous box parent style must be live");
        for index in
            crate::css::computed_values::StyleGroupIndex::all().take(super::computed::ENGINE_INHERITED_GROUP_COUNT)
        {
            self.payloads.share_group(parent, index);
        }
        self.payloads.set_inherited_values(parent.inherited_values());
    }

    fn group<T: LayoutStyleGroup>(&self) -> &T {
        // SAFETY: The private trait pairs each type with its registered group index.
        unsafe { &*self.payloads[T::INDEX].as_ptr().cast::<T>() }
    }

    fn edit<T: LayoutStyleGroup>(&mut self, update: impl FnOnce(&mut T)) {
        let mut value = self.group::<T>().clone();
        update(&mut value);
        if value == *self.group::<T>() {
            return;
        }
        self.changed = true;
        // SAFETY: The private trait pairs each type with its registered group index.
        unsafe { self.payloads.write_group::<T>(T::INDEX, |payload| *payload = value) };
    }

    // https://drafts.csswg.org/css-writing-modes-4/#text-combine-layout
    // "When combining text as for text-combine-upright: all, the glyphs of the combined text are bidi-isolated and
    //  composed horizontally (ignoring letter-spacing and any forced line breaks, but using the specified font
    //  settings), similar to the contents of an inline-block box with a horizontal writing mode and a line-height of
    //  1em. [...] The effective size of the composition is assumed to be 1em square [...] The UA should center the
    //  glyphs horizontally and vertically within the measured 1em square."
    // NB: Line layout compresses the text to 1em, see LineBoxData::compress_to_inline_size().
    fn make_text_combine(&mut self) {
        use crate::css::computed_values::StyleBitField;
        use crate::css::css_enums::{
            text_align, text_align_last, text_wrap_mode, white_space_collapse, word_break, writing_mode,
        };
        self.set_display(FfiDisplay::inline_block());
        let mut values = self.payloads.inherited_values();
        // NB: Forced line breaks are ignored, so preserved segment breaks become spaces.
        let collapse = match values.bits.get(StyleBitField::WhiteSpaceCollapse) {
            white_space_collapse::PRESERVE | white_space_collapse::BREAK_SPACES => {
                white_space_collapse::PRESERVE_SPACES
            }
            white_space_collapse::PRESERVE_BREAKS => white_space_collapse::COLLAPSE,
            collapse => collapse,
        };
        values.bits = values
            .bits
            .with(StyleBitField::WritingMode, writing_mode::HORIZONTAL_TB)
            .with(StyleBitField::TextAlign, text_align::CENTER)
            .with(StyleBitField::TextAlignLast, text_align_last::AUTO)
            .with(StyleBitField::TextWrapMode, text_wrap_mode::NOWRAP)
            .with(StyleBitField::WhiteSpaceCollapse, collapse)
            .with(StyleBitField::WordBreak, word_break::KEEP_ALL);
        if values != self.payloads.inherited_values() {
            self.changed = true;
            self.payloads.set_inherited_values(values);
        }
        let em = self.group::<FontValues>().font_size;
        self.edit::<FontValues>(|values| {
            values.line_height = ComputedStyleValueHandle::length(em.to_double());
            values.resolved_line_height_used = em;
        });
        self.edit::<InheritedTextValues>(|values| {
            values.letter_spacing = crate::css::css_pixels::CssPixels::default();
            values.letter_spacing_style_value = ComputedStyleValueHandle::keyword(css_enums::keyword::NORMAL);
            values.word_spacing = crate::css::css_pixels::CssPixels::default();
            values.word_spacing_style_value = ComputedStyleValueHandle::keyword(css_enums::keyword::NORMAL);
            values.text_indent = ComputedTextIndent {
                length_percentage: ComputedStyleValueHandle::length(0.0),
                each_line: false,
                hanging: false,
            };
        });
        self.edit::<SizingValues>(|values| {
            values.width = ComputedSize::new(
                ComputedSizeKind::Length,
                ComputedStyleValueHandle::length(em.to_double()),
            );
            values.height = ComputedSize::new(
                ComputedSizeKind::Length,
                ComputedStyleValueHandle::length(em.to_double()),
            );
        });
    }

    /// Draws text in its color at half its alpha, i.e. `color-mix(in srgb, currentColor 50%, transparent)`, which
    /// reads as a suggestion in light and dark color schemes alike.
    fn fade_text_color(&mut self) {
        let fade = |color: u32| (color >> 24).div_ceil(2) << 24 | (color & 0x00ff_ffff);
        let index = group_index::INHERITED_TEXT;
        // SAFETY: The group is the inherited text group.
        unsafe {
            self.payloads.write_group::<InheritedTextValues>(index, |values| {
                values.color = fade(values.color);
                values.webkit_text_fill_color = fade(values.webkit_text_fill_color);
                values.webkit_text_stroke_color.rgba = fade(values.webkit_text_stroke_color.rgba);
            });
        };
        self.changed = true;
    }

    pub(crate) fn is_unchanged(&self) -> bool {
        !self.changed
    }

    /// The group payloads of this style, for a row's style reads to see in place of its record's, as a record's
    /// payloads are named. They address the style where it is, so the caller keeps it in place while reads see them.
    pub(crate) fn payloads_for_style_reads(&self) -> crate::layout::node_data::LayoutStyleRef {
        crate::layout::node_data::LayoutStyleRef::of_groups(&self.payloads)
    }

    /// Builds the payloads of `groups` again from `table`, a longhand table holding the style's computed values with
    /// some of them replaced.
    /// The values `animated_overlay` samples over the table win over it where they do over the style's own table.
    pub(crate) fn replace_groups_from_values(
        &mut self,
        values: &crate::css::computed_values::GroupValues<'_>,
        groups: &[usize],
        defaults: &crate::css::computed_values::DefaultGroups,
    ) {
        let source = crate::css::table_group_builder::LonghandSource::Values { values, reads: None };
        for &group in groups {
            let current = self.payloads[group].as_ptr();
            // SAFETY: The style holds a reference to its payload of every group.
            let parent = unsafe { crate::css::computed_values::GroupPayloadRef::new(group, current) };
            let payload = crate::css::table_group_builder::rebuild_group_from_source(
                &source,
                group,
                crate::css::computed_values::GroupShares::new(defaults, group, parent),
                0,
                0,
                None,
            )
            .expect("a group of the accepted @position-try properties builds from its values");
            // SAFETY: The rebuild hands over a reference to a payload of the group.
            let payload = unsafe { crate::css::computed_values::HeldGroup::adopt(group, payload) };
            if payload.as_ptr() == current {
                continue;
            }
            self.changed = true;
            drop(self.payloads.replace(payload));
        }
    }

    pub(crate) fn position_area(&self) -> Vec<u8> {
        self.group::<AnchorValues>().position_area.as_slice().to_vec()
    }

    pub(crate) fn set_position_area(&mut self, codes: Vec<u8>) {
        self.edit::<AnchorValues>(|values| values.position_area = RetainedPositionAreaList::from_vec(codes));
    }

    pub(crate) fn set_display(&mut self, display: FfiDisplay) {
        self.edit::<BoxValues>(|values| values.display = display);
    }

    pub(crate) fn set_overflow(&mut self, x: u8, y: u8) {
        use crate::css::computed_values::StyleBitField;
        let reset = self
            .payloads
            .reset_bits()
            .with(StyleBitField::OverflowX, x)
            .with(StyleBitField::OverflowY, y);
        self.set_reset_bits(reset);
    }

    /// Puts `reset` in place of the style's reset bits.
    fn set_reset_bits(&mut self, reset: crate::css::computed_value_types::ResetBits) {
        if reset != self.payloads.reset_bits() {
            self.changed = true;
            self.payloads.set_reset_bits(reset);
        }
    }

    /// Takes what an element without a box, whose style is `element`, does to its text beyond what the text inherits:
    /// its text decoration, which propagates to the text, and its unicode-bidi, which affects the text without a box.
    fn copy_text_effects_of_boxless_element(&mut self, engine: &StyleEngine, element: u64) {
        use crate::css::computed_values::StyleBitField;
        let element = engine
            .style_record_payloads(element)
            .expect("the style of an element without a box must be live");
        self.payloads.share_group(
            element,
            crate::css::computed_values::StyleGroupIndex::new(group_index::TEXT_RESET),
        );
        let bidi = element.reset_bits().get(StyleBitField::UnicodeBidi);
        self.set_reset_bits(self.payloads.reset_bits().with(StyleBitField::UnicodeBidi, bidi));
        self.changed = true;
    }

    /// The style's reset bits, with the codes of `source`'s position, float and clear.
    fn with_position_float_clear_of(
        &self,
        source: crate::css::computed_value_types::ResetBits,
    ) -> crate::css::computed_value_types::ResetBits {
        use crate::css::computed_values::StyleBitField;
        [StyleBitField::Position, StyleBitField::Float, StyleBitField::Clear]
            .into_iter()
            .fold(self.payloads.reset_bits(), |bits, field| {
                bits.with(field, source.get(field))
            })
    }

    pub(crate) fn set_writing_mode_and_direction(&mut self, writing_mode: u8, direction: u8) {
        use crate::css::computed_values::StyleBitField;
        let mut values = self.payloads.inherited_values();
        values.bits = values
            .bits
            .with(StyleBitField::WritingMode, writing_mode)
            .with(StyleBitField::Direction, direction);
        if values != self.payloads.inherited_values() {
            self.changed = true;
            self.payloads.set_inherited_values(values);
        }
    }

    pub(crate) fn set_scrollbar_width(&mut self, width: u8) {
        self.edit::<MiscInteractionValues>(|values| values.scrollbar_width = width);
    }

    pub(crate) fn set_overscroll_behavior(&mut self, x: u8, y: u8) {
        self.edit::<MiscInteractionValues>(|values| {
            values.overscroll_behavior_x = x;
            values.overscroll_behavior_y = y;
        });
    }

    // CSS table wrappers carry positioning and margins, and act as the table's flex or grid item.
    // z-index and vertical-align also follow the wrapper for interoperable painting and
    // inline alignment; clip only applies on the wrapper that receives position.
    fn transfer_table_properties(&mut self, source: &Self) {
        let box_values = source.group::<BoxValues>();
        self.edit::<BoxValues>(|target| {
            target.display = FfiDisplay::outside_and_inside(
                if box_values.display.is_inline_outside() {
                    display_outside::INLINE
                } else {
                    display_outside::BLOCK
                },
                display_inside::FLOW_ROOT,
                false,
            );
            // NB: The wrapper is the box that gets positioned, so it keeps the display the table was given, which
            //     decides where an absolutely positioned table's static position is.
            target.display_before_box_type_transformation = box_values.display_before_box_type_transformation;
            target.has_z_index = box_values.has_z_index;
            target.z_index = box_values.z_index;
            target.vertical_align = box_values.vertical_align.clone();
            target.baseline_source = box_values.baseline_source;
            // NB: The wrapper contains the paint of the table in place of the table box, since the captions are
            //     children of the table box that lie outside it, and are clipped along with the table.
            target.paint_containment = box_values.paint_containment;
        });
        self.set_reset_bits(self.with_position_float_clear_of(source.payloads.reset_bits()));
        let misc_layout = source.group::<MiscLayoutValues>();
        self.edit::<MiscLayoutValues>(|target| {
            target.column_span = misc_layout.column_span;
            target.break_before = misc_layout.break_before;
            target.break_after = misc_layout.break_after;
            target.break_inside = misc_layout.break_inside;
            // NB: The clip of the paint containment the wrapper takes from the table extends as far as the table's.
            target.overflow_clip_margin = misc_layout.overflow_clip_margin.clone();
        });
        self.copy_table_properties(source);
    }

    pub(crate) fn copy_column_properties(&mut self, source: &Self) {
        let box_values = source.group::<BoxValues>();
        self.edit::<BoxValues>(|target| {
            target.column_count = box_values.column_count;
            target.column_count_has_value = box_values.column_count_has_value;
            target.column_width = box_values.column_width.clone();
        });
        let misc_layout = source.group::<MiscLayoutValues>();
        self.edit::<MiscLayoutValues>(|target| {
            target.column_fill = misc_layout.column_fill;
            target.column_rule_style = misc_layout.column_rule_style;
            target.column_rule_width = misc_layout.column_rule_width;
            target.column_rule_color = misc_layout.column_rule_color;
            target.column_rules = misc_layout.column_rules.clone();
            target.row_rules = misc_layout.row_rules.clone();
            target.rule_overlap = misc_layout.rule_overlap;
        });
        let alignment = source.group::<AlignmentValues>();
        self.edit::<AlignmentValues>(|target| target.column_gap = alignment.column_gap.clone());
    }

    fn copy_table_properties(&mut self, source: &Self) {
        let surround = source.group::<SurroundValues>();
        self.edit::<SurroundValues>(|target| {
            target.inset = surround.inset.clone();
            target.position_anchor = surround.position_anchor.clone();
            target.margin = surround.margin.clone();
        });
        self.edit::<AnchorValues>(|target| {
            let source = source.group::<AnchorValues>();
            target.position_anchor_type = source.position_anchor_type;
            target.position_anchor_name = source.position_anchor_name.clone();
        });
        let alignment = source.group::<AlignmentValues>();
        self.edit::<AlignmentValues>(|target| {
            target.align_self = alignment.align_self;
            target.justify_self = alignment.justify_self;
            target.align_self_overflow = alignment.align_self_overflow;
            target.justify_self_overflow = alignment.justify_self_overflow;
            target.align_self_is_last_baseline = alignment.align_self_is_last_baseline;
            target.justify_self_is_last_baseline = alignment.justify_self_is_last_baseline;
            target.order = alignment.order;
            // https://drafts.csswg.org/css-flexbox-1/#flex-items
            // "In the case of flex items with display: table, the table wrapper box becomes the flex item"
            // NB: The flex longhands follow the wrapper, which the flex container sizes as the flex item.
            target.flex_basis = alignment.flex_basis.clone();
            target.flex_grow = alignment.flex_grow;
            target.flex_shrink = alignment.flex_shrink;
        });
        self.edit::<GridValues>(|target| {
            crate::css::computed_values::copy_grid_placements(source.group::<GridValues>(), target);
        });
        // INTEROP: Like other engines, transform the table wrapper box, so the captions move with the table and
        //          the transform origin is relative to the wrapper.
        // NB: The perspective stays with the table box, whose rows it applies to, and so does transform-style: the
        //     wrapper takes it as well, so that a 3D rendering context carries through both boxes into the rows.
        let transform = source.group::<TransformValues>();
        self.edit::<TransformValues>(|target| {
            let own = target.clone();
            *target = transform.clone();
            target.has_perspective = own.has_perspective;
            target.perspective_px = own.perspective_px;
            target.perspective_origin_x = own.perspective_origin_x;
            target.perspective_origin_y = own.perspective_origin_y;
        });
        self.edit::<EffectsValues>(|target| {
            let source = source.group::<EffectsValues>();
            target.clip_is_rect = source.clip_is_rect;
            if source.clip_is_rect {
                target.clip_edges = source.clip_edges;
            }
        });
    }

    pub(crate) fn reset_table_properties(&mut self, defaults: &crate::css::computed_values::DefaultGroups) {
        let defaults = Self {
            payloads: defaults.groups().clone(),
            longhand_source: None,
            changed: false,
        };
        self.set_reset_bits(self.with_position_float_clear_of(crate::css::computed_value_types::ResetBits::INITIAL));
        let initial = defaults.group::<BoxValues>();
        self.edit::<BoxValues>(|target| {
            target.has_z_index = initial.has_z_index;
            target.z_index = initial.z_index;
            target.vertical_align = initial.vertical_align.clone();
            target.baseline_source = initial.baseline_source;
            target.paint_containment = initial.paint_containment;
        });
        let transform_style = self.group::<TransformValues>().transform_style;
        self.copy_table_properties(&defaults);
        self.edit::<TransformValues>(|target| target.transform_style = transform_style);
    }

    pub(crate) fn anonymous(
        engine: &StyleEngine,
        parent: u64,
        kind: AnonymousStyleKind,
        overrides: AnonymousStyleOverrides,
    ) -> Self {
        let mut style = Self::inherited(engine, parent);
        // NB: These can stand in for an element without a box, whose restyle finds what to repaint by comparing the
        //     longhands of their old and new records.
        if matches!(
            kind,
            AnonymousStyleKind::InlineStyleWrapper | AnonymousStyleKind::TextCombine
        ) {
            style.longhand_source = Some(parent);
        }
        let block_flow = FfiDisplay::outside_and_inside(display_outside::BLOCK, display_inside::FLOW, false);
        match kind {
            AnonymousStyleKind::Wrapper | AnonymousStyleKind::ButtonContentBox => style.set_display(block_flow),
            AnonymousStyleKind::TableRow => style.set_display(FfiDisplay::internal(display_internal::TABLE_ROW)),
            AnonymousStyleKind::TableCell | AnonymousStyleKind::MissingTableCell => {
                style.set_display(FfiDisplay::internal(display_internal::TABLE_CELL));
            }
            AnonymousStyleKind::Table => style.set_display(FfiDisplay::outside_and_inside(
                display_outside::BLOCK,
                display_inside::TABLE,
                false,
            )),
            AnonymousStyleKind::InlineTable => style.set_display(FfiDisplay::outside_and_inside(
                display_outside::INLINE,
                display_inside::TABLE,
                false,
            )),
            AnonymousStyleKind::TableWrapper => style.transfer_table_properties(&Self::from_record(engine, parent)),
            AnonymousStyleKind::ButtonFlexWrapper => {
                style.set_display(FfiDisplay::outside_and_inside(
                    display_outside::BLOCK,
                    display_inside::FLEX,
                    false,
                ));
                style.edit::<AlignmentValues>(|values| {
                    values.justify_content = justify_content::CENTER;
                    values.flex_direction = flex_direction::COLUMN;
                });
                style.edit::<SizingValues>(|values| {
                    values.height = ComputedSize::new(
                        ComputedSizeKind::Percentage,
                        ComputedStyleValueHandle::percentage(100.0),
                    );
                });
            }
            AnonymousStyleKind::FieldsetContentWrapper => {
                let source = Self::from_record(engine, parent);
                let content_display_inside = fieldset_content_display_inside(source.group::<BoxValues>().display);
                style.set_display(FfiDisplay::outside_and_inside(
                    display_outside::BLOCK,
                    content_display_inside,
                    false,
                ));
                style.edit::<AlignmentValues>(|target| {
                    crate::css::computed_values::copy_fieldset_content_alignment(
                        source.group::<AlignmentValues>(),
                        target,
                    );
                });
                if source.group::<BoxValues>().display.is_grid_inside() {
                    style.edit::<GridValues>(|target| {
                        crate::css::computed_values::copy_fieldset_content_grid_template(
                            source.group::<GridValues>(),
                            target,
                        );
                    });
                    style.edit::<BoxValues>(|target| {
                        let source = source.group::<BoxValues>();
                        target.grid_auto_flow_row = source.grid_auto_flow_row;
                        target.grid_auto_flow_dense = source.grid_auto_flow_dense;
                    });
                }
                style.set_overflow(overrides.overflow_x, overrides.overflow_y);
                style.edit::<MiscInteractionValues>(|target| {
                    let source = source.group::<MiscInteractionValues>();
                    target.overscroll_behavior_x = source.overscroll_behavior_x;
                    target.overscroll_behavior_y = source.overscroll_behavior_y;
                    target.scrollbar_width = source.scrollbar_width;
                    target.scroll_snap_axis = source.scroll_snap_axis;
                    target.scroll_snap_strictness = source.scroll_snap_strictness;
                    target.scroll_padding = source.scroll_padding.clone();
                });
            }
            AnonymousStyleKind::InlineStyleWrapper => {
                style.set_display(FfiDisplay::outside_and_inside(
                    display_outside::INLINE,
                    display_inside::FLOW,
                    false,
                ));
                style.copy_text_effects_of_boxless_element(engine, parent);
            }
            AnonymousStyleKind::WritingSuggestion | AnonymousStyleKind::GeneratedImage => {
                style.set_display(FfiDisplay::outside_and_inside(
                    display_outside::INLINE,
                    display_inside::FLOW,
                    false,
                ));
            }
            AnonymousStyleKind::TextCombine => {
                style.make_text_combine();
                // NB: The box of an element paints its decorations across the compositions in it. An element without
                //     one has nothing else to paint them.
                if Self::from_record(engine, parent)
                    .group::<BoxValues>()
                    .display
                    .is_contents()
                {
                    style.copy_text_effects_of_boxless_element(engine, parent);
                }
            }
        }
        if kind == AnonymousStyleKind::WritingSuggestion {
            style.fade_text_color();
        }
        if kind == AnonymousStyleKind::MissingTableCell {
            style.edit::<BoxValues>(|values| {
                values.vertical_align = ComputedVerticalAlign {
                    is_keyword: true,
                    keyword: vertical_align::MIDDLE,
                    value: ComputedStyleValueHandle::empty(),
                }
            });
        }
        if overrides.columns_from_parent {
            style.copy_column_properties(&Self::from_record(engine, parent));
        }
        if kind == AnonymousStyleKind::ButtonContentBox {
            style.edit::<SizingValues>(|values| {
                values.min_height = ComputedSize::new(ComputedSizeKind::Length, ComputedStyleValueHandle::length(0.0));
            });
        }
        style
    }

    pub(crate) fn intern(self, engine: &mut StyleEngine) -> DerivedStyleRecord {
        // A layout style holds the longhands of the record it was made from, or the initial ones
        // where it only inherits its parent's groups.
        let record = match self.longhand_source {
            Some(source) => engine
                .install_record_derived_from(
                    super::computed::FinalStyleRecordID::from_raw(source).expect("a layout style's source is a record"),
                    &self.payloads,
                )
                .expect("a layout style's source record is one the engine installed"),
            None => engine.install_initial_derived_record(&self.payloads, 0),
        };
        DerivedStyleRecord::pin(engine, record.raw())
    }
}

impl StyleEngine {
    /// Has the installation of a style update's rows in the boxes of their elements remember the record each
    /// anonymous box it styles again derives, until [`Self::end_reinheriting_for_install`]: the anonymous boxes under
    /// elements styled alike derive the same record, which is then found rather than built and interned again.
    pub(crate) fn begin_reinheriting_for_install(&mut self) {
        debug_assert!(self.host.reinherited_records.is_none());
        self.host.reinherited_records = Some(Default::default());
    }

    /// Ends what [`Self::begin_reinheriting_for_install`] began, letting go of the records it remembered.
    pub(crate) fn end_reinheriting_for_install(&mut self) {
        for (_, record) in self.host.reinherited_records.take().unwrap_or_default() {
            self.unpin_layout_style_record(record);
        }
    }

    /// The record an anonymous box holding `record` derives from `parent`, its parent's, taking the column properties
    /// of `column_source` where it has one, pinned for the box.
    pub(crate) fn reinherited_anonymous_style_record(
        &mut self,
        record: u64,
        parent: u64,
        column_source: Option<u64>,
    ) -> DerivedStyleRecord {
        let key = Reinheritance {
            record,
            parent,
            column_source,
        };
        if let Some(&derived) = self
            .host
            .reinherited_records
            .as_ref()
            .and_then(|records| records.get(&key))
        {
            return DerivedStyleRecord::pin(self, derived);
        }
        let mut style = LayoutStyle::from_record(self, record);
        style.inherit_from(self, parent);
        if let Some(column_source) = column_source {
            style.copy_column_properties(&LayoutStyle::from_record(self, column_source));
        }
        let derived = style.intern(self);
        // NB: What is remembered stays pinned until the installation ends, as a box that took it may let go of it.
        if let Some(records) = self.host.reinherited_records.as_mut() {
            records.insert(key, derived.record);
            self.pin_layout_style_record(derived.record);
        }
        derived
    }

    pub(crate) fn pin_layout_style_record(&mut self, record: u64) {
        self.pin_style_record(record);
    }

    /// Pins `record` `times` times, as many calls of [`Self::pin_layout_style_record`] would.
    pub(crate) fn pin_layout_style_record_times(&mut self, record: u64, times: u32) {
        self.pin_style_record_times(record, times);
    }

    pub(crate) fn unpin_layout_style_record(&mut self, record: u64) {
        self.unpin_style_record(record);
    }
}
