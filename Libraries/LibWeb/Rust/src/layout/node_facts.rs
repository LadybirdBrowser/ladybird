/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::formatting_context::{PixelFraction, ReplacedIntrinsicSize};
use super::*;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::{NaturalSize, ReplacedContentInput};
use crate::dom::cssom_view::{document_element, forced_read, layout_node};
use crate::dom::entry_node::EntryNode;
use crate::painting::paint_read::{GeometryRead as _, PaintRead, PaintRow as _};

#[inline]
pub(crate) fn node_may_have_replaced_content_facts(data: &NodeData) -> bool {
    kind_is_replaced_box(data.kind.get())
        || matches!(
            data.kind.get(),
            NodeKind::RangeInputBox | NodeKind::SVGImageBox | NodeKind::TextAreaBox | NodeKind::TextInputBox
        )
        || has_flag(data, NodeFlag::IsHtmlInputElement)
}

// Size containment gives any box an auto content box size of zero, so
// size-contained boxes join the replaced kinds in publishing real facts.
// C++ enrollment and the Rust sync assertion both evaluate this predicate.
pub(crate) fn node_may_have_replaced_content_facts_including_size_containment(data: &NodeData) -> bool {
    if node_may_have_replaced_content_facts(data) {
        return true;
    }
    if !kind_is_box(data.kind.get()) {
        return false;
    }
    let Some(style) = node_style_view(data) else {
        return false;
    };
    // NB: Whether an element with content-visibility: auto skips its contents, which gives it size containment, changes
    //     without its style.
    style.has_size_containment()
        || style.is_size_container()
        || style.content_visibility() == crate::css::css_enums::content_visibility::AUTO
}

// https://drafts.csswg.org/css-contain-2/#containment-size
fn has_size_containment(data: &NodeData, style: ComputedValuesView<'_>) -> bool {
    // Giving an element size containment has no effect if its inner display type is 'table', or if its principal box
    // is an internal table box.
    let display = style.display();
    if display.is_table_inside() || display.is_internal_table() {
        return false;
    }
    // https://drafts.csswg.org/css-contain-2/#skips-its-contents
    // When an element skips its contents, the user agent must change the used value of the contain property so as to
    // turn on [...] size containment.
    style.has_size_containment() || style.is_size_container() || data.skips_contents()
}

// https://drafts.csswg.org/css-contain-2/#containment-inline-size
// Giving an element inline-size containment applies size containment to the inline-axis sizing of its principal box.
fn style_has_inline_size_containment(style: ComputedValuesView<'_>) -> bool {
    let display = style.display();
    if display.is_table_inside() || display.is_internal_table() {
        return false;
    }
    style.has_inline_size_containment() || style.is_inline_size_container()
}

// NB: Like size containment in that axis, a replaced element takes its explicit intrinsic inner inline size, or zero,
//     as its natural inline size, and has no natural aspect ratio. A form control keeps its default size without one.
fn apply_inline_size_containment(facts: &mut ReplacedContentFacts, style: ComputedValuesView<'_>) {
    let is_horizontal = style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB;
    let (has_length, length) = if is_horizontal {
        (
            style.contain_intrinsic_width_has_length(),
            style.contain_intrinsic_width_px(),
        )
    } else {
        (
            style.contain_intrinsic_height_has_length(),
            style.contain_intrinsic_height_px(),
        )
    };
    if facts.has_default_size_under_containment && !has_length {
        return;
    }
    let inline_size = if has_length {
        CssPixels::nearest_value_for(length)
    } else {
        CssPixels::default()
    };
    if is_horizontal {
        facts.auto_content_size.width = Some(inline_size);
    } else {
        facts.auto_content_size.height = Some(inline_size);
    }
    // NB: The natural aspect ratio must not restore an inline size from the block size.
    facts.auto_content_size.aspect_ratio = None;
}

/// The replaced content facts of an enrolled node, from its kind, its computed style and what its
/// element published as the input of its replaced content.
pub(crate) fn derived_replaced_content_facts(data: &NodeData, input: ReplacedContentInput) -> ReplacedContentFacts {
    if data.kind.get() == NodeKind::SVGImageBox {
        return svg_image_facts(input);
    }
    node_style_view(data).map_or_else(Default::default, |style| {
        replaced_content_facts(data.kind.get(), ReplacedContentStyle::of(data, style, input), input)
    })
}

/// What a replaced box's facts read of its computed style.
#[derive(Clone, Copy)]
struct ReplacedContentStyle {
    /// The explicit intrinsic inner size of a size-contained box, in each axis that has one.
    size_contained: Option<(Option<CssPixels>, Option<CssPixels>)>,
    /// The `ch` unit.
    zero_advance: CssPixels,
    average_advance: CssPixels,
    maximum_advance: CssPixels,
    line_height: CssPixels,
    is_horizontal: bool,
    appearance_is_none: bool,
    field_sizing_is_content: bool,
    zoom: f32,
}

impl ReplacedContentStyle {
    fn of(data: &NodeData, style: ComputedValuesView<'_>, input: ReplacedContentInput) -> Self {
        // https://drafts.csswg.org/css-contain-2/#containment-size
        // Replaced elements must be treated as having a natural width and height of 0 and no natural aspect ratio.
        // https://drafts.csswg.org/css-sizing-4/#intrinsic-size-override
        // If an element has an explicit intrinsic inner size in an axis, [...] the size of the contents in that axis
        // are instead treated as being the explicit intrinsic inner size.
        let explicit_size =
            |has_length: bool, length_px: f64| has_length.then(|| CssPixels::nearest_value_for(length_px));
        let (average_advance, maximum_advance) = match input {
            ReplacedContentInput::Input {
                is_text_entry: true, ..
            } => style.font().first_available_font().map_or((0.0, 0.0), |font| {
                let metrics = &font.facts().metrics;
                (metrics.average_character_advance, metrics.maximum_character_advance)
            }),
            _ => (0.0, 0.0),
        };
        Self {
            size_contained: has_size_containment(data, style).then(|| {
                (
                    explicit_size(
                        style.contain_intrinsic_width_has_length(),
                        style.contain_intrinsic_width_px(),
                    ),
                    explicit_size(
                        style.contain_intrinsic_height_has_length(),
                        style.contain_intrinsic_height_px(),
                    ),
                )
            }),
            zero_advance: CssPixels::nearest_value_for_f32(style.font_zero_advance()),
            average_advance: CssPixels::nearest_value_for_f32(average_advance),
            maximum_advance: CssPixels::nearest_value_for_f32(maximum_advance),
            line_height: style.line_height(),
            is_horizontal: style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB,
            appearance_is_none: style.appearance() == crate::css::css_enums::appearance::NONE,
            field_sizing_is_content: style_sizes_field_to_content(style),
            zoom: style.effective_zoom(),
        }
    }

    // AD-HOC: A slider has no in-flow content to size itself from, so it gets a default content-box size of 129px by
    //         16px in its writing mode, which zoom scales.
    fn slider_size(self) -> (CssPixels, CssPixels) {
        let zoomed = |length: i64| CssPixels::from_integer(length).scaled(f64::from(self.zoom));
        self.in_writing_mode(zoomed(129), zoomed(16))
    }

    /// `count` characters, the `ch` unit.
    fn characters(self, count: u32) -> CssPixels {
        CssPixels::nearest_value_for(f64::from(count) * self.zero_advance.to_double())
    }

    /// An inline size and a block size as a width and a height.
    fn in_writing_mode(self, inline_size: CssPixels, block_size: CssPixels) -> (CssPixels, CssPixels) {
        if self.is_horizontal {
            (inline_size, block_size)
        } else {
            (block_size, inline_size)
        }
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-text-entry-widget
    fn text_control_default_preferred_size(self, size: u32) -> (CssPixels, CssPixels) {
        // INTEROP: Match Firefox's allowance for wide glyphs. Cap it so an unusually wide glyph
        // (for example, a ligature) cannot make a proportional-font input excessively wide.
        let average = self
            .average_advance
            .round()
            .min(self.maximum_advance)
            .max(self.zero_advance);
        let allowance = if self.maximum_advance - average > CssPixels::from_integer(1) {
            (self.maximum_advance.min(average * 2) - CssPixels::from_integer(4))
                .max(CssPixels::default())
                .round()
        } else {
            CssPixels::default()
        };
        let inline_size = CssPixels::nearest_value_for(f64::from(size) * average.to_double() + allowance.to_double());
        // FIXME: HTML does not yet detail the primitive appearance of text inputs. Use one line for the default
        //        preferred block size, matching the native appearance described by HTML and the behavior of other
        //        engines.
        self.in_writing_mode(inline_size, self.line_height)
    }
}

// An SVG <image> runs the default sizing algorithm over its own geometry, so it takes the natural size exactly as its
// image reports it, absent rather than zero while nothing has decoded, together with the default object size that
// applies once something has. Size containment does not apply to it.
fn svg_image_facts(input: ReplacedContentInput) -> ReplacedContentFacts {
    let (ReplacedContentInput::NaturalSize(natural_size) | ReplacedContentInput::DecodedSvgImage(natural_size)) = input
    else {
        panic!("an SVG image publishes its natural size as it arrives");
    };
    ReplacedContentFacts {
        auto_content_size: ReplacedIntrinsicSize::natural(natural_size),
        svg_image_default_object_size: if matches!(input, ReplacedContentInput::DecodedSvgImage(_)) {
            CssPixelSize::new(CssPixels::from_integer(300), CssPixels::from_integer(150))
        } else {
            CssPixelSize::default()
        },
        ..ReplacedContentFacts::default()
    }
}

fn replaced_content_facts(
    kind: NodeKind,
    style: ReplacedContentStyle,
    input: ReplacedContentInput,
) -> ReplacedContentFacts {
    let mut facts = ReplacedContentFacts {
        auto_content_size: auto_content_size(kind, style, input),
        has_default_size_under_containment: has_default_size_under_containment(kind, style, input),
        ..ReplacedContentFacts::default()
    };
    if let ReplacedContentInput::Input {
        size,
        is_text_entry: true,
        include_number_stepper,
        ..
    } = input
    {
        facts.text_entry_content_is_ordinary_box = style.appearance_is_none || style.field_sizing_is_content;
        facts.include_number_stepper = include_number_stepper && !style.field_sizing_is_content;
        if style.appearance_is_none && !style.field_sizing_is_content {
            let (width, height) = style.text_control_default_preferred_size(size);
            facts.default_preferred_width = Some(width);
            facts.default_preferred_height = Some(height);
        }
    }
    if let ReplacedContentInput::Input {
        applies_middle_ellipsis,
        is_sized_by_its_fields,
        ..
    } = input
    {
        facts.applies_middle_ellipsis = applies_middle_ellipsis;
        facts.is_sized_by_its_fields = is_sized_by_its_fields;
    }
    if matches!(input, ReplacedContentInput::RangeInput) {
        facts.is_slider = true;
        // NB: A slider without its native appearance keeps the size of one.
        if style.appearance_is_none {
            let (width, height) = style.slider_size();
            facts.default_preferred_width = Some(width);
            facts.default_preferred_height = Some(height);
        }
    }
    facts
}

/// What layout reads of the content of a replaced box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReplacedContentFacts {
    pub(crate) auto_content_size: ReplacedIntrinsicSize,
    pub(crate) default_preferred_width: Option<CssPixels>,
    pub(crate) default_preferred_height: Option<CssPixels>,
    pub(crate) text_entry_content_is_ordinary_box: bool,
    pub(crate) include_number_stepper: bool,
    /// Whether the box is a slider's, with or without its native appearance.
    pub(crate) is_slider: bool,
    /// Whether a text-overflow ellipsis on the box's lines takes the place of text in the middle of the line rather
    /// than at its end, as it does for a file input with at most one selected file.
    pub(crate) applies_middle_ellipsis: bool,
    /// Whether the box is a date and time input's, which lays out as the block container it is to fit its fields.
    pub(crate) is_sized_by_its_fields: bool,
    /// Whether the box is a form control that keeps its default size under containment.
    pub(crate) has_default_size_under_containment: bool,
    /// The default object size of an SVG `<image>`, which applies once something has decoded. The SVG formatting
    /// context reads it as it is: it is no preferred size the sizing of an ordinary replaced box would take.
    pub(crate) svg_image_default_object_size: CssPixelSize,
}

impl ReplacedContentFacts {
    /// The facts with the axes swapped, as a frame whose horizontal axis is vertical sees them.
    fn transposed(self) -> Self {
        let size = self.auto_content_size;
        Self {
            auto_content_size: ReplacedIntrinsicSize {
                width: size.height,
                height: size.width,
                aspect_ratio: size
                    .aspect_ratio
                    .and_then(|ratio| aspect_ratio_of(ratio.denominator, ratio.numerator)),
            },
            default_preferred_width: self.default_preferred_height,
            default_preferred_height: self.default_preferred_width,
            ..self
        }
    }
}

/// The aspect ratio of `numerator` to `denominator`, unless the denominator is zero.
fn aspect_ratio_of(numerator: CssPixels, denominator: CssPixels) -> Option<PixelFraction> {
    (denominator != CssPixels::default()).then_some(PixelFraction { numerator, denominator })
}

impl ReplacedIntrinsicSize {
    fn of_size((width, height): (CssPixels, CssPixels)) -> Self {
        Self {
            width: Some(width),
            height: Some(height),
            aspect_ratio: None,
        }
    }

    fn for_marker(self, marker: ComputedValuesView<'_>) -> Self {
        use super::replaced_sizing::{Fraction, SizeWithAspectRatio, run_default_sizing_algorithm};
        let natural = if generated_content::marker_gradient(marker).is_some() {
            SizeWithAspectRatio::default()
        } else if self.width.is_some() && self.height.is_some() {
            return self;
        } else {
            SizeWithAspectRatio {
                width: self.width,
                height: self.height,
                aspect_ratio: self
                    .aspect_ratio
                    .map(|ratio| Fraction::of(ratio.numerator, ratio.denominator)),
            }
        };
        // https://drafts.csswg.org/css-lists-3/#image-markers
        // AD-HOC: CSS Lists specifies a 1em square. For compatibility, use half the marker font's ascent instead.
        let side = CssPixels::nearest_value_for_f32(marker.font_ascent() / 2.0);
        let concrete = run_default_sizing_algorithm(None, None, &natural, CssPixelSize::new(side, side));
        Self::of_size((concrete.width, concrete.height))
    }

    fn natural(natural_size: NaturalSize) -> Self {
        Self {
            width: natural_size.width.map(CssPixels::from_raw),
            height: natural_size.height.map(CssPixels::from_raw),
            aspect_ratio: natural_size.aspect_ratio.and_then(|(numerator, denominator)| {
                aspect_ratio_of(CssPixels::from_raw(numerator), CssPixels::from_raw(denominator))
            }),
        }
    }
}

fn auto_content_size(
    kind: NodeKind,
    style: ReplacedContentStyle,
    input: ReplacedContentInput,
) -> ReplacedIntrinsicSize {
    if let Some((explicit_width, explicit_height)) = style.size_contained {
        if !has_default_size_under_containment(kind, style, input) {
            return ReplacedIntrinsicSize::of_size((
                explicit_width.unwrap_or_default(),
                explicit_height.unwrap_or_default(),
            ));
        }
        // A form control's default size isn't the size of its contents, so containment leaves it in each axis that
        // has no explicit intrinsic inner size.
        let mut size = auto_content_size(
            kind,
            ReplacedContentStyle {
                size_contained: None,
                ..style
            },
            input,
        );
        if matches!(kind, NodeKind::CheckBox | NodeKind::RadioButton) {
            // Zoom scales a natural size later, but not that of a size-contained box.
            let zoomed = |length: Option<CssPixels>| length.map(|length| length.scaled(f64::from(style.zoom)));
            size.width = zoomed(size.width);
            size.height = zoomed(size.height);
        }
        // A slider's block size is that of its thumb, which is contents.
        if matches!(input, ReplacedContentInput::RangeInput) {
            if style.is_horizontal {
                size.height = Some(CssPixels::default());
            } else {
                size.width = Some(CssPixels::default());
            }
        }
        size.width = explicit_width.or(size.width);
        size.height = explicit_height.or(size.height);
        size.aspect_ratio = None;
        return size;
    }
    // https://drafts.csswg.org/css-forms-1/#valdef-field-sizing-content
    // The UA must determine the element's intrinsic size based on its content, and must ignore any default preferred
    // size defined by the host language for that element.
    if style.field_sizing_is_content && matches!(kind, NodeKind::TextAreaBox | NodeKind::TextInputBox) {
        return ReplacedIntrinsicSize::default();
    }
    match kind {
        NodeKind::CheckBox => {
            ReplacedIntrinsicSize::of_size((CssPixels::from_integer(13), CssPixels::from_integer(13)))
        }
        NodeKind::RadioButton => {
            ReplacedIntrinsicSize::of_size((CssPixels::from_integer(12), CssPixels::from_integer(12)))
        }
        NodeKind::RangeInputBox => ReplacedIntrinsicSize::of_size(style.slider_size()),
        NodeKind::TextAreaBox => {
            let ReplacedContentInput::TextArea { cols, rows } = input else {
                panic!("a textarea publishes its cols and rows as it arrives");
            };
            let block_size = CssPixels::nearest_value_for(f64::from(rows) * style.line_height.to_double());
            ReplacedIntrinsicSize::of_size(style.in_writing_mode(style.characters(cols), block_size))
        }
        NodeKind::CanvasBox => {
            let ReplacedContentInput::Canvas { width, height } = input else {
                panic!("a canvas publishes its width and height as it arrives");
            };
            let width = CssPixels::from_integer(i64::from(width));
            let height = CssPixels::from_integer(i64::from(height));
            ReplacedIntrinsicSize {
                width: Some(width),
                height: Some(height),
                aspect_ratio: aspect_ratio_of(width, height).filter(|_| width != CssPixels::default()),
            }
        }
        NodeKind::TextInputBox => {
            let ReplacedContentInput::Input {
                size,
                is_sized_by_its_fields,
                ..
            } = input
            else {
                panic!("an input publishes its size as it arrives");
            };
            if is_sized_by_its_fields {
                return ReplacedIntrinsicSize::default();
            }
            ReplacedIntrinsicSize::of_size(style.text_control_default_preferred_size(size))
        }
        NodeKind::VideoBox => {
            let ReplacedContentInput::NaturalSize(natural_size) = input else {
                panic!("a video publishes its natural size as it arrives");
            };
            ReplacedIntrinsicSize::natural(natural_size)
        }
        NodeKind::ImageBox => {
            let ReplacedContentInput::NaturalSize(natural_size) = input else {
                panic!("an image box's element or its provider publishes its image's natural size");
            };
            ReplacedIntrinsicSize::natural(natural_size)
        }
        // An <object> showing an SVG document is sized from the document's root. Any other navigable container has
        // no natural size.
        NodeKind::NavigableContainerViewport => match input {
            ReplacedContentInput::NaturalSize(natural_size) => ReplacedIntrinsicSize::natural(natural_size),
            _ => ReplacedIntrinsicSize::default(),
        },
        _ => ReplacedIntrinsicSize::default(),
    }
}

/// Whether the box is a form control whose size containment leaves its default size, rather than one sized as if it had
/// no contents.
fn has_default_size_under_containment(
    kind: NodeKind,
    style: ReplacedContentStyle,
    input: ReplacedContentInput,
) -> bool {
    match input {
        ReplacedContentInput::Input {
            is_text_entry: true,
            is_sized_by_its_fields,
            ..
        } => !style.field_sizing_is_content && !is_sized_by_its_fields,
        ReplacedContentInput::TextArea { .. } => !style.field_sizing_is_content,
        ReplacedContentInput::RangeInput => true,
        _ => matches!(kind, NodeKind::CheckBox | NodeKind::RadioButton),
    }
}

/// The node's own computed style, read off the style container the node data points at. Callers inside a layout pass go
/// through the pass instead; this is for the node-data entry points the C++ side calls directly.
pub(crate) fn node_style_view(data: &NodeData) -> Option<ComputedValuesView<'_>> {
    // SAFETY: The arena pins the style of each of its rows while the row holds it.
    data.style.get().map(|style| unsafe { style.view() })
}

pub(crate) fn style_insets_use_anchor_functions(style: ComputedValuesView<'_>) -> bool {
    let surround = style.surround();
    [
        &surround.top_anchor_inset,
        &surround.right_anchor_inset,
        &surround.bottom_anchor_inset,
        &surround.left_anchor_inset,
    ]
    .iter()
    .any(|handle| handle.optional_data().is_some())
        || [
            &surround.inset.top,
            &surround.inset.right,
            &surround.inset.bottom,
            &surround.inset.left,
        ]
        .iter()
        .any(|side| {
            side.length_percentage()
                .is_some_and(|value| value.contains_anchor_function())
        })
}

/// Whether any of the sizes or margins of the style are made with anchor functions, which only a full layout pass
/// resolves.
pub(crate) fn style_sizes_use_anchor_functions(style: ComputedValuesView<'_>) -> bool {
    [
        style.width(),
        style.min_width(),
        style.max_width(),
        style.height(),
        style.min_height(),
        style.max_height(),
    ]
    .iter()
    .any(|size| size.contains_anchor_function())
        || [
            style.margin_top(),
            style.margin_right(),
            style.margin_bottom(),
            style.margin_left(),
        ]
        .iter()
        .any(|margin| {
            margin
                .length_percentage()
                .is_some_and(|value| value.contains_anchor_function())
        })
}

pub(crate) fn node_uses_anchor_positioning(data: &NodeData) -> bool {
    kind_is_box(data.kind.get())
        && node_style_view(data).is_some_and(|style| {
            style.is_absolutely_positioned()
                && (style_insets_use_anchor_functions(style) || !style.anchor().position_area.as_slice().is_empty())
        })
}

pub(crate) fn node_is_out_of_flow(data: &impl NodeShape, style: Option<ComputedValuesView<'_>>) -> bool {
    let Some(style) = style else {
        return false;
    };
    (style.is_floating() && !has_flag(data, NodeFlag::IsFlexItem)) || style.is_absolutely_positioned()
}

/// Painting treats flex and grid items with a z-index other than auto as if
/// they were positioned, in addition to boxes whose position is not static.
pub(crate) fn node_is_positioned(data: &impl NodeShape, style: Option<ComputedValuesView<'_>>) -> bool {
    let Some(style) = style else {
        return false;
    };
    let box_values = style.box_values();
    let is_flex_or_grid_item = has_flag(data, NodeFlag::IsFlexItem) || has_flag(data, NodeFlag::IsGridItem);
    style.position() != crate::css::css_enums::positioning::STATIC || (is_flex_or_grid_item && box_values.has_z_index)
}

pub(crate) fn node_position(style: Option<ComputedValuesView<'_>>) -> u8 {
    style.map_or(crate::css::css_enums::positioning::STATIC, |style| style.position())
}

/// Flex items never float, whatever their computed float value says.
pub(crate) fn node_is_floating(data: &impl NodeShape, style: Option<ComputedValuesView<'_>>) -> bool {
    style.is_some_and(|style| style.is_floating()) && !has_flag(data, NodeFlag::IsFlexItem)
}

pub(crate) fn node_is_inline_outside(style: Option<ComputedValuesView<'_>>) -> bool {
    style.is_some_and(|style| style.display().is_inline_outside())
}

pub(crate) fn node_display(style: Option<ComputedValuesView<'_>>) -> crate::css::display::FfiDisplay {
    style.map_or_else(crate::css::display::FfiDisplay::none, |style| style.display())
}

/// Only ordinary block containers can keep leading static position markers among their
/// block children. List items can still prepend an inside marker, and buttons and anonymous
/// boxes have their own rules for wrapping their contents.
pub(crate) fn node_can_position_leading_abspos_children(data: &impl NodeShape) -> bool {
    data.kind() == NodeKind::BlockContainer
        && !has_flag(data, NodeFlag::Anonymous)
        && !has_flag(data, NodeFlag::UsesButtonLayout)
}

/// The tree builder can leave inline-level abspos boxes before the first block.
/// Their markers still form the first line for static positioning and propagation.
pub(super) fn node_positions_leading_static_markers(parent: &impl NodeShape) -> bool {
    !has_flag(parent, NodeFlag::ChildrenAreInline) && node_can_position_leading_abspos_children(parent)
}

pub(super) fn style_is_inline_level_abspos(style: ComputedValuesView<'_>) -> bool {
    style.is_absolutely_positioned() && style.display_before_box_type_transformation().is_inline_outside()
}

pub(crate) fn node_can_have_children(data: &impl NodeShape) -> bool {
    match data.kind() {
        NodeKind::BreakNode | NodeKind::WordBreakOpportunityNode => false,
        NodeKind::AudioBox | NodeKind::VideoBox => has_flag(data, NodeFlag::ReplacedBoxCanHaveChildren),
        NodeKind::SVGSVGBox => true,
        kind if kind_is_replaced_box(kind) => false,
        _ => true,
    }
}

/// Whether a box's in-flow descendants name it as their containing block. This is the question the walks that find
/// in-flow containing blocks ask, so anything that walks past a box on behalf of an enclosing formatting context has
/// to ask it too: the boxes inside such a box are laid out against it, not against the block container of the
/// context the walk started in.
pub(crate) fn node_forms_containing_block_for_children(
    data: &impl NodeShape,
    style: Option<ComputedValuesView<'_>>,
) -> bool {
    if kind_is_block_container(data.kind()) && !node_is_fragmented_inline(data, style) {
        return true;
    }
    if let Some(style) = style {
        let display = style.display();
        if display.is_flex_inside() || display.is_grid_inside() {
            return true;
        }
    }
    kind_is_replaced_box(data.kind()) && node_can_have_children(data)
}

/// https://drafts.csswg.org/css-display/#atomic-inline
/// An inline-level box laid out as a single opaque box on the line rather than as a fragmented inline. Inline flow
/// boxes are otherwise walked into by inline layout, which would lay the boxes inside out against the containing block
/// of the enclosing inline formatting context: a box that is its own children's containing block has to be laid out as
/// one box instead.
pub(crate) fn node_is_atomic_inline(data: &impl NodeShape, style: Option<ComputedValuesView<'_>>) -> bool {
    has_flag(data, NodeFlag::IsReplacedElement)
        || data.kind() == NodeKind::ListItemMarkerBox
        || style.is_some_and(|style| {
            let display = style.display();
            display.is_inline_outside()
                && (!display.is_flow_inside() || node_forms_containing_block_for_children(data, Some(style)))
        })
}

pub(crate) fn node_is_fragmented_inline(data: &impl NodeShape, style: Option<ComputedValuesView<'_>>) -> bool {
    data.kind() == NodeKind::InlineNode
        || (data.kind() == NodeKind::ListItemBox
            && style.is_some_and(|style| {
                let display = style.display();
                display.is_inline_outside() && display.is_flow_inside()
            }))
}

pub(crate) fn node_has_auto_content_box_size(data: &NodeData) -> bool {
    match data.kind.get() {
        NodeKind::AudioBox => false,
        NodeKind::RangeInputBox => true,
        // A text control sized to its content lays out as the block container it is.
        NodeKind::TextAreaBox | NodeKind::TextInputBox => {
            !node_style_view(data).is_some_and(style_sizes_field_to_content)
        }
        kind => kind_is_replaced_box(kind),
    }
}

// https://drafts.csswg.org/css-forms-1/#field-sizing
fn style_sizes_field_to_content(style: ComputedValuesView<'_>) -> bool {
    style.field_sizing() == crate::css::css_enums::field_sizing::CONTENT
}

// https://developer.mozilla.org/en-US/docs/Web/Guide/CSS/Block_formatting_context
// ComputedValuesView::own_style_establishes_block_formatting_context covers
// computed-style-only terms; this composite adds the terms that need the node
// kind, stamped DOM identity, the live IsFlexItem flag, or whether the parent
// is a flex or grid container.
pub(crate) fn node_creates_block_formatting_context(
    data: &NodeData,
    style: Option<ComputedValuesView<'_>>,
    parent_is_flex_or_grid_container: bool,
    parent_writing_mode: impl FnOnce() -> Option<u8>,
) -> bool {
    if kind_is_replaced_box(data.kind.get()) {
        return false;
    }
    if data.kind.get() == NodeKind::SVGForeignObjectBox {
        return true;
    }
    if let Some(style) = style {
        let display = style.display();
        if display.is_table_inside() || display.is_flex_inside() || display.is_grid_inside() {
            return false;
        }
        let inside_is_laid_out_as_flow = display.is_flow_inside();
        // A position option can substitute another style for the one the row holds.
        let establishes_context = || match data.style_establishes_block_context {
            Some(result) if data.style.get() == Some(super::node_data::LayoutStyleRef::of(style.record_groups())) => {
                result
            }
            _ => style.own_style_establishes_block_formatting_context(),
        };
        if (style.is_floating() && !has_flag(data, NodeFlag::IsFlexItem)) || establishes_context() {
            return true;
        }
        // https://drafts.csswg.org/css-writing-modes-4/#block-flow
        // If a box has a different 'writing-mode' value than its parent box (i.e. nearest ancestor without
        // 'display: contents'):
        // - If the box is a block container, then it establishes an independent block formatting context.
        if inside_is_laid_out_as_flow
            && !display.is_inline_outside()
            && parent_writing_mode().is_some_and(|writing_mode| writing_mode != style.writing_mode())
        {
            return true;
        }
        // An inline flow box that is its own children's containing block is laid out as an atomic inline, and an atomic
        // inline establishes an independent formatting context: the boxes inside it belong to a context it establishes
        // rather than to the one its line is part of.
        if display.is_inline_outside()
            && inside_is_laid_out_as_flow
            && node_forms_containing_block_for_children(data, Some(style))
        {
            return true;
        }
        // https://drafts.csswg.org/css-multicol-1/#valdef-column-span-all
        // The element establishes an independent formatting context.
        if has_ancestor_fact(data, AncestorFact::ParentLaysOutInColumns)
            && style.column_span() == crate::css::css_enums::column_span::ALL
            && display.is_block_outside()
            && display.is_flow_inside()
        {
            return true;
        }
        // NB: MathML layout lays out each of its in-flow children as an atomic box, so a block container among them,
        //     like an anonymous wrapper around text, establishes an independent formatting context.
        if has_ancestor_fact(data, AncestorFact::ParentUsesMathLayout) && display.is_block_outside() {
            return true;
        }
    }
    if has_flag(data, NodeFlag::IsHtmlHtmlElement)
        || data.kind.get() == NodeKind::FieldSetBox
        // https://drafts.csswg.org/css-lists-3/#list-style-position-outside
        // "If the list item is a block container: the marker box is a block container"
        || data.kind.get() == NodeKind::ListItemMarkerBox
        || has_flag(data, NodeFlag::UsesButtonLayout)
        // NB: A select lays out its internal shadow tree on its own, so that it can center its label in its block size.
        || has_element_fact(data, ElementFact::IsHtmlSelectElement)
        // https://www.w3.org/TR/CSS22/visuren.html#floats
        // "The border box of a table, a block-level replaced element, or an element in the normal flow that establishes
        // a new block formatting context [...] must not overlap the margin box of any floats in the same block
        // formatting context as the element itself."
        // NB: A native control whose box hosts its internal shadow tree is a replaced element all the same.
        || has_flag(data, NodeFlag::IsReplacedElement)
    {
        return true;
    }
    parent_is_flex_or_grid_container
}

pub(crate) fn node_lays_out_in_columns(data: &NodeData, style: ComputedValuesView<'_>) -> bool {
    style.establishes_multi_column_container()
        && (has_flag(data, NodeFlag::Anonymous) || style.appearance() == crate::css::css_enums::appearance::NONE)
        && !has_flag(data, NodeFlag::UsesButtonLayout)
        && !has_flag(data, NodeFlag::IsHtmlInputElement)
        && !matches!(
            data.kind.get(),
            NodeKind::RangeInputBox | NodeKind::TextAreaBox | NodeKind::TextInputBox | NodeKind::TableWrapper
        )
}

pub(crate) fn node_is_fieldset_content_wrapper(data: &NodeData, style: Option<ComputedValuesView<'_>>) -> bool {
    has_flag(data, NodeFlag::Anonymous)
        && data.kind.get() == NodeKind::BlockContainer
        && data.generated_for.get() == 0
        && style.is_some_and(|style| {
            let display = style.display();
            display.is_block_outside()
                && (display.is_flow_root_inside() || display.is_flex_inside() || display.is_grid_inside())
        })
}

pub(crate) fn node_is_flex_or_grid_container(style: Option<ComputedValuesView<'_>>) -> bool {
    style.is_some_and(|style| style.display().is_flex_inside() || style.display().is_grid_inside())
}

pub(crate) fn node_applies_text_overflow_ellipsis(style: Option<ComputedValuesView<'_>>) -> bool {
    style.is_some_and(|style| {
        style.text_overflow() == text_overflow::ELLIPSIS && style.overflow_x() != overflow::VISIBLE
    })
}

pub(crate) fn has_ancestor_fact(data: &NodeData, fact: AncestorFact) -> bool {
    data.ancestor_facts & fact as u8 != 0
}

/// The construction facts a test row is built with, as the word the style mirror publishes them in.
#[cfg(test)]
pub(crate) fn construction_fact_word(facts: &super::node_data::NodeConstructionFacts) -> u32 {
    use crate::css::style::bridge::element_construction_fact as fact;
    [
        (fact::IS_HTML_INPUT_ELEMENT, facts.is_html_input_element),
        (fact::IS_HTML_HTML_ELEMENT, facts.is_html_html_element),
        (fact::IS_IN_USER_AGENT_SHADOW_TREE, facts.is_in_user_agent_shadow_tree),
        (fact::USES_BUTTON_LAYOUT, facts.uses_button_layout),
        (fact::IS_EDITING_HOST, facts.is_editing_host),
        (fact::IS_BODY, facts.is_body),
        (fact::IS_DOCUMENT_ELEMENT, facts.is_document_element),
    ]
    .into_iter()
    .filter(|&(_, is_set)| is_set)
    .fold(0, |word, (bit, _)| word | bit)
}

/// Whether an element with the published construction facts `construction_facts` is a replaced element, whatever kind
/// of box it gets.
pub(crate) fn construction_facts_name_replaced_element(construction_facts: u32) -> bool {
    use crate::css::style::bridge::element_construction_fact as fact;
    construction_facts & (fact::IS_HTML_INPUT_ELEMENT | fact::IS_HTML_PROGRESS_OR_METER_ELEMENT) != 0
}

/// The [`ElementFact`]s of the principal box of an element whose published construction facts are `construction_facts`.
pub(crate) fn construction_element_facts(construction_facts: u32) -> u8 {
    use crate::css::style::bridge::element_construction_fact as fact;
    let mut facts = 0;
    if construction_facts & fact::IS_HTML_SELECT_ELEMENT != 0 {
        facts |= ElementFact::IsHtmlSelectElement as u8;
    }
    if construction_facts & fact::IS_DROP_DOWN_SELECT_ELEMENT != 0 {
        facts |= ElementFact::IsDropDownSelectElement as u8;
    }
    facts
}

pub(crate) fn has_element_fact(data: &NodeData, fact: ElementFact) -> bool {
    data.element_facts.get() & fact as u8 != 0
}

/// Whether an anonymous box in `style`, whose parent has `parent_style`, is that of a horizontal-in-vertical composition.
/// Every other anonymous box has the writing mode of its parent.
// NB: The parent's text-combine-upright doesn't tell: the composition can be of the text of an element without a box.
pub(crate) fn anonymous_box_holds_composition(
    style: crate::layout::ComputedValuesView<'_>,
    parent_style: crate::layout::ComputedValuesView<'_>,
) -> bool {
    use crate::css::css_enums::writing_mode;
    style.writing_mode() == writing_mode::HORIZONTAL_TB && parent_style.writing_mode() != writing_mode::HORIZONTAL_TB
}

/// The flags a row of `kind` is built with, from its node's published construction facts.
pub(crate) fn construction_flags(kind: NodeKind, is_anonymous: bool, construction_facts: u32) -> u32 {
    use crate::css::style::bridge::element_construction_fact as fact;
    let has = |bit: u32| construction_facts & bit != 0;
    let has_style = kind != NodeKind::Node && !kind_is_text(kind);
    // Some native controls use a generic box so they can host their internal shadow tree, but
    // remain replaced elements for CSS box generation and inline layout.
    // NB: A progress or meter element lays out its internal shadow tree on its own, as other engines do, so no margin
    //     inside it collapses with the content around it.
    let is_replaced_element =
        kind_is_replaced_box(kind) || construction_facts_name_replaced_element(construction_facts);
    [
        (NodeFlag::Anonymous, is_anonymous),
        (NodeFlag::HasStyle, has_style),
        (NodeFlag::IsReplacedElement, is_replaced_element),
        (NodeFlag::IsHtmlInputElement, has(fact::IS_HTML_INPUT_ELEMENT)),
        (NodeFlag::IsHtmlHtmlElement, has(fact::IS_HTML_HTML_ELEMENT)),
        (NodeFlag::IsDocumentElement, has(fact::IS_DOCUMENT_ELEMENT)),
        (
            NodeFlag::IsInUserAgentShadowTree,
            has(fact::IS_IN_USER_AGENT_SHADOW_TREE),
        ),
        (NodeFlag::UsesButtonLayout, has(fact::USES_BUTTON_LAYOUT)),
        (NodeFlag::IsEditingHost, has(fact::IS_EDITING_HOST)),
        (NodeFlag::IsBody, has(fact::IS_BODY)),
        (
            NodeFlag::ProducesLineBoxFragmentWhenEmpty,
            has(fact::IS_TEXT_INPUT_INNER_EDITOR),
        ),
    ]
    .into_iter()
    .filter(|(_, is_set)| *is_set)
    .fold(0, |flags, (flag, _)| flags | flag as u32)
}

pub(crate) fn containing_block_establishment_flag(is_fixed_position: bool) -> NodeFlag {
    if is_fixed_position {
        NodeFlag::EstablishesFixedPositionContainingBlock
    } else {
        NodeFlag::EstablishesAbsolutePositionContainingBlock
    }
}

/// The facts of a node the questions above answer from: the live [`NodeData`] or a published
/// [`super::node_data::PaintNode`].
pub(crate) trait NodeShape {
    fn kind(&self) -> NodeKind;
    fn flags(&self) -> u32;
}

impl<T: NodeShape> NodeShape for &T {
    #[inline]
    fn kind(&self) -> NodeKind {
        (**self).kind()
    }

    #[inline]
    fn flags(&self) -> u32 {
        (**self).flags()
    }
}

impl NodeShape for NodeData {
    #[inline]
    fn kind(&self) -> NodeKind {
        self.kind.get()
    }

    #[inline]
    fn flags(&self) -> u32 {
        self.flags.get()
    }
}

impl NodeShape for (NodeKind, u32) {
    #[inline]
    fn kind(&self) -> NodeKind {
        self.0
    }

    #[inline]
    fn flags(&self) -> u32 {
        self.1
    }
}

impl NodeShape for super::node_data::PaintNode {
    #[inline]
    fn kind(&self) -> NodeKind {
        self.kind
    }

    #[inline]
    fn flags(&self) -> u32 {
        self.flags
    }
}

pub(crate) fn has_flag(data: &impl NodeShape, flag: NodeFlag) -> bool {
    data.flags() & flag as u32 != 0
}

pub(crate) fn kind_is_text(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::GeneratedTextNode | NodeKind::TextNode)
}

pub(crate) fn kind_and_style_make_scroll_container(kind: NodeKind, style: Option<ComputedValuesView<'_>>) -> bool {
    if kind == NodeKind::Viewport {
        return true;
    }
    // https://drafts.csswg.org/css-overflow-3/#overflow-control
    // Applies to: block containers, flex containers, grid containers
    // NB: A replaced box only clips its content where its overflow is not visible, as if it were clip. This matches
    //     other engines. See https://github.com/w3c/csswg-drafts/issues/7435.
    if kind_is_replaced_box(kind) {
        return false;
    }
    style.is_some_and(style_makes_scroll_container)
}

/// Whether the overflow values of `style` make a box other than the viewport a scroll container.
pub(crate) fn style_makes_scroll_container(style: ComputedValuesView<'_>) -> bool {
    let overflow_value_makes_box_a_scroll_container =
        |overflow_keyword: u8| super::node_data::SCROLL_CONTAINER_OVERFLOW_KEYWORDS & (1 << overflow_keyword) != 0;
    overflow_value_makes_box_a_scroll_container(style.overflow_x())
        || overflow_value_makes_box_a_scroll_container(style.overflow_y())
}

pub(crate) fn kind_is_box(kind: NodeKind) -> bool {
    super::node_data::NON_BOX_NODE_KINDS & (1 << kind as u8) == 0
}

pub(crate) fn kind_is_block_container(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::BlockContainer
            | NodeKind::FieldSetBox
            | NodeKind::FrameSetBox
            | NodeKind::LegendBox
            | NodeKind::ListItemBox
            | NodeKind::ListItemMarkerBox
            | NodeKind::RangeInputBox
            | NodeKind::SVGForeignObjectBox
            | NodeKind::TableWrapper
            | NodeKind::TextAreaBox
            | NodeKind::TextInputBox
            | NodeKind::Viewport
    )
}

/// A checkbox or radio button that keeps its native appearance. HTML makes both non-devolvable widgets, which CSS UI
/// says keep that appearance "regardless of any properties that disable native appearance for widgets": their border
/// and background.
/// https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-checkbox-and-radio-button-widgets
/// https://drafts.csswg.org/css-ui/#non-devolvable
pub(crate) fn kind_is_non_devolvable_widget(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::CheckBox | NodeKind::RadioButton)
}

/// Whether the paint facts of a box of `kind` also follow its element's own state, such as a form control's or a media
/// element's, beside its style.
pub(crate) fn kind_takes_paint_facts_from_element(kind: NodeKind) -> bool {
    // NB: These are the kinds whose paint facts queue_paint_facts_of_node() takes from their element, and the two must
    //     stay in sync.
    matches!(
        kind,
        NodeKind::CheckBox
            | NodeKind::RadioButton
            | NodeKind::CanvasBox
            | NodeKind::ImageBox
            | NodeKind::SVGImageBox
            | NodeKind::VideoBox
    )
}

#[inline]
pub(crate) fn kind_is_replaced_box(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::AudioBox
            | NodeKind::CanvasBox
            | NodeKind::CheckBox
            | NodeKind::ImageBox
            | NodeKind::NavigableContainerViewport
            | NodeKind::RadioButton
            | NodeKind::SVGSVGBox
            | NodeKind::VideoBox
    )
}

/// Whether the kind names an SVG resource box, which is laid out on behalf of an element
/// that references it rather than at its own place in the tree.
pub(crate) fn kind_is_svg_resource_box(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::SVGMarkerBox | NodeKind::SVGMaskBox | NodeKind::SVGClipBox | NodeKind::SVGPatternBox
    )
}

/// Whether a box of `kind` is SVG content: an `<svg>` box or a box below one.
pub(crate) fn kind_is_svg_content(kind: NodeKind) -> bool {
    kind_is_svg_box(kind) || kind == NodeKind::SVGSVGBox
}

pub(crate) fn kind_is_svg_box(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::SVGClipBox
            | NodeKind::SVGGeometryBox
            | NodeKind::SVGGraphicsBox
            | NodeKind::SVGImageBox
            | NodeKind::SVGMarkerBox
            | NodeKind::SVGMaskBox
            | NodeKind::SVGPatternBox
            | NodeKind::SVGTextBox
            | NodeKind::SVGTextPathBox
    )
}

/// A pass-scoped lens over one node's facts. Pure classification reads the
/// arena NodeData directly; style-derived answers read the per-slot style
/// snapshot; content-derived answers read the kind-gated lazy fact stores.
/// Nothing is materialized per node, so every answer is as live as its source.
#[derive(Clone, Copy)]
pub(crate) struct NodeFacts<'pass> {
    pass: &'pass LayoutPass<'pass>,
    node: Node,
    data: &'pass NodeData,
    style: Option<ComputedValuesView<'pass>>,
}

impl<'pass> NodeFacts<'pass> {
    #[inline]
    pub(crate) fn new(pass: &'pass LayoutPass<'pass>, node: Node) -> Self {
        let (data, style) = pass.row_and_style(node);
        Self::from_lookups(pass, node, data, style)
    }

    /// The facts of `node`, from the node data and style payloads that [`Self::new`] looked up for it.
    #[inline]
    pub(super) fn from_lookups(
        pass: &'pass LayoutPass<'pass>,
        node: Node,
        data: &'pass NodeData,
        style: Option<ComputedValuesView<'pass>>,
    ) -> Self {
        Self {
            pass,
            node,
            data,
            style,
        }
    }

    pub(super) fn node(&self) -> Node {
        self.node
    }

    pub(super) fn data(&self) -> &'pass NodeData {
        self.data
    }

    pub(super) fn style_view(&self) -> Option<ComputedValuesView<'pass>> {
        self.style
    }

    pub(super) fn insets_use_anchor_functions(&self) -> bool {
        // The row describes the installed style. A position option can supply different insets.
        if self.pass.lays_out_with_position_option() {
            return self.style.is_some_and(style_insets_use_anchor_functions);
        }
        has_flag(self.data(), NodeFlag::InsetsUseAnchorFunctions)
    }

    /// The writing mode of the box's parent box, which it lays out its contents in if it has another one.
    pub(crate) fn parent_writing_mode(&self) -> Option<u8> {
        self.parent_data()
            .and_then(node_style_view)
            .map(|style| style.writing_mode())
    }

    fn parent_data(&self) -> Option<&'pass NodeData> {
        let parent = self.data().parent.get();
        (!parent.is_invalid()).then(|| self.pass.node_data(parent))
    }

    pub(super) fn style(&self) -> StyleValues<'pass> {
        StyleValues::new(
            self.style
                .expect("styled node must publish its style container before layout"),
        )
        .for_kind(self.data().kind.get())
        .in_frame(self.pass.frame)
    }

    pub(super) fn computed_values_view_if_styled(&self) -> Option<ComputedValuesView<'pass>> {
        self.style
    }

    pub(super) fn parent_computed_values_view_if_styled(&self) -> Option<ComputedValuesView<'pass>> {
        let parent = self.data().parent.get();
        if parent.is_invalid() {
            return None;
        }
        self.pass.computed_values_view_if_styled(parent)
    }

    #[inline]
    fn may_have_replaced_content_facts(&self) -> bool {
        node_may_have_replaced_content_facts(self.data()) || self.pass.has_replaced_content_facts(self.node)
    }

    /// Replaced content facts cover natural sizes, size containment and compressible controls
    /// other than selects. A select can also reserve room for its chevron. A preferred aspect
    /// ratio can transfer a size or a limit from the block axis.
    pub(crate) fn content_inline_sizes_follow_measurement(&self) -> bool {
        !self.may_have_replaced_content_facts()
            && !self.is_select_box()
            && !self.is_drop_down_select_box()
            && !self.style().box_values().aspect_ratio.has_preferred_ratio
    }

    #[inline]
    /// The natural and default sizes of the box's replaced content, as width and height in the frame of the pass.
    fn replaced_content(&self) -> ReplacedContentFacts {
        if !self.may_have_replaced_content_facts() {
            // The style half of the enrollment predicate is debug-only because this is the steady state for
            // ordinary boxes.
            debug_assert!(
                !node_may_have_replaced_content_facts_including_size_containment(self.data()),
                "replaced content facts were not synced to the arena before layout"
            );
            return ReplacedContentFacts::default();
        }
        self.replaced_content_of_box_with_facts()
    }

    #[inline(never)]
    fn replaced_content_of_box_with_facts(&self) -> ReplacedContentFacts {
        let facts = self.physical_replaced_content();
        if self.pass.frame.is_transposed() {
            facts.transposed()
        } else {
            facts
        }
    }

    fn physical_replaced_content(&self) -> ReplacedContentFacts {
        let mut facts = self.zoomed_physical_replaced_content();
        if self.data().kind.get() == NodeKind::ImageBox
            && self.is_anonymous()
            && let Some(parent) = self.parent_data()
            && parent.kind.get() == NodeKind::ListItemMarkerBox
            && let Some(marker) = self.parent_computed_values_view_if_styled()
            && marker.content_keyword_is_normal()
        {
            facts.auto_content_size = facts.auto_content_size.for_marker(marker);
        }
        // NB: The explicit intrinsic inner inline size already resolves against computed lengths, so it replaces the
        //     natural inline size after zoom, including the natural size that an <svg> root negotiates.
        if node_may_have_replaced_content_facts(self.data())
            && self.data().kind.get() != NodeKind::SVGImageBox
            && let Some(style) = node_style_view(self.data())
            && style_has_inline_size_containment(style)
        {
            apply_inline_size_containment(&mut facts, style);
        }
        // NB: A last remembered size the box is sized by replaces its natural size the way an explicit intrinsic inner
        //     size does, but it lives with the element instead of its style.
        if self.data().kind.get() != NodeKind::SVGImageBox {
            let (width, height) = self.physical_last_remembered_size_in_use();
            if width.is_some() || height.is_some() {
                let size = &mut facts.auto_content_size;
                size.width = width.or(size.width);
                size.height = height.or(size.height);
                size.aspect_ratio = None;
            }
        }
        facts
    }

    fn zoomed_physical_replaced_content(&self) -> ReplacedContentFacts {
        let mut facts = self.unzoomed_physical_replaced_content();
        // NB: Explicit intrinsic inner sizes already resolve against computed lengths. The natural size of an <svg>
        //     element is resolved from its attributes, unzoomed, and the zoom of an <svg> element in SVG content is 1.
        if self.data().kind.get() != NodeKind::SVGImageBox && self.node_has_size_containment() {
            return facts;
        }
        // https://drafts.csswg.org/css-viewport/#zoom-property
        // It also multiplies the natural size of all replaced elements [...] by the used value of 'zoom'.
        let zoom = self
            .computed_values_view_if_styled()
            .map_or(1.0, |style| style.effective_zoom());
        if zoom != 1.0 {
            let size = &mut facts.auto_content_size;
            let zoomed = |length: Option<CssPixels>| length.map(|length| length.scaled(f64::from(zoom)));
            match self.data().kind.get() {
                // NB: These dimensions are derived from font metrics that already include zoom, or zoomed already.
                NodeKind::TextAreaBox | NodeKind::TextInputBox | NodeKind::RangeInputBox => {}
                _ => {
                    size.width = zoomed(size.width);
                    size.height = zoomed(size.height);
                }
            }
        }
        facts
    }

    fn unzoomed_physical_replaced_content(&self) -> ReplacedContentFacts {
        if self.data().kind.get() == NodeKind::SVGSVGBox {
            return self.svg_root_replaced_content();
        }
        let mut facts = self
            .pass
            .replaced_content_facts(self.node)
            .expect("replaced content facts were not synced to the arena before layout");
        if facts.include_number_stepper && !self.has_explicit_contained_inline_size() {
            let decoration = self.number_stepper_inline_size();
            if self
                .computed_values_view_if_styled()
                .is_some_and(|style| style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB)
            {
                facts.auto_content_size.width = facts.auto_content_size.width.map(|width| width + decoration);
                facts.default_preferred_width = facts.default_preferred_width.map(|width| width + decoration);
            } else {
                facts.auto_content_size.height = facts.auto_content_size.height.map(|height| height + decoration);
                facts.default_preferred_height = facts.default_preferred_height.map(|height| height + decoration);
            }
        }
        facts
    }

    fn number_stepper_inline_size(&self) -> CssPixels {
        let zero = CssPixels::default();
        let wrapper = self.pass.first_child(self.node);
        if wrapper == Node::INVALID {
            return zero;
        }
        let stepper = self.pass.last_child(wrapper);
        if stepper == self.pass.first_child(wrapper) {
            return zero;
        }
        let Some(style) = self.pass.computed_values_view_if_styled(stepper) else {
            return zero;
        };
        if style.is_absolutely_positioned() {
            return zero;
        }

        let horizontal = self
            .computed_values_view_if_styled()
            .is_some_and(|input| input.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB);
        let edges = |style: ComputedValuesView<'_>| {
            if horizontal {
                style.padding_left().to_px(zero)
                    + style.padding_right().to_px(zero)
                    + style.border_left_width()
                    + style.border_right_width()
            } else {
                style.padding_top().to_px(zero)
                    + style.padding_bottom().to_px(zero)
                    + style.border_top_width()
                    + style.border_bottom_width()
            }
        };
        let outer = edges(style);
        let size = if horizontal { style.width() } else { style.height() };
        if size.is_length_percentage() {
            let length = size.to_px(zero);
            return if style.box_sizing() == crate::css::css_enums::box_sizing::BORDER_BOX {
                length.max(outer)
            } else {
                length + outer
            };
        }

        let button = self.pass.first_child(stepper);
        if button == Node::INVALID {
            return outer;
        }
        let arrow = self.pass.first_child(button);
        if arrow == Node::INVALID || self.pass.node_data(arrow).kind.get() != NodeKind::SVGSVGBox {
            return outer;
        }
        let (Some(arrow_style), Some(button_style)) = (
            self.pass.computed_values_view_if_styled(arrow),
            self.pass.computed_values_view_if_styled(button),
        ) else {
            return outer;
        };
        let arrow_size = if horizontal {
            arrow_style.width()
        } else {
            arrow_style.height()
        };
        outer + edges(button_style) + arrow_size.to_px(zero)
    }

    /// An <svg> root's natural size resolves the lengths its element published against its style and the
    /// viewport, so the pass negotiates it rather than reading synced facts.
    #[cold]
    fn svg_root_replaced_content(&self) -> ReplacedContentFacts {
        let mut facts = derived_replaced_content_facts(self.data(), ReplacedContentInput::None);
        let arena = self.pass.arena();
        let is_document_element_box = arena.is_document_svg_root_box(self.node);
        let size_contained = self.node_has_size_containment();
        if size_contained && !is_document_element_box {
            return facts;
        }
        let (width, height, aspect_ratio) = super::svg_formatting_context::svg_root_natural_size(self.pass, self.node);
        // An <object> showing the document is sized from what its <svg> document element would be
        // without size containment.
        if is_document_element_box {
            let natural_size = NaturalSize {
                width: width.map(CssPixels::raw_value),
                height: height.map(CssPixels::raw_value),
                aspect_ratio: aspect_ratio
                    .map(|(numerator, denominator)| (numerator.raw_value(), denominator.raw_value())),
            };
            self.pass.note_host_findings(|findings| {
                findings.document_svg_root_natural_size = Some((self.node, natural_size));
            });
        }
        if !size_contained {
            facts.auto_content_size = ReplacedIntrinsicSize {
                width,
                height,
                aspect_ratio: aspect_ratio.and_then(|(numerator, denominator)| aspect_ratio_of(numerator, denominator)),
            };
        }
        facts
    }

    pub(crate) fn is_text_node(&self) -> bool {
        kind_is_text(self.data().kind.get())
    }

    pub(crate) fn is_break_node(&self) -> bool {
        self.data().kind.get() == NodeKind::BreakNode
    }

    pub(crate) fn is_word_break_opportunity_node(&self) -> bool {
        self.data().kind.get() == NodeKind::WordBreakOpportunityNode
    }

    pub(crate) fn is_box(&self) -> bool {
        kind_is_box(self.data().kind.get())
    }

    pub(crate) fn is_block_container(&self) -> bool {
        kind_is_block_container(self.data().kind.get())
    }

    pub(crate) fn is_replaced_box(&self) -> bool {
        kind_is_replaced_box(self.data().kind.get())
    }

    /// https://drafts.csswg.org/css-sizing-3/#min-content-zero
    /// A box whose cyclic percentage width resolves against zero for its min-content contribution: a replaced box, or a
    /// compressible form control (a text entry input, a slider, a textarea, or a select).
    pub(crate) fn resolves_cyclic_percentages_like_replaced_box(&self) -> bool {
        self.is_replaced_box()
            || self.is_text_input()
            || self.is_slider()
            || self.data().kind.get() == NodeKind::TextAreaBox
            || self.is_select_box()
    }

    /// Whether the box is a range input's, with or without its native appearance.
    pub(crate) fn is_slider(&self) -> bool {
        self.is_range_input_box() || self.replaced_content().is_slider
    }

    /// Whether a text-overflow ellipsis on the box's lines takes the place of text in the middle of the line.
    pub(crate) fn applies_middle_ellipsis(&self) -> bool {
        self.is_html_input_element() && self.replaced_content().applies_middle_ellipsis
    }

    /// Whether the box is a select element's own box.
    pub(crate) fn is_select_box(&self) -> bool {
        has_element_fact(self.data(), ElementFact::IsHtmlSelectElement)
    }

    /// A select box that renders as a drop-down box, showing its selected option's label next to a chevron icon.
    pub(crate) fn is_drop_down_select_box(&self) -> bool {
        has_element_fact(self.data(), ElementFact::IsDropDownSelectElement)
    }

    pub(crate) fn is_range_input_box(&self) -> bool {
        self.data().kind.get() == NodeKind::RangeInputBox
    }

    /// A checkbox or radio button box, which only exists while the control keeps its native appearance.
    pub(crate) fn is_non_devolvable_widget(&self) -> bool {
        kind_is_non_devolvable_widget(self.data().kind.get())
    }

    pub(crate) fn is_native_form_control_box(&self) -> bool {
        matches!(
            self.data().kind.get(),
            NodeKind::RangeInputBox | NodeKind::TextAreaBox | NodeKind::TextInputBox
        )
    }

    pub(crate) fn is_replaced_box_with_children(&self) -> bool {
        let data = self.data();
        kind_is_replaced_box(data.kind.get()) && node_can_have_children(data)
    }

    pub(crate) fn is_floating(&self) -> bool {
        self.computed_values_view_if_styled()
            .is_some_and(|style| style.is_floating())
    }

    pub(crate) fn is_absolutely_positioned(&self) -> bool {
        self.computed_values_view_if_styled()
            .is_some_and(|style| style.is_absolutely_positioned())
    }

    pub(super) fn is_leading_static_position_marker(&self) -> bool {
        self.style.is_some_and(style_is_inline_level_abspos)
            && self.parent_data().is_some_and(node_positions_leading_static_markers)
    }

    pub(crate) fn is_fixed_position(&self) -> bool {
        self.computed_values_view_if_styled()
            .is_some_and(|style| style.position() == crate::css::css_enums::positioning::FIXED)
    }

    pub(crate) fn is_relatively_positioned(&self) -> bool {
        self.computed_values_view_if_styled()
            .is_some_and(|style| style.position() == crate::css::css_enums::positioning::RELATIVE)
    }

    pub(crate) fn is_in_flow(&self) -> bool {
        !node_is_out_of_flow(self.data(), self.computed_values_view_if_styled())
    }

    pub(crate) fn is_floating_or_absolutely_positioned(&self) -> bool {
        self.computed_values_view_if_styled()
            .is_some_and(|style| style.is_floating() || style.is_absolutely_positioned())
    }

    pub(crate) fn is_inline(&self) -> bool {
        kind_is_text(self.data().kind.get())
            || self
                .computed_values_view_if_styled()
                .is_some_and(|style| style.display().is_inline_outside())
    }

    pub(crate) fn is_atomic_inline(&self) -> bool {
        node_is_atomic_inline(self.data(), self.computed_values_view_if_styled())
    }

    pub(crate) fn has_box_model_metrics(&self) -> bool {
        !matches!(
            self.data().kind.get(),
            NodeKind::Unset | NodeKind::Node | NodeKind::GeneratedTextNode | NodeKind::TextNode
        )
    }

    pub(crate) fn is_fragmented_inline(&self) -> bool {
        node_is_fragmented_inline(self.data(), self.computed_values_view_if_styled())
    }

    /// A box whose committed geometry is its own single box record; a
    /// fragmented inline's committed geometry is its line pieces instead.
    pub(crate) fn is_non_fragmented_box(&self) -> bool {
        self.is_box() && !self.is_fragmented_inline()
    }

    pub(crate) fn is_inline_flow_interrupting_block(&self) -> bool {
        if !self.has_box_model_metrics() {
            return false;
        }
        let data = self.data();
        let parent = data.parent.get();
        if parent.is_invalid() {
            return false;
        }
        let (parent, parent_style) = self.pass.row_and_style(parent);
        let parent_is_inline_flow = parent_style.is_some_and(|style| {
            let display = style.display();
            display.is_inline_outside() && display.is_flow_inside()
        });
        if !parent_is_inline_flow {
            return false;
        }
        let style = self.computed_values_view_if_styled();
        if style.is_some_and(|style| style.display().is_inline_outside()) || node_is_out_of_flow(data, style) {
            return false;
        }
        let display = self.display();
        if display.is_contents() {
            return false;
        }
        if display.is_internal_table() || display.is_table_caption() {
            return false;
        }
        if parent.kind.get() == NodeKind::SVGForeignObjectBox {
            return false;
        }
        if kind_is_svg_box(data.kind.get()) || data.kind.get() == NodeKind::SVGForeignObjectBox {
            return false;
        }
        if data.kind.get() == NodeKind::SVGSVGBox && kind_is_svg_content(parent.kind.get()) {
            return false;
        }
        if kind_is_replaced_box(parent.kind.get()) && node_can_have_children(parent) {
            return false;
        }
        true
    }

    pub(crate) fn is_list_item_marker_box(&self) -> bool {
        self.data().kind.get() == NodeKind::ListItemMarkerBox
    }

    /// An outside marker doesn't contribute a character to its list item's
    /// paragraph. An inline list item, however, keeps its marker on the line.
    pub(super) fn is_outside_marker_for_bidi(&self) -> bool {
        self.is_list_item_marker_box()
            && !self.list_marker_is_inside()
            && !Self::new(self.pass, self.pass.parent(self.node)).is_fragmented_inline()
    }

    pub(crate) fn is_list_item_box(&self) -> bool {
        self.data().kind.get() == NodeKind::ListItemBox
    }

    pub(crate) fn is_svg_mask_box(&self) -> bool {
        self.data().kind.get() == NodeKind::SVGMaskBox
    }

    pub(crate) fn is_svg_clip_box(&self) -> bool {
        self.data().kind.get() == NodeKind::SVGClipBox
    }

    pub(crate) fn is_svg_resource_box(&self) -> bool {
        kind_is_svg_resource_box(self.data().kind.get())
    }

    pub(crate) fn is_flow_layout_participant(&self) -> bool {
        self.is_box()
            && !self.is_absolutely_positioned()
            && !self.is_list_item_marker_box()
            && !self.is_svg_mask_box()
            && !self.is_svg_clip_box()
    }

    /// Whether the box, which is absolutely positioned, would be inline-level in flow. A part of a table would be in an
    /// anonymous table, which is block-level, but a replaced element with such a display type is an inline one.
    pub(crate) fn would_be_inline_level_in_flow(&self) -> bool {
        self.computed_values_view_if_styled().is_some_and(|style| {
            let display = style.display_before_box_type_transformation();
            display.is_inline_outside()
                || (has_flag(self.data(), NodeFlag::IsReplacedElement)
                    && (display.is_internal_table() || display.is_table_caption()))
        })
    }

    pub(crate) fn inline_axis_is_reverse(&self) -> bool {
        self.style().inline_axis_is_reverse()
    }

    pub(crate) fn has_dom_node(&self) -> bool {
        !has_flag(self.data(), NodeFlag::Anonymous)
    }

    pub(crate) fn is_generated_for_pseudo_element(&self) -> bool {
        self.data().generated_for.get() != 0
    }

    pub(crate) fn children_are_inline(&self) -> bool {
        has_flag(self.data(), NodeFlag::ChildrenAreInline)
    }

    pub(crate) fn is_anonymous(&self) -> bool {
        has_flag(self.data(), NodeFlag::Anonymous)
    }

    pub(crate) fn is_anonymous_box(&self) -> bool {
        self.is_anonymous() && !self.is_generated_for_pseudo_element()
    }

    pub(crate) fn is_anchor_candidate(&self) -> bool {
        self.pass.arena().node_is_anchor_candidate(self.node, self.data())
    }

    pub(crate) fn can_have_children(&self) -> bool {
        node_can_have_children(self.data())
    }

    pub(crate) fn creates_block_formatting_context(&self) -> bool {
        node_creates_block_formatting_context(
            self.data(),
            self.computed_values_view_if_styled(),
            self.parent_is_flex_or_grid_container(),
            || self.parent_writing_mode(),
        )
    }

    pub(crate) fn parent_is_flex_or_grid_container(&self) -> bool {
        has_ancestor_fact(self.data(), AncestorFact::ParentIsFlexOrGridContainer)
    }

    pub(crate) fn parent_is_unfloated_flow_container(&self) -> bool {
        has_ancestor_fact(self.data(), AncestorFact::ParentIsUnfloatedFlowContainer)
    }

    pub(crate) fn is_anonymous_button_content_wrapper(&self) -> bool {
        has_ancestor_fact(self.data(), AncestorFact::IsAnonymousButtonContentWrapper)
    }

    pub(crate) fn is_anonymous_button_content_box(&self) -> bool {
        has_ancestor_fact(self.data(), AncestorFact::IsAnonymousButtonContentBox)
    }

    pub(crate) fn inherits_text_overflow_ellipsis(&self) -> bool {
        has_ancestor_fact(self.data(), AncestorFact::InheritsTextOverflowEllipsis)
    }

    pub(crate) fn is_editing_host(&self) -> bool {
        has_flag(self.data(), NodeFlag::IsEditingHost)
    }

    pub(crate) fn produces_line_box_fragment_when_empty(&self) -> bool {
        has_flag(self.data(), NodeFlag::ProducesLineBoxFragmentWhenEmpty)
    }

    /// Whether the node is the text of a text control, such as a textarea's value. Only that text and the text directly
    /// in an editing host produce a line box fragment when empty, and no editing host is in a user agent shadow tree.
    pub(crate) fn is_text_control_text(&self) -> bool {
        has_flag(self.data(), NodeFlag::IsInUserAgentShadowTree) && self.produces_line_box_fragment_when_empty()
    }

    pub(crate) fn uses_button_layout(&self) -> bool {
        has_flag(self.data(), NodeFlag::UsesButtonLayout)
    }

    pub(crate) fn uses_math_layout(&self) -> bool {
        self.pass.arena().uses_math_layout(self.node)
    }

    // https://drafts.csswg.org/css2/#propdef-vertical-align
    // Applies to: inline-level and table-cell elements
    pub(crate) fn vertical_align_applies(&self) -> bool {
        let data = self.data();
        kind_is_box(data.kind.get())
            && (self.display().is_inline_outside() || self.display().is_table_cell())
            && !has_flag(data, NodeFlag::IsFlexItem)
            && !has_flag(data, NodeFlag::IsGridItem)
    }

    pub(crate) fn is_flex_or_grid_item(&self) -> bool {
        let data = self.data();
        has_flag(data, NodeFlag::IsFlexItem) || has_flag(data, NodeFlag::IsGridItem)
    }

    pub(crate) fn is_html_input_element(&self) -> bool {
        has_flag(self.data(), NodeFlag::IsHtmlInputElement)
    }

    /// A text entry input that lays out its text control content as an ordinary box: one without its native
    /// appearance, one sized to its content with `field-sizing: content`, or a date or time input.
    pub(crate) fn lays_out_text_input_content_as_ordinary_box(&self) -> bool {
        if !self.is_html_input_element() {
            return false;
        }
        let content = self.replaced_content();
        content.text_entry_content_is_ordinary_box || content.is_sized_by_its_fields
    }

    /// A text entry input, with or without its native appearance.
    pub(crate) fn is_text_input(&self) -> bool {
        self.data().kind.get() == NodeKind::TextInputBox || self.lays_out_text_input_content_as_ordinary_box()
    }

    pub(crate) fn is_fieldset_box(&self) -> bool {
        self.data().kind.get() == NodeKind::FieldSetBox
    }

    pub(crate) fn rendered_legend(&self) -> Node {
        let data = self.data();
        if data.kind.get() != NodeKind::FieldSetBox {
            return Node::INVALID;
        }
        let child = self.pass.first_child(self.node);
        if !child.is_invalid() && self.pass.node_data(child).is_rendered_legend() {
            return child;
        }
        Node::INVALID
    }

    pub(crate) fn lays_out_in_columns(&self) -> bool {
        self.computed_values_view_if_styled()
            .is_some_and(|view| node_lays_out_in_columns(self.data(), view))
            && !self.has_fieldset_content_wrapper()
    }

    pub(crate) fn has_fieldset_content_wrapper(&self) -> bool {
        self.fieldset_content_wrapper().is_some()
    }

    /// https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
    /// The height of the rows that the display size of a list box asks for, whatever options it holds.
    pub(crate) fn list_box_rows_height(&self) -> Option<CssPixels> {
        if !self.is_select_box() || self.is_drop_down_select_box() {
            return None;
        }
        // NB: The box that the options are in has this height as its explicit intrinsic inner size.
        let options_box = self
            .pass
            .children(self.node)
            .find(|&child| self.pass.node_data(child).generated_for.get() == 0)?;
        NodeFacts::new(self.pass, options_box).explicit_intrinsic_inner_height()
    }

    pub(crate) fn fieldset_content_wrapper(&self) -> Option<Node> {
        if !self.is_fieldset_box() {
            return None;
        }
        self.pass.children(self.node).find(|&child| {
            node_is_fieldset_content_wrapper(
                self.pass.node_data(child),
                self.pass.computed_values_view_if_styled(child),
            )
        })
    }

    pub(crate) fn list_item_marker(&self) -> Node {
        if !self.is_list_item_box() {
            return Node::INVALID;
        }
        // Outside markers are direct children. Inside markers participate in
        // an inline run and can therefore move below anonymous block wrappers.
        // Walk those wrappers, but not nested authored or generated list items.
        let mut candidate = self.pass.first_child(self.node);
        while !candidate.is_invalid() {
            let data = self.pass.node_data(candidate);
            if data.kind.get() == NodeKind::ListItemMarkerBox {
                return candidate;
            }
            if data.kind.get() == NodeKind::BlockContainer
                && has_flag(data, NodeFlag::Anonymous)
                && data.generated_for.get() == 0
                && !data.first_child.get().is_invalid()
            {
                candidate = data.first_child.get();
                continue;
            }
            let mut current_data = data;
            loop {
                if !current_data.next_sibling.get().is_invalid() {
                    candidate = current_data.next_sibling.get();
                    break;
                }
                if current_data.parent.get() == self.node {
                    return Node::INVALID;
                }
                current_data = self.pass.node_data(current_data.parent.get());
            }
        }
        Node::INVALID
    }

    pub(crate) fn list_marker_is_inside(&self) -> bool {
        has_flag(self.data(), NodeFlag::ListMarkerIsInside)
    }

    #[inline]
    pub(crate) fn auto_content_size(&self) -> ReplacedIntrinsicSize {
        self.replaced_content().auto_content_size
    }

    /// A text control or a date and time input that lays out as the block container it is, sized by its content.
    pub(crate) fn is_form_control_sized_by_its_content(&self) -> bool {
        (node_may_have_replaced_content_facts(self.data()) && self.replaced_content().is_sized_by_its_fields)
            || ((self.is_text_input() || self.data().kind.get() == NodeKind::TextAreaBox)
                && node_style_view(self.data()).is_some_and(style_sizes_field_to_content))
    }

    pub(crate) fn has_default_size_under_containment(&self) -> bool {
        node_may_have_replaced_content_facts(self.data()) && self.replaced_content().has_default_size_under_containment
    }

    pub(crate) fn has_auto_content_box_size(&self) -> bool {
        node_has_auto_content_box_size(self.data())
            && !(self.data().kind.get() == NodeKind::TextInputBox && self.replaced_content().is_sized_by_its_fields)
    }

    /// https://drafts.csswg.org/css-sizing-4/#explicit-intrinsic-inner-size
    /// The explicit intrinsic inner width of the box in the frame, if it has one.
    pub(crate) fn explicit_intrinsic_inner_width(&self) -> Option<CssPixels> {
        let (width, height) = self.physical_explicit_intrinsic_inner_size();
        if self.pass.frame.is_transposed() { height } else { width }
    }

    /// https://drafts.csswg.org/css-sizing-4/#explicit-intrinsic-inner-size
    /// The explicit intrinsic inner height of the box in the frame, if it has one.
    pub(crate) fn explicit_intrinsic_inner_height(&self) -> Option<CssPixels> {
        let (width, height) = self.physical_explicit_intrinsic_inner_size();
        if self.pass.frame.is_transposed() { width } else { height }
    }

    /// The explicit intrinsic inner width and height of the box, if it has them.
    fn physical_explicit_intrinsic_inner_size(&self) -> (Option<CssPixels>, Option<CssPixels>) {
        let Some(style) = node_style_view(self.data()) else {
            return (None, None);
        };
        let width = style
            .contain_intrinsic_width_has_length()
            .then(|| CssPixels::nearest_value_for(style.contain_intrinsic_width_px()));
        let height = style
            .contain_intrinsic_height_has_length()
            .then(|| CssPixels::nearest_value_for(style.contain_intrinsic_height_px()));
        let (remembered_width, remembered_height) = self.physical_last_remembered_size_in_use();
        (remembered_width.or(width), remembered_height.or(height))
    }

    /// The width and height of the last remembered size of the box's element that stand for its explicit intrinsic
    /// inner size.
    fn physical_last_remembered_size_in_use(&self) -> (Option<CssPixels>, Option<CssPixels>) {
        let Some(style) = node_style_view(self.data()) else {
            return (None, None);
        };
        let (width_has_auto, height_has_auto) = (
            style.contain_intrinsic_width_has_auto(),
            style.contain_intrinsic_height_has_auto(),
        );
        // https://drafts.csswg.org/css-sizing-4/#valdef-contain-intrinsic-width-auto-none
        // "If the element has a last remembered size and is currently skipping its contents, its explicit intrinsic
        //  inner size in the corresponding axis is the last remembered size in that axis."
        if !(width_has_auto || height_has_auto)
            || self.data().generated_for.get() != 0
            || !self.data().skips_contents()
            || !self.node_has_size_containment()
        {
            return (None, None);
        }
        let arena = self.pass.arena();
        let Some(remembered) = arena
            .dom_node_style_node(self.node)
            .and_then(|element| arena.last_remembered_size(element))
        else {
            return (None, None);
        };
        // NB: The last remembered size is logical, in the element's own writing mode.
        let (width, height) = if style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB {
            (remembered.inline_size, remembered.block_size)
        } else {
            (remembered.block_size, remembered.inline_size)
        };
        (width.filter(|_| width_has_auto), height.filter(|_| height_has_auto))
    }

    /// Whether containment sizes the box's inline axis from an explicit intrinsic inner size.
    fn has_explicit_contained_inline_size(&self) -> bool {
        let Some(style) = node_style_view(self.data()) else {
            return false;
        };
        if !self.node_has_size_containment() && !style_has_inline_size_containment(style) {
            return false;
        }
        let (width, height) = self.physical_explicit_intrinsic_inner_size();
        if style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB {
            width.is_some()
        } else {
            height.is_some()
        }
    }

    pub(crate) fn node_has_size_containment(&self) -> bool {
        node_style_view(self.data()).is_some_and(|style| has_size_containment(self.data(), style))
    }

    // https://drafts.csswg.org/css-contain-2/#containment-layout
    // "Giving an element layout containment has no effect if [...] its inner display type is not flow or flow-root
    //  [and] its principal box is an internal table box other than table-cell, or [...] an internal ruby box or a
    //  non-atomic inline-level box."
    // NB: Only boxes that run a formatting context ask, so non-atomic inline boxes never get here.
    pub(crate) fn node_has_layout_containment(&self) -> bool {
        let style = *self.style();
        let display = style.display();
        if display.is_internal_table() && !display.is_table_cell() {
            return false;
        }
        style.box_values().layout_containment
            || style.content_visibility() == crate::css::css_enums::content_visibility::AUTO
    }

    // https://drafts.csswg.org/css-contain-2/#containment-inline-size
    // "Giving an element inline-size containment applies size containment to the inline-axis sizing of its principal
    //  box."
    pub(crate) fn node_has_inline_size_containment(&self) -> bool {
        style_has_inline_size_containment(*self.style())
    }

    #[inline]
    pub(crate) fn has_preferred_aspect_ratio(&self) -> bool {
        // Most boxes have neither a CSS ratio to validate nor a natural size to consult.
        if !self.style().box_values().aspect_ratio.has_preferred_ratio && !self.may_have_replaced_content_facts() {
            return false;
        }
        self.preferred_aspect_ratio().is_some()
    }

    pub(crate) fn preferred_aspect_ratio(&self) -> Option<formatting_context::PixelFraction> {
        let style = self.style();
        if self.may_have_replaced_content_facts()
            && !self.node_has_size_containment()
            && style.aspect_ratio_uses_natural_when_available()
            && let Some(aspect_ratio) = self.auto_content_size().aspect_ratio
        {
            return Some(aspect_ratio);
        }
        let (numerator, denominator) = style.css_preferred_aspect_ratio();
        aspect_ratio_of(numerator, denominator)
    }

    #[inline]
    pub(crate) fn default_preferred_width(&self) -> Option<CssPixels> {
        self.replaced_content().default_preferred_width
    }

    #[inline]
    pub(crate) fn default_preferred_height(&self) -> Option<CssPixels> {
        self.replaced_content().default_preferred_height
    }

    pub(crate) fn has_scrollable_overflow_for_sizing(&self) -> bool {
        if let Some(wrapper) = self.fieldset_content_wrapper() {
            return self
                .pass
                .computed_values_view_if_styled(wrapper)
                .is_some_and(style_makes_scroll_container);
        }
        self.is_scroll_container()
    }

    /// Whether the overflow values of the box make it a scroll container, as layout sizes it: by its computed overflow,
    /// which includes a replaced box that only clips its content.
    /// NB: The automatic minimum size of a flex or grid item depends on the computed overflow, also for a replaced box.
    ///     This matches other engines.
    pub(crate) fn is_scroll_container(&self) -> bool {
        self.data().kind.get() == NodeKind::Viewport
            || self
                .computed_values_view_if_styled()
                .is_some_and(style_makes_scroll_container)
    }

    pub(crate) fn display(&self) -> crate::layout::FfiDisplay {
        if self.data().style.get().is_none() {
            return crate::layout::FfiDisplay::block();
        }
        self.style().display()
    }

    pub(crate) fn is_svg_box(&self) -> bool {
        kind_is_svg_box(self.data().kind.get())
    }

    pub(crate) fn is_svg_svg_box(&self) -> bool {
        self.data().kind.get() == NodeKind::SVGSVGBox
    }

    pub(crate) fn is_table_box(&self) -> bool {
        self.display().is_table_inside()
    }

    pub(crate) fn is_table_wrapper(&self) -> bool {
        self.data().kind.get() == NodeKind::TableWrapper
    }

    pub(crate) fn is_table_row_group(&self) -> bool {
        self.display().is_table_row_group()
    }

    pub(crate) fn is_table_header_group(&self) -> bool {
        self.display().is_table_header_group()
    }

    pub(crate) fn is_table_footer_group(&self) -> bool {
        self.display().is_table_footer_group()
    }

    pub(crate) fn is_table_row_group_kind(&self) -> bool {
        self.display().is_table_row_group_kind()
    }

    pub(crate) fn is_table_row(&self) -> bool {
        self.display().is_table_row()
    }

    pub(crate) fn is_table_cell(&self) -> bool {
        self.display().is_table_cell()
    }

    pub(crate) fn is_table_column_group(&self) -> bool {
        self.display().is_table_column_group()
    }

    pub(crate) fn is_table_column(&self) -> bool {
        self.display().is_table_column()
    }

    pub(crate) fn is_table_caption(&self) -> bool {
        self.display().is_table_caption()
    }

    pub(crate) fn is_viewport(&self) -> bool {
        self.data().kind.get() == NodeKind::Viewport
    }

    pub(crate) fn document_in_quirks_mode(&self) -> bool {
        self.pass.document_in_quirks_mode
    }

    // https://quirks.spec.whatwg.org/#the-line-height-calculation-quirk
    // In quirks mode and limited-quirks mode, an inline box that matches the following conditions, must, for the
    // purpose of line height calculation, act as if the box had a line-height of zero.
    pub(crate) fn document_in_line_height_quirks_mode(&self) -> bool {
        self.pass.document_in_quirks_mode || self.pass.document_in_limited_quirks_mode
    }

    pub(crate) fn is_in_user_agent_shadow_tree(&self) -> bool {
        has_flag(self.data(), NodeFlag::IsInUserAgentShadowTree)
    }

    pub(crate) fn is_html_html_element(&self) -> bool {
        has_flag(self.data(), NodeFlag::IsHtmlHtmlElement)
    }

    pub(crate) fn is_html_body_element(&self) -> bool {
        has_flag(self.data(), NodeFlag::IsBody)
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#margin-collapsing-quirks
    // In quirks mode, any element with default margins that is the child of a body, td, or th element and has no
    // substantial previous siblings is expected to have a user-agent level style sheet rule that sets its
    // 'margin-block-start' property to zero.
    // AD-HOC: Instead of that rule and the three after it, which zero the margins of the children of body, td and th by
    //         their siblings, a quirks-mode body or table cell ignores the quirky margins that collapse into its own
    //         start or end, however deep in it they are, and keeps a margin an author sets. See
    //         https://github.com/whatwg/html/issues/10296.
    /// Whether the box is a quirks-mode body or table cell, which ignores the quirky margins of its contents that
    /// collapse into its own block-start or block-end.
    pub(crate) fn ignores_quirky_margins_at_its_edges(&self) -> bool {
        self.document_in_quirks_mode() && (self.is_html_body_element() || self.display().is_table_cell())
    }

    /// Whether the block-start margin of the box is a quirky one: one the user agent's style sheet gives an element
    /// with default margins.
    pub(crate) fn has_quirky_block_start_margin(&self) -> bool {
        use crate::css::style::bridge::element_construction_fact;
        self.has_quirky_margin(element_construction_fact::HAS_QUIRKY_BLOCK_START_MARGIN, true)
    }

    /// Whether the block-end margin of the box is a quirky one: one the user agent's style sheet gives a p element or
    /// an element laid out as preformatted text.
    pub(crate) fn has_quirky_block_end_margin(&self) -> bool {
        use crate::css::style::bridge::element_construction_fact;
        self.has_quirky_margin(element_construction_fact::HAS_QUIRKY_BLOCK_END_MARGIN, false)
    }

    fn has_quirky_margin(&self, construction_fact: u32, is_block_start: bool) -> bool {
        use crate::css::computed_value_types::user_agent_margin_side;
        use crate::css::css_enums::writing_mode;
        if !self.document_in_quirks_mode() {
            return false;
        }
        let Some(style) = self.computed_values_view_if_styled() else {
            return false;
        };
        // The user agent's margins are recorded by physical side, so the block-start and block-end sides are those the
        // box's writing mode puts there.
        let (block_start, block_end) = match style.writing_mode() {
            writing_mode::VERTICAL_RL | writing_mode::SIDEWAYS_RL => {
                (user_agent_margin_side::RIGHT, user_agent_margin_side::LEFT)
            }
            writing_mode::VERTICAL_LR | writing_mode::SIDEWAYS_LR => {
                (user_agent_margin_side::LEFT, user_agent_margin_side::RIGHT)
            }
            _ => (user_agent_margin_side::TOP, user_agent_margin_side::BOTTOM),
        };
        let side = if is_block_start { block_start } else { block_end };
        if style.user_agent_margin_sides() & side == 0 {
            return false;
        }
        let arena = self.pass.arena();
        arena.dom_node_style_node(self.node).is_some_and(|element| {
            arena.with_style_store(|engine| engine.element_construction_facts(element)) & construction_fact != 0
        })
    }
}

#[cfg(test)]
mod node_facts_tests {
    use crate::css::style::{NaturalSize, ReplacedContentInput};
    use crate::layout::CssPixels;
    use crate::layout::node_data::{NodeData, NodeFlag, NodeKind};

    fn data_with_kind(kind: NodeKind) -> NodeData {
        let mut data = NodeData::default();
        *data.kind.get_mut() = kind;
        data
    }

    #[test]
    fn child_policy_follows_kind_and_replaced_shadow_root_flag() {
        assert!(!super::node_can_have_children(&data_with_kind(NodeKind::BreakNode)));
        assert!(super::node_can_have_children(&data_with_kind(
            NodeKind::ListItemMarkerBox
        )));
        assert!(!super::node_can_have_children(&data_with_kind(NodeKind::ImageBox)));
        assert!(!super::node_can_have_children(&data_with_kind(
            NodeKind::NavigableContainerViewport
        )));
        assert!(super::node_can_have_children(&data_with_kind(NodeKind::SVGSVGBox)));
        assert!(super::node_can_have_children(&data_with_kind(NodeKind::BlockContainer)));
        assert!(super::node_can_have_children(&data_with_kind(NodeKind::InlineNode)));
        assert!(super::node_can_have_children(&data_with_kind(NodeKind::TextNode)));

        let mut media = data_with_kind(NodeKind::AudioBox);
        assert!(!super::node_can_have_children(&media));
        *media.flags.get_mut() = NodeFlag::ReplacedBoxCanHaveChildren as u32;
        assert!(super::node_can_have_children(&media));
        *media.kind.get_mut() = NodeKind::VideoBox;
        assert!(super::node_can_have_children(&media));
    }
    fn horizontal_style() -> super::ReplacedContentStyle {
        super::ReplacedContentStyle {
            size_contained: None,
            zero_advance: CssPixels::from_integer(8),
            average_advance: CssPixels::from_integer(8),
            maximum_advance: CssPixels::from_integer(8),
            line_height: CssPixels::from_integer(16),
            is_horizontal: true,
            appearance_is_none: false,
            field_sizing_is_content: false,
            zoom: 1.0,
        }
    }

    fn auto_content_size(facts: super::ReplacedContentFacts) -> Option<(i64, i64)> {
        let size = facts.auto_content_size;
        Some((i64::from(size.width?.to_int()), i64::from(size.height?.to_int())))
    }

    #[test]
    fn a_vertical_textarea_takes_its_columns_in_the_block_axis() {
        let input = ReplacedContentInput::TextArea { cols: 10, rows: 3 };
        let horizontal = super::replaced_content_facts(NodeKind::TextAreaBox, horizontal_style(), input);
        assert_eq!(auto_content_size(horizontal), Some((80, 48)));
        let vertical_style = super::ReplacedContentStyle {
            is_horizontal: false,
            ..horizontal_style()
        };
        let vertical = super::replaced_content_facts(NodeKind::TextAreaBox, vertical_style, input);
        assert_eq!(auto_content_size(vertical), Some((48, 80)));
    }

    #[test]
    fn a_text_entry_input_without_appearance_gets_a_default_preferred_size() {
        let input = ReplacedContentInput::Input {
            size: 20,
            is_text_entry: true,
            include_number_stepper: false,
            applies_middle_ellipsis: false,
            is_sized_by_its_fields: false,
        };
        let text_input = super::replaced_content_facts(NodeKind::TextInputBox, horizontal_style(), input);
        assert_eq!(auto_content_size(text_input), Some((160, 16)));
        assert!(text_input.default_preferred_width.is_none());

        let primitive_style = super::ReplacedContentStyle {
            appearance_is_none: true,
            ..horizontal_style()
        };
        let primitive = super::replaced_content_facts(NodeKind::BlockContainer, primitive_style, input);
        assert_eq!(auto_content_size(primitive), None);
        assert!(primitive.default_preferred_height.is_some());
        assert_eq!(primitive.default_preferred_width.map(|width| width.to_int()), Some(160));

        let checkbox_input = ReplacedContentInput::Input {
            size: 20,
            is_text_entry: false,
            include_number_stepper: false,
            applies_middle_ellipsis: false,
            is_sized_by_its_fields: false,
        };
        let checkbox = super::replaced_content_facts(NodeKind::BlockContainer, primitive_style, checkbox_input);
        assert!(checkbox.default_preferred_width.is_none());
        for kind in [NodeKind::CheckBox, NodeKind::RadioButton, NodeKind::BlockContainer] {
            for style in [horizontal_style(), primitive_style] {
                assert_eq!(
                    super::replaced_content_facts(kind, style, checkbox_input),
                    super::replaced_content_facts(kind, style, ReplacedContentInput::None),
                );
            }
        }
    }

    #[test]
    fn a_text_entry_input_caps_the_allowance_for_wide_glyphs() {
        let input = ReplacedContentInput::Input {
            size: 2,
            is_text_entry: true,
            include_number_stepper: false,
            applies_middle_ellipsis: false,
            is_sized_by_its_fields: false,
        };
        for (maximum_advance, expected_width) in [(11, 20), (12, 28), (100, 36)] {
            let style = super::ReplacedContentStyle {
                average_advance: CssPixels::from_integer(10),
                maximum_advance: CssPixels::from_integer(maximum_advance),
                ..horizontal_style()
            };
            let facts = super::replaced_content_facts(NodeKind::TextInputBox, style, input);
            assert_eq!(
                facts.auto_content_size.width,
                Some(CssPixels::from_integer(expected_width))
            );
        }
    }

    #[test]
    fn an_empty_canvas_has_no_aspect_ratio() {
        let empty = super::replaced_content_facts(
            NodeKind::CanvasBox,
            horizontal_style(),
            ReplacedContentInput::Canvas { width: 0, height: 150 },
        );
        assert_eq!(auto_content_size(empty), Some((0, 150)));
        assert!(empty.auto_content_size.aspect_ratio.is_none());
        let sized = super::replaced_content_facts(
            NodeKind::CanvasBox,
            horizontal_style(),
            ReplacedContentInput::Canvas {
                width: 300,
                height: 150,
            },
        );
        let aspect_ratio = sized
            .auto_content_size
            .aspect_ratio
            .expect("a sized canvas has an aspect ratio");
        assert_eq!(aspect_ratio.numerator.to_int(), 300);
        assert_eq!(aspect_ratio.denominator.to_int(), 150);
    }

    #[test]
    fn a_video_without_a_size_has_no_natural_size_and_containment_overrides_any() {
        let without_size = super::replaced_content_facts(
            NodeKind::VideoBox,
            horizontal_style(),
            ReplacedContentInput::NaturalSize(NaturalSize::default()),
        );
        assert!(without_size.auto_content_size.width.is_none() && without_size.auto_content_size.height.is_none());
        let contained_style = super::ReplacedContentStyle {
            size_contained: Some((Some(CssPixels::from_integer(5)), None)),
            ..horizontal_style()
        };
        let contained = super::replaced_content_facts(
            NodeKind::VideoBox,
            contained_style,
            ReplacedContentInput::NaturalSize(NaturalSize::default()),
        );
        assert_eq!(auto_content_size(contained), Some((5, 0)));
    }
}

/// The bottom edge of the margin box of the absolutely positioned box `id`, where no ancestor that clips its overflow cuts
/// it off. Only the chain of containing blocks from its own up to `root` or the viewport counts, as an ancestor that clips
/// its overflow clips no box whose containing block is outside it, and the root's overflow and that of the viewport are
/// those of the page itself.
fn bottom_edge_of_positioned_box(rows: &impl PaintRead, id: NodeSlotId, root: NodeSlotId) -> CssPixels {
    let border_box = crate::painting::paintable_geometry::page_first_fragment_border_box_rect(rows, id);
    let (margin, _, _) = crate::painting::paintable_geometry::unbroken_box_model(rows, id);
    let mut bottom = border_box.on_page().bottom() + margin.bottom;
    let mut ancestor = rows.node_containing_block_if_live(id);
    while let Some(containing_block) = ancestor {
        if containing_block == root || rows.node_kind_if_live(containing_block) == Some(NodeKind::Viewport) {
            break;
        }
        if rows.paintable_row_is_populated(containing_block)
            && rows
                .node_style_if_live(containing_block)
                .is_some_and(|style| style.overflow_y() != crate::css::css_enums::overflow::VISIBLE)
        {
            let padding_box =
                crate::painting::paintable_geometry::page_first_fragment_padding_box_rect(rows, containing_block);
            bottom = bottom.min(padding_box.on_page().bottom());
        }
        ancestor = rows.node_containing_block_if_live(containing_block);
    }
    bottom
}

/// The position of the box `id`, which is static for a text node.
fn position_of(rows: &impl PaintRead, id: NodeSlotId) -> Option<u8> {
    let row = rows.node(id)?;
    (!kind_is_text(row.kind())).then(|| node_position(row.style()))
}

/// Whether the box `id` is a fixed box that the viewport contains, or is in one.
fn is_in_viewport_fixed_box(rows: &impl PaintRead, id: NodeSlotId, root: NodeSlotId) -> bool {
    let mut ancestor = Some(id);
    while let Some(box_id) = ancestor.filter(|&box_id| box_id != root) {
        let containing_block = rows.node_containing_block_if_live(box_id);
        if position_of(rows, box_id) == Some(crate::css::css_enums::positioning::FIXED)
            && containing_block.is_some_and(|block| rows.node_kind_if_live(block) == Some(NodeKind::Viewport))
        {
            return true;
        }
        ancestor = containing_block;
    }
    false
}

/// Writes the size that the content of `document` asks for to `size` and returns true, for a page that is as big as its
/// content, as the popup of an extension is. Returns false if no layout measured it or the document element has no
/// committed box. The content is as wide as its max-content width at the last full layout, or as its positioned boxes
/// reach at that width, and as tall as it is at the width the page has. The layout of the document has to be up to date.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_size_of_content(
    document: EntryNode<'_>,
    size: &mut crate::layout::FfiCssPixelSize,
) -> bool {
    let (main_thread, document) = document.enter();
    let (Some(host), Some(document_element)) = (host_if_made(document), document_element(document)) else {
        return false;
    };
    let Some(width) = super::host_reads::read_arena(host, forced_read(), (), |arena, ()| arena.content_inline_size())
    else {
        return false;
    };
    let Some(root) = layout_node(&main_thread, host, document_element) else {
        return false;
    };
    let height = host.read_rows(forced_read(), true, |rows| {
        if !rows.paintable_row_is_populated(root) {
            return None;
        }

        // NB: The content's height is that of the document element's margin box, and of what overflows it, which is in
        //     the coordinates of the document as well. The viewport is not part of it, so that a page whose content
        //     shrinks asks for less.
        let border_box = crate::painting::paintable_geometry::page_first_fragment_border_box_rect(rows, root);
        let (margin, _, _) = crate::painting::paintable_geometry::unbroken_box_model(rows, root);
        let mut bottom = border_box.on_page().bottom() + margin.bottom;
        if let Some(overflow) = crate::painting::paintable_geometry::page_scrollable_overflow_rect(rows, root) {
            bottom = bottom.max(overflow.on_page().bottom());
        }

        // The overflow leaves out some absolutely positioned boxes, so the content reaches at least as far down as their
        // margin boxes do in the document, as far as they show. The width that layout measured has them already.
        rows.for_each_node_in_layout_subtree_in_pre_order_with_pruning(root, |id| {
            let position = position_of(rows, id);
            let is_absolutely_positioned = position == Some(crate::css::css_enums::positioning::ABSOLUTE)
                || position == Some(crate::css::css_enums::positioning::FIXED);
            // NB: A fixed box that the viewport contains is placed in the viewport, whose size this is to give, so
            //     neither it nor what it contains is part of the content, as in the document's scrollable overflow.
            if is_absolutely_positioned
                && rows.paintable_row_is_populated(id)
                && !is_in_viewport_fixed_box(rows, id, root)
            {
                bottom = bottom.max(bottom_edge_of_positioned_box(rows, id, root));
            }
            true
        });
        Some(bottom)
    });
    let Some(height) = height else {
        return false;
    };
    *size = crate::layout::FfiCssPixelSize { width, height };
    true
}

/// The natural size of the document's `<svg>` document element as its last layout negotiated it, unless it is what the
/// last call answered. The size is all absent if the document element is no `<svg>` with a box.
pub(crate) fn take_changed_document_svg_root_natural_size(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) -> Option<crate::painting::host::FfiNaturalSize> {
    super::host_reads::read_arena(host, read, (), |arena, ()| {
        arena.take_changed_document_svg_root_natural_size()
    })
    .map(Into::into)
}
