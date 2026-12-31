/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;

use ak::{Utf16FlyString, Utf16String};
use libgfx_rust::FloatRect;

use crate::animations::animation::AnimationKind;
use crate::animations::ffi::element_tree_order;
use crate::css::absolutize::{
    AbsolutizationContext, Absolutized, ElementFacts, absolutize, absolutize_with_element_facts,
};
use crate::css::calc::resolve_calculated_number_without_context;
use crate::css::parser::value_parser::parse_svg_presentation_attribute_as_css_type;
use crate::css::property_metadata::{property_id, property_id_from_name};
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style::StyleRecordView;
use crate::css::style::arrivals::has_associated_animations;
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::sheet_input;
use crate::css::style::style_computer::compute_style_for_animation_commit;
use crate::css::style::style_update;
pub use crate::css::style_compute::length_unit_is_container_relative;
use crate::css::style_compute::{
    FfiLengthResolutionContext, absolute_length_to_px, absolutize_length, value_is_computationally_independent,
};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::table_group_builder::length_px_unrounded;
use crate::css::typed_om::{DimensionType, dimension_for_unit, serialize_a_number_with_six_fraction_digits};
use crate::css::value_codes::{VALUE_TYPE_LENGTH_PERCENTAGE, VALUE_TYPE_NUMBER};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings::may_run_script_and_node;
use crate::dom::cssom_view::{forced_read, host_of, layout_node};
use crate::dom::document::{self, UpdateLayoutReason};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::svg_graphics_element::owner_svg_element;
use crate::html::navigable_container::node_navigable;
use crate::layout::svg_formatting_context::SvgGeometry;
use crate::painting::paint_read::GeometryRead as _;
use crate::painting::paintable_geometry::committed_svg_geometry;
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};
use crate::svg::svg_svg_element::active_view_box;

pub type CssLengthValue = RetainedStyleValueData;

#[derive(Clone, Copy, PartialEq)]
pub enum LengthValue {
    Number(f64),
    Length { value: f64, unit: u8 },
    Percentage(f64),
}

impl LengthValue {
    pub fn from_style_value(value: &CssLengthValue) -> Option<Self> {
        match *value.data() {
            StyleValueData::Number { value } => Some(Self::Number(value)),
            StyleValueData::Percentage { value } => Some(Self::Percentage(value)),
            StyleValueData::Length { value, unit } => Some(Self::Length { value, unit }),
            _ => None,
        }
    }

    pub fn is_negative(self) -> bool {
        match self {
            Self::Number(value) | Self::Length { value, .. } | Self::Percentage(value) => value < 0.0,
        }
    }

    pub fn to_style_value(self) -> CssLengthValue {
        RetainedStyleValueData::from_owned(match self {
            Self::Number(value) => StyleValueData::Number { value },
            Self::Length { value, unit } => StyleValueData::Length { value, unit },
            Self::Percentage(value) => StyleValueData::Percentage { value },
        })
    }

    pub fn serialize(self) -> ak::Utf16String {
        let (value, suffix) = match self {
            Self::Number(value) => (value, ""),
            Self::Length { value, unit } => (value, length_unit_name(unit)),
            Self::Percentage(value) => (value, "%"),
        };
        let mut string = String::new();
        // NB: The reflected attribute is parsed back into the length, so it keeps the precision of six fraction
        //     digits.
        serialize_a_number_with_six_fraction_digits(&mut string, value);
        string.push_str(suffix);
        ak::Utf16String::from_utf8(&string)
    }
}

pub fn length_unit_name(unit: u8) -> &'static str {
    DimensionType::Length.unit_name(unit)
}

pub fn length_unit(name: &str) -> u8 {
    let Some((DimensionType::Length, unit)) = dimension_for_unit(name) else {
        unreachable!("{name} is a length unit");
    };
    unit
}

pub fn parse_css_length_value(value: &[u16]) -> Option<CssLengthValue> {
    // https://svgwg.org/svg2-draft/types.html#presentation-attribute-css-value
    // When a presentation attribute defined using the CSS Value Definition Syntax is parsed, this is done as follows:
    // Replace all instances of <length-percentage> in grammar with [<length-percentage> | <number>].
    // FIXME: This is implemented by the parser for <length> but is incomplete as it only supports literal numbers and
    //        immediately converts them to the equivalent length value in pixels (we should support all <number> values,
    //        including math and tree-counting functions) so we implement this again here until that is fixed.

    parse_svg_presentation_attribute_as_css_type(&[VALUE_TYPE_NUMBER, VALUE_TYPE_LENGTH_PERCENTAGE], value)
        .map(RetainedStyleValueData::from_arc)
}

pub fn serialize_for_reparse(value: &CssLengthValue) -> ak::Utf16String {
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, value.data(), SerializationMode::NormalForReparse);
    sink.into_utf16_string()
}

pub fn resolve_without_element(value: &CssLengthValue, percentage_basis: f64) -> Option<f64> {
    // NB: Font-relative and container-relative lengths are not computationally independent; viewport relative lengths
    //     are but we still can't resolve them without an element.
    if value_is_computationally_independent(value.data()) != Some(true) {
        return None;
    }

    // NB: We pass a bogus context and check if absolutization depends on viewport metrics.
    let length = FfiLengthResolutionContext::default();
    let context = AbsolutizationContext {
        length: &length,
        scheme: None,
        resolved_viewport_relative_length: Cell::new(false),
        tree_counting: None,
        random_base_values: &[],
        document_base_url: &[],
        style_sheet_resource_context: None,
        current_color: None,
    };
    let absolutized = absolutize(value.data(), &context);
    if context.resolved_viewport_relative_length.get() {
        return None;
    }

    absolutized_value_to_px(value, absolutized, percentage_basis)
}

/// The value in pixels against the style that `element` holds, which is up to date.
pub fn resolve_for_element(
    cx: impl OnMainThread,
    element: &NodeCell,
    value: &CssLengthValue,
    percentage_basis: f64,
) -> Option<f64> {
    let mut facts = ElementFacts::of_script_call(cx, element);
    let (length, _) = facts.length_resolution_context_and_color_scheme();
    let absolutized = absolutize_with_element_facts(value.data(), &length, None, &[], Some(&facts));
    absolutized_value_to_px(value, absolutized, percentage_basis)
}

fn absolutized_value_to_px(
    value: &CssLengthValue,
    absolutized: Option<Absolutized>,
    percentage_basis: f64,
) -> Option<f64> {
    let absolutized = match &absolutized {
        Some(Absolutized::Changed(absolutized)) => absolutized.data(),
        Some(Absolutized::Unchanged) | None => value.data(),
    };

    // AD-HOC: We handle literal numbers in step two but tree counting functions (which absolutize to numbers) and
    //         calculated values that resolve to numbers haven't been handled yet.
    if let StyleValueData::Number { value } = absolutized {
        return Some(*value);
    }
    resolve_calculated_number_without_context(absolutized)
        .or_else(|| length_px_unrounded(absolutized, Some(percentage_basis)))
}

pub fn px_per_absolute_length_unit(unit: u8) -> Option<f64> {
    absolute_length_to_px(1.0, unit)
}

/// How many pixels the unit, which is not relative to a query container, is for `element`, whose style is up to date.
pub fn px_per_length_unit(cx: impl OnMainThread, element: &NodeCell, unit: u8) -> Option<f64> {
    let (length, _) = ElementFacts::of_script_call(cx, element).length_resolution_context_and_color_scheme();
    let absolutized = absolutize_length(1.0, usize::from(unit), &length);
    absolutized.handled.then_some(absolutized.px)
}

/// Brings the style of `element` up to date for a length to resolve against it, and with `update_layout` the layout of its
/// query containers. Answers whether there is one for the element.
pub fn update_style_for_element(cx: impl OnMainThread, element: &NodeCell, update_layout: bool) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    // AD-HOC: Other browsers also do this for disconnected elements
    // FIXME: An element of a document without a navigable holds no style, so we bail on that too which is incorrect
    if !element.is_connected() || node_navigable(element).is_none() {
        return false;
    }

    style_update::update_style_for_element(
        &mut main_thread,
        AbstractElement::of_element(element),
        FfiStyleUpdateMode::OnlyIfNeeded,
    );

    // NB: Update layout so any container query units are resolved correctly.
    if update_layout {
        document::update_layout(&mut main_thread, element.document(), UpdateLayoutReason::SVGLengthValue);
    }
    true
}

/// Brings the layout up to date that [`viewport_size`] reads.
pub(crate) fn update_layout_for_viewport_size(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    reason: UpdateLayoutReason,
) {
    document::update_layout(main_thread, element.document(), reason);
    // NB: The viewport may be in contents that an element skips, which are only laid out for a read of what is in them.
    document::update_layout_if_needed_for_node(main_thread, element, reason);
    if let Some(viewport_element) = owner_svg_element(element) {
        document::update_layout_if_needed_for_node(main_thread, viewport_element, reason);
    }
}

fn committed_geometry(main_thread: &MainThread<'_>, element: NodeRef) -> Option<SvgGeometry> {
    // NB: A disconnected element may have stale layout objects from before it was removed.
    if !element.is_connected() {
        return None;
    }
    let host = host_of(main_thread, element)?;
    let row = layout_node(main_thread, host, element)?;
    host.read_rows(forced_read(), false, |rows| {
        rows.paintable_row_is_populated(row)
            .then(|| committed_svg_geometry(rows, row))?
    })
}

/// The width and the height of the SVG viewport that the percentages of the lengths of `element` resolve against.
pub(crate) fn viewport_size(main_thread: &MainThread<'_>, element: NodeRef) -> (f64, f64) {
    let size_of = |rect: FloatRect| (f64::from(rect.width), f64::from(rect.height));

    // NB: Layout committed the SVG viewport that a rendered element's own lengths resolve against. An outermost svg
    //     element resolves against its own size, irrespective of its viewBox.
    if let Some(geometry) = committed_geometry(main_thread, element) {
        return size_of(geometry.viewport_user_rect);
    }

    // An element without geometry resolves against the SVG viewport that its nearest svg ancestor establishes.
    let Some(viewport_element) = owner_svg_element(element) else {
        return (0.0, 0.0);
    };
    if let Some(geometry) = committed_geometry(main_thread, viewport_element)
        && geometry.establishes_viewport
    {
        return size_of(geometry.established_viewport_user_rect);
    }
    active_view_box(main_thread, viewport_element)
        .filter(|view_box| view_box.width > 0.0 && view_box.height > 0.0)
        .map_or((0.0, 0.0), |view_box| (view_box.width, view_box.height))
}

/// The width and the height of the SVG viewport of `element`, laid out first.
pub fn up_to_date_viewport_size(cx: impl OnMainThread, element: &NodeCell) -> (f64, f64) {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    // NB: Make sure the SVG layout is up to date so the viewport size is up to date.
    update_layout_for_viewport_size(&mut main_thread, element, UpdateLayoutReason::SVGLengthValue);
    viewport_size(&main_thread, element)
}

/// What the SMIL animations of `element` give the length attribute `name`, which CSS presents as a property, or none
/// where they do not animate it.
pub fn animated_length(cx: impl OnMainThread, element: &NodeCell, name: &Utf16FlyString) -> Option<Utf16String> {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    if !has_associated_animations(element) {
        return None;
    }
    let property = property_id_from_name(&Utf16String::from(name).to_utf16())?;
    let document = element.document();
    style_update::update_style(&mut main_thread, document);
    let target = AbstractElement::of_element(element);
    let record = target.held_style(&main_thread)?;
    let style = StyleRecordView::of_host_record(&record);

    // NB: The size attributes on use are independent of CSS. Their animation can be active even if an
    //     important declaration wins the cascade or the sampled length is identical to the CSS value.
    let is_use_size = matches!(property, property_id::WIDTH | property_id::HEIGHT)
        && element.class_id().is_a(NodeClassId::SVGUseElement);
    let animated_value = style.animated_overlay.and_then(|overlay| overlay.get(property));
    if !is_use_size && (animated_value.is_none() || style.longhands().is_important(property)) {
        return None;
    }

    let animations = element.element_animations_pointer()?;
    // SAFETY: The element is live, and nothing else holds a reference to its lists.
    let animations = unsafe { &mut *animations.as_ptr() };
    animations.sort_in_composite_order(&mut element_tree_order());
    let animations = animations.associated();
    let smil_effects: Vec<_> = animations
        .iter()
        .map(|animation| animation.borrow())
        .filter(|animation| matches!(animation.kind(), AnimationKind::Smil { .. }))
        .filter_map(|animation| animation.effect().cloned())
        .collect();
    if smil_effects.is_empty() {
        return None;
    }
    let serialized = |value: &RetainedStyleValueData| value.serialize(SerializationMode::Normal as u8);
    if let Some(animated_value) = animated_value
        && smil_effects.len() == animations.len()
    {
        return Some(serialized(&animated_value.value));
    }

    let host = sheet_input::host_of(document);
    let read = host.begun_read_of_script_call(forced_read());
    let sample = compute_style_for_animation_commit(&mut main_thread, host, read, target, &smil_effects);
    sample.animated_value(property).map(serialized)
}
