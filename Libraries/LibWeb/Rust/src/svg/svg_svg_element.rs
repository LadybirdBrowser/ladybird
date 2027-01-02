/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The ‘svg’ element, what its natural size is negotiated from, and its active SVG view.
//! https://svgwg.org/svg2-draft/struct.html#SVGElement

use crate::css::css_pixels::CssPixels;
use crate::css::property_metadata::property_id;
use crate::css::style::element_facts::is_document_element;
use crate::css::style_compute::absolutize_length;
use crate::css::style_value::StyleValueData;
use crate::dom::bindings::may_run_script_and_node as bindings_main_thread_and_node;
use crate::dom::element::{Element, as_element};
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::{attribute_in_no_namespace, in_quirks_mode};
use crate::layout::svg_formatting_context::{
    FfiSvgLengthValue, FfiSvgViewBox, SVG_LENGTH_KIND_LENGTH, SVG_LENGTH_KIND_MATH_FUNCTION,
    SVG_LENGTH_KIND_PERCENTAGE, SvgAttributeFacts,
};
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};
use crate::svg::attribute_parser::{
    SpatialFragment, ViewSpecification, parse_spatial_fragment, parse_view_specification,
};
use crate::svg::geometry::republish_attribute_facts;
use crate::svg::svg_element::shared_presentation_attribute_value;
use crate::svg::use_element::{decode_fragment_identifier, ensure_svg_svg_state, svg_svg_state};
use crate::svg::view_box::{specified_preserve_aspect_ratio, view_box_attribute, view_box_from};
use ak::Utf16StringUnits;
use core::cell::Cell;
use libsnapshot_rust::{SnapshotInParts, Writer};

/// The active SVG view of an svg element, its fallback view box for when it is used as an image, and its current
/// translate and scale, which the SVG extras of the element hold once it has had any of them.
pub(crate) struct ActiveSvgView {
    /// The view element of the active SVG view, if a view element gives it.
    pub(crate) view_element: NodeMember,
    /// What the fragment of the document's URL sets of the active SVG view without a view element.
    view_specification: Cell<ViewSpecification>,
    /// The fallback view box, as the width and height attributes resolved when they last changed.
    fallback_view_box_for_svg_as_image: Cell<Option<FfiSvgViewBox>>,
    /// The x and y coordinates of the current translate point object.
    current_translate: Cell<(f32, f32)>,
    current_scale: Cell<f32>,
}

impl Default for ActiveSvgView {
    fn default() -> Self {
        Self {
            view_element: NodeMember::null(),
            view_specification: Cell::default(),
            fallback_view_box_for_svg_as_image: Cell::new(None),
            current_translate: Cell::new((0.0, 0.0)),
            current_scale: Cell::new(1.0),
        }
    }
}

impl SnapshotInParts for ActiveSvgView {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        // SAFETY: The member is a field of the rare data of a live node, which keeps the node it names alive.
        let has_view_element = unsafe { NodeRef::from_member(&self.view_element) }.is_some();
        if has_view_element || self.view_specification.get() != ViewSpecification::default() {
            writer.refuse("a view of an svg element that the fragment of the URL names");
        }
        if self.current_translate.get() != (0.0, 0.0) || self.current_scale.get() != 1.0 {
            writer.refuse("an svg element that script has moved or zoomed");
        }
    }
}

/// A width or height attribute of an svg or symbol element, parsed as the CSS property of the same name.
fn viewport_size_attribute(element: Element<'_>, name: usize, property: u16) -> FfiSvgLengthValue {
    // NB: If the `width` attribute is an empty string, WebKit and Blink treat it as 100% while Firefox does not (the
    //     spec is unclear), so nothing distinguishes it from any other invalid value.
    let parsed = attribute_in_no_namespace(element, name).and_then(|value| {
        shared_presentation_attribute_value(in_quirks_mode(element), property, &code_units(value.units()))
    });
    let (value, kind, unit) = match parsed.as_deref() {
        Some(StyleValueData::Length { value, unit }) => (*value, SVG_LENGTH_KIND_LENGTH, *unit),
        Some(StyleValueData::Percentage { value }) => (*value, SVG_LENGTH_KIND_PERCENTAGE, 0),
        Some(StyleValueData::Calculated { .. }) => (0.0, SVG_LENGTH_KIND_MATH_FUNCTION, 0),
        _ => return FfiSvgLengthValue::default(),
    };
    FfiSvgLengthValue { value, kind, unit }
}

/// A width or height attribute of an svg element where it is a plain <length>.
fn length_attribute(element: Element<'_>, name: usize, property: u16) -> Option<(f64, u8)> {
    let length = viewport_size_attribute(element, name, property);
    (length.kind == SVG_LENGTH_KIND_LENGTH).then_some((length.value, length.unit))
}

/// Whether the view element `view` gives the active SVG view of `svg`.
pub(crate) fn is_active_view_of(view: NodeRef, svg: NodeRef) -> bool {
    // SAFETY: The member is a field of the rare data of a live node, which keeps the node it names alive.
    svg_svg_state(svg).and_then(|state| unsafe { NodeRef::from_member(&state.view_element) }) == Some(view)
}

/// The view specification of the active SVG view of `svg`. Only a document element has one, not an svg element that was
/// one and has moved.
fn active_view_specification(svg: NodeRef) -> ViewSpecification {
    svg_svg_state(svg)
        .filter(|_| svg.parent().is_some_and(NodeRef::is_document))
        .map_or_else(ViewSpecification::default, |view| view.view_specification.get())
}

/// The view box of the active SVG view of `svg`, which a view element or a view specification gives.
fn active_view_box_of_svg_view(main_thread: &MainThread<'_>, svg: NodeRef) -> Option<FfiSvgViewBox> {
    let view = svg_svg_state(svg)?;
    if let Some(view_box) = active_view_specification(svg).view_box {
        return Some(view_box_from(view_box));
    }
    // SAFETY: The member is a field of the rare data of a live node, which keeps the node it names alive.
    let view_element = unsafe { NodeRef::from_member(&view.view_element) }?;
    view_box_attribute(as_element(main_thread, view_element))
}

/// The alignment and meet-or-slice value of the active SVG view of `svg`, if it sets them.
fn preserve_aspect_ratio_of_svg_view(main_thread: &MainThread<'_>, svg: NodeRef) -> Option<(u8, u8)> {
    let view = svg_svg_state(svg)?;
    // SAFETY: The member is a field of the rare data of a live node, which keeps the node it names alive.
    if let Some(view_element) = unsafe { NodeRef::from_member(&view.view_element) } {
        return specified_preserve_aspect_ratio(as_element(main_thread, view_element));
    }
    active_view_specification(svg).preserve_aspect_ratio
}

/// The view box that shows the area of the image that `fragment` selects, unless it lies outside of the image.
/// https://www.w3.org/TR/media-frags/#error-media-spatial
fn view_box_of_spatial_fragment(
    main_thread: &mut MainThread<'_>,
    svg: NodeRef,
    fragment: SpatialFragment,
) -> Option<[f64; 4]> {
    let element = as_element(main_thread, svg);
    let width = length_attribute(element, ak::fly_string_raw!("width"), property_id::WIDTH);
    let height = length_attribute(element, ak::fly_string_raw!("height"), property_id::HEIGHT);
    let ratio = view_box_attribute(element)
        .filter(|view_box| view_box.width > 0.0 && view_box.height > 0.0)
        .map(|view_box| view_box.width / view_box.height);
    let own_width = width.and_then(|width| document_length_to_px(main_thread, svg.document(), width));
    let own_height = height.and_then(|height| document_length_to_px(main_thread, svg.document(), height));
    let size = match (own_width, own_height, ratio) {
        (Some(width), Some(height), _) => Some((width, height)),
        (Some(width), None, Some(ratio)) => Some((width, width / ratio)),
        (None, Some(height), Some(ratio)) => Some((height * ratio, height)),
        _ => None,
    };
    let [x, y, width, height] = fragment.area;
    if fragment.is_percentage {
        // https://drafts.csswg.org/css-images-3/#default-sizing
        // NB: An image without a size of its own has the default object size, or the largest one with its aspect ratio
        //     that fits into that. One that only has a width or a height takes the other one from the default object
        //     size.
        let (image_width, image_height) = size.unwrap_or_else(|| match ratio {
            Some(ratio) if ratio > 2.0 => (300.0, 300.0 / ratio),
            Some(ratio) => (150.0 * ratio, 150.0),
            None => (own_width.unwrap_or(300.0), own_height.unwrap_or(150.0)),
        });
        let (x_scale, y_scale) = (image_width / 100.0, image_height / 100.0);
        return Some([x * x_scale, y * y_scale, width * x_scale, height * y_scale]);
    }
    // NB: An axis in which the image has no size of its own has no bounds.
    let (image_width, image_height) =
        size.map_or((own_width, own_height), |(width, height)| (Some(width), Some(height)));
    let bound = |size: Option<f64>| size.filter(|size| *size > 0.0).unwrap_or(f64::INFINITY);
    let (image_width, image_height) = (bound(image_width), bound(image_height));
    (x < image_width && y < image_height).then(|| [x, y, width.min(image_width - x), height.min(image_height - y)])
}

/// The length that `length` resolves to in pixels where nothing but the document gives it a context.
fn document_length_to_px(main_thread: &mut MainThread<'_>, document: NodeRef, (value, unit): (f64, u8)) -> Option<f64> {
    // NB: Nothing in the document is a query container for the svg element, whose parent is the document.
    let context = crate::css::style_compute::length_context_of_document(main_thread, document);
    let length = absolutize_length(value, usize::from(unit), &context);
    length
        .handled
        .then(|| CssPixels::nearest_value_for(length.px).to_double())
}

// AD-HOC: This creates a fallback viewBox for SVGs used as images.
//         If the <svg> element has width and height, but no viewBox,
//         we fall back to a synthetic viewBox="0 0 width height".
fn update_fallback_view_box_for_svg_as_image(main_thread: &mut MainThread<'_>, svg: NodeRef) {
    let fallback_view_box = fallback_view_box_for_svg_as_image(main_thread, svg);
    if fallback_view_box.is_none() && svg_svg_state(svg).is_none() {
        return;
    }
    ensure_svg_svg_state(main_thread, svg)
        .fallback_view_box_for_svg_as_image
        .set(fallback_view_box);
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    svg: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: The fallback view box is resolved in the length context the document has as the width or height changes.
    let local_name = name.local_name().units();
    if local_name.eq_ignore_ascii_case("width") || local_name.eq_ignore_ascii_case("height") {
        update_fallback_view_box_for_svg_as_image(main_thread, svg);
    }
    // NB: The area that a media fragment selects depends on the size of the image.
    if matches!(
        name.local_name().raw_identity(),
        ak::fly_string_raw!("width") | ak::fly_string_raw!("height") | ak::fly_string_raw!("viewBox")
    ) && svg.parent().is_some_and(NodeRef::is_document)
    {
        update_active_view(main_thread, svg);
    }
}

fn fallback_view_box_for_svg_as_image(main_thread: &mut MainThread<'_>, svg: NodeRef) -> Option<FfiSvgViewBox> {
    let element = as_element(main_thread, svg);
    let width = length_attribute(element, ak::fly_string_raw!("width"), property_id::WIDTH);
    let height = length_attribute(element, ak::fly_string_raw!("height"), property_id::HEIGHT);
    let width = document_length_to_px(main_thread, svg.document(), width?)?;
    let height = document_length_to_px(main_thread, svg.document(), height?)?;
    (width > 0.0 && height > 0.0).then_some(FfiSvgViewBox {
        min_x: 0.0,
        min_y: 0.0,
        width,
        height,
    })
}

/// The view box of `svg` that its active SVG view, or else its ‘viewBox’, gives.
pub(crate) fn active_view_box(main_thread: &MainThread<'_>, svg: NodeRef) -> Option<FfiSvgViewBox> {
    if let Some(view_box) = active_view_box_of_svg_view(main_thread, svg) {
        return Some(view_box);
    }

    if let Some(view_box) = view_box_attribute(as_element(main_thread, svg)) {
        return Some(view_box);
    }

    // NOTE: If the parent is a document, we're an <svg> element used as an image.
    if svg.parent().is_some_and(NodeRef::is_document) {
        return svg_svg_state(svg).and_then(|state| state.fallback_view_box_for_svg_as_image.get());
    }

    None
}

// https://www.w3.org/TR/SVG2/coords.html#SizingSVGInCSS
fn view_box_natural_aspect_ratio(main_thread: &MainThread<'_>, svg_root: NodeRef) -> Option<(CssPixels, CssPixels)> {
    // 2. If an SVG View is active:
    if let Some(view_box) = active_view_box_of_svg_view(main_thread, svg_root) {
        // 1. let viewbox be the viewbox defined by the active SVG View
        // 2. return viewbox.width / viewbox.height
        if view_box.width != 0.0 && view_box.height != 0.0 {
            return Some((
                CssPixels::nearest_value_for(view_box.width / view_box.height),
                CssPixels::nearest_value_for(1.0),
            ));
        }

        return None;
    }

    // 3. If the ‘viewBox’ on the ‘svg’ element is correctly specified:
    if let Some(viewbox) = view_box_attribute(as_element(main_thread, svg_root)) {
        // 1. let viewbox be the viewbox defined by the ‘viewBox’ attribute on the ‘svg’ element
        // 2. return viewbox.width / viewbox.height
        let viewbox_width = CssPixels::nearest_value_for(viewbox.width);
        let viewbox_height = CssPixels::nearest_value_for(viewbox.height);
        if viewbox_width.raw_value() != 0 && viewbox_height.raw_value() != 0 {
            return Some((viewbox_width, viewbox_height));
        }

        return None;
    }

    // 4. return null
    None
}

/// Writes what sizes the viewport of the svg or symbol element `element` into `facts`: its width and height, and for an
/// svg element, the aspect ratio its active SVG view or viewBox gives it.
pub(crate) fn write_viewport_facts(main_thread: &MainThread<'_>, element: NodeRef, facts: &mut SvgAttributeFacts) {
    let is_svg = element.class_id() == NodeClassId::SVGSVGElement;
    if !is_svg && element.class_id() != NodeClassId::SVGSymbolElement {
        return;
    }
    let viewport = as_element(main_thread, element);
    let width = viewport_size_attribute(viewport, ak::fly_string_raw!("width"), property_id::WIDTH);
    let height = viewport_size_attribute(viewport, ak::fly_string_raw!("height"), property_id::HEIGHT);
    if width != FfiSvgLengthValue::default() || height != FfiSvgLengthValue::default() {
        facts.rarer_mut().viewport_width = width;
        facts.rarer_mut().viewport_height = height;
    }
    if !is_svg {
        return;
    }
    if let Some((numerator, denominator)) = view_box_natural_aspect_ratio(main_thread, element) {
        facts.rarer_mut().has_view_box_aspect_ratio = true;
        facts.rarer_mut().view_box_aspect_ratio_numerator = numerator;
        facts.rarer_mut().view_box_aspect_ratio_denominator = denominator;
    }
    if let Some((align, meet_or_slice)) = preserve_aspect_ratio_of_svg_view(main_thread, element) {
        facts.preserve_aspect_ratio_align = align;
        facts.preserve_aspect_ratio_meet_or_slice = meet_or_slice;
    }
    if let Some(active_view_box) = active_view_box(main_thread, element) {
        facts.rarer_mut().has_active_view_box = true;
        facts.rarer_mut().active_view_box = active_view_box;
    }
    if let Some(view) = svg_svg_state(element)
        && view.current_translate.get() != (0.0, 0.0)
    {
        let facts = facts.rarer_mut();
        (facts.current_translate_x, facts.current_translate_y) = view.current_translate.get();
    }
    // INTEROP: The current scale of an svg element in an HTML document has no effect in other engines.
    if is_document_element(element)
        && let Some(view) = svg_svg_state(element)
        && view.current_scale.get() != 1.0
    {
        facts.rarer_mut().current_scale = view.current_scale.get();
    }
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentTranslate
/// Whether the current translate point object of the svg element `svg` is writable, which it is only for the outermost
/// svg element.
pub fn current_translate_is_writable(cx: impl OnMainThread, svg: &NodeCell) -> bool {
    let (_, svg) = bindings_main_thread_and_node(cx, svg);
    crate::dom::svg_graphics_element::owner_svg_element(svg).is_none()
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentTranslate
/// Notes that the current translate point object of the svg element `svg` was modified to (`x`, `y`).
pub fn set_current_translate(cx: impl OnMainThread, svg: &NodeCell, x: f32, y: f32) {
    let (mut main_thread, svg) = bindings_main_thread_and_node(cx, svg);
    if svg_svg_state(svg).map_or((0.0, 0.0), |view| view.current_translate.get()) == (x, y) {
        return;
    }
    // Whenever the current translate point object is modified, the user agent must update the rendering.
    ensure_svg_svg_state(&mut main_thread, svg)
        .current_translate
        .set((x, y));
    current_view_changed(&mut main_thread, svg);
}

/// Has the layout of the svg element `svg` follow a change to its current translate or its current scale.
fn current_view_changed(main_thread: &mut MainThread<'_>, svg: NodeRef) {
    republish_attribute_facts(main_thread, svg);
    // NB: Layout makes the translate and the scale part of the viewport transform of the svg element's box.
    if let Some(style_node) = svg.style_node_id()
        && let Some(host) = svg.document_core().style_engine_host()
    {
        let marks = crate::layout::tree_update_marks::FfiBoxMarks {
            layout_update: true,
            ..Default::default()
        };
        crate::layout::tree_update_marks::queue_marks(
            host,
            crate::layout::tree_update_marks::MarkedBox::Node(Some(style_node)),
            marks,
        );
    }
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale
/// The current scale of the svg element `svg`, which is 1 for any but the outermost svg element.
pub fn current_scale(cx: impl OnMainThread, svg: &NodeCell) -> f32 {
    let (_, svg) = bindings_main_thread_and_node(cx, svg);
    if !has_current_scale(svg) {
        return 1.0;
    }
    svg_svg_state(svg).map_or(1.0, |view| view.current_scale.get())
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale
pub fn set_current_scale(cx: impl OnMainThread, svg: &NodeCell, scale: f32) {
    let (mut main_thread, svg) = bindings_main_thread_and_node(cx, svg);
    if !has_current_scale(svg) || svg_svg_state(svg).map_or(1.0, |view| view.current_scale.get()) == scale {
        return;
    }
    ensure_svg_svg_state(&mut main_thread, svg).current_scale.set(scale);
    current_view_changed(&mut main_thread, svg);
}

fn has_current_scale(svg: NodeRef) -> bool {
    svg.is_connected() && crate::dom::svg_graphics_element::owner_svg_element(svg).is_none()
}

// NB: The active view is the one input to the published attribute facts that no attribute of this element names, so
//     changing it republishes them.
fn set_active_view(
    main_thread: &mut MainThread<'_>,
    svg: NodeRef,
    view_element: Option<NodeRef>,
    view_specification: ViewSpecification,
) {
    let (current_view_element, current_view_specification) = svg_svg_state(svg).map_or_else(Default::default, |view| {
        // SAFETY: The member is a field of the rare data of a live node, which keeps the node it names alive.
        (
            unsafe { NodeRef::from_member(&view.view_element) },
            view.view_specification.get(),
        )
    });
    if current_view_element == view_element && current_view_specification == view_specification {
        return;
    }
    let view = ensure_svg_svg_state(main_thread, svg);
    view.view_element.set(view_element.map(NodeRef::pointer));
    view.view_specification.set(view_specification);
    republish_attribute_facts(main_thread, svg);
}

pub(crate) fn children_changed_steps(
    main_thread: &mut MayRunScript<'_>,
    svg: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    update_active_view(main_thread, svg);
}

/// Makes the view that the fragment of the document's URL gives the active SVG view of `svg`.
fn update_active_view(main_thread: &mut MainThread<'_>, svg: NodeRef) {
    // FIXME: Add support for the transform and zoomAndPan of a view specification.
    //        See: https://svgwg.org/svg2-draft/linking.html#LinksIntoSVG
    let url = svg.document().document_core().url.get();
    let Some(fragment) = url.fragment() else {
        set_active_view(main_thread, svg, None, ViewSpecification::default());
        return;
    };
    // NB: Only a view element can set the view of an svg element inside of another.
    let is_document_element = svg.parent().is_some_and(NodeRef::is_document);
    let decoded_fragment = decode_fragment_identifier(fragment);
    if is_document_element
        && let Some(spatial_fragment) = parse_spatial_fragment(fragment)
        && !decoded_fragment
            .iter()
            .copied()
            .take(8)
            .eq(b"svgView(".iter().copied().map(u16::from))
        && let Some(view_box) = view_box_of_spatial_fragment(main_thread, svg, spatial_fragment)
    {
        let view_specification = ViewSpecification {
            view_box: Some(view_box),
            preserve_aspect_ratio: None,
        };
        set_active_view(main_thread, svg, None, view_specification);
        return;
    }
    if is_document_element && let Some(view_specification) = parse_view_specification(&decoded_fragment) {
        set_active_view(main_thread, svg, None, view_specification);
        return;
    }
    let referenced_element = get_an_element_by_id(svg, Utf16StringUnits::Utf16(&decoded_fragment));
    if let Some(view_element) = referenced_element.filter(|node| node.class_id() == NodeClassId::SVGViewElement) {
        set_active_view(main_thread, svg, Some(view_element), ViewSpecification::default());
        return;
    }
    set_active_view(main_thread, svg, None, ViewSpecification::default());
}
