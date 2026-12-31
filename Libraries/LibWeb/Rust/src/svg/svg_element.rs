/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2023, Preston Taylor <95388976+PrestonLTaylor@users.noreply.github.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state and the steps that every SVG element has, which run before those of its own class.
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGElement

use crate::css::parser::positions_shapes_parser::path_value;
use crate::css::parser::value_parser::parse_attribute_as_css_value;
use crate::css::property_metadata::property_id;
use crate::css::style::document_style::presentation_attribute_style_changed;
use crate::css::style::pipeline::Record;
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::element::{Element, as_element};
use crate::dom::element_steps::{ChildrenChangeKind, PresentationalHints};
use crate::dom::entry_node::{EntryNode, LentNode};
use crate::dom::event_handlers::global_event_handler_attribute_change_steps;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::language::parent_or_shadow_host_element;
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, set_needs_layout_tree_update};
use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_OPEN_HAS_HAD_SVG_PAINT_RESOURCE;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::editing::document_editing::WeakNode;
use crate::fast_hash::FastMap;
use crate::html::html_or_svg_element;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::in_quirks_mode;
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use crate::svg::animation::matrix_value;
use crate::svg::attribute_parser::parse_svg_transform_matrix;
use crate::svg::geometry::republish_attribute_facts;
use crate::svg::path_parser::parse_utf16_path;
use crate::svg::use_element;
use ak::Utf16StringUnits;
use core::cell::{OnceCell, RefCell};
use std::collections::HashMap;

unsafe extern "C" {
    /// Has the changed presentation attribute style of the connected `element` published.
    /// Notes that what the paint servers and the filters of `document` describe may have changed.
    fn web_svg_note_paint_resources_changed(document: RawNodeRef);
    /// Has `document` painted again without a resource element that left it.
    fn web_svg_resource_element_removed(document: RawNodeRef);
    /// Has the clip that `element` takes from a clip path worked out again.
    #[expect(improper_ctypes, reason = "C++ holds the read opaque, by pointer")]
    fn web_svg_schedule_clip_update(read: &BegunRead, element: RawNodeRef);
}

/// What an SVG element keeps after the prefix of DOM::Element.
#[derive(Default)]
pub(crate) struct SvgElementState {
    /// The properties that the presentation attributes set, from the first time something asks for them.
    presentation_attribute_style: RefCell<Option<Vec<(u16, StyleValueArc)>>>,
    /// The elements whose layout subtrees hold a resource box built from this element.
    // NB: Behind a pointer, as only the few elements that resource boxes are built from ever have any.
    resource_box_referencing_elements: OnceCell<Box<RefCell<Vec<WeakNode>>>>,
}

crate::dom::trace::fields_without_cells!(SvgElementState);

fn state(element: &NodeRef) -> &SvgElementState {
    element.svg_element_state().expect("an SVG element has its state")
}

/// The property that the attribute whose qualified name is `name` sets on an element of the class `class`, if it is a
/// presentation attribute there.
/// https://svgwg.org/svg2-draft/styling.html#PresentationAttributes
pub(super) fn presentation_attribute_property(class: NodeClassId, name: usize) -> Option<u16> {
    let is_ellipse_or_circle = matches!(class, NodeClassId::SVGCircleElement | NodeClassId::SVGEllipseElement);
    let is_ellipse_or_rect = matches!(class, NodeClassId::SVGEllipseElement | NodeClassId::SVGRectElement);
    let is_gradient = class.is_a(NodeClassId::SVGGradientElement);
    let is_pattern = class == NodeClassId::SVGPatternElement;
    let has_size_presentation_attributes = matches!(
        class,
        NodeClassId::SVGForeignObjectElement
            | NodeClassId::SVGImageElement
            | NodeClassId::SVGRectElement
            | NodeClassId::SVGSVGElement
            | NodeClassId::SVGSymbolElement
    );
    // INTEROP: On use, width and height size the instance root without setting CSS properties on the host.
    let is_positioned = has_size_presentation_attributes || class == NodeClassId::SVGUseElement;
    let (property, applies) = match name {
        ak::fly_string_raw!("fill") => (property_id::FILL, !class.is_a(NodeClassId::SVGAnimationElement)),
        ak::fly_string_raw!("alignment-baseline") => (property_id::ALIGNMENT_BASELINE, true),
        ak::fly_string_raw!("baseline-shift") => (property_id::BASELINE_SHIFT, true),
        ak::fly_string_raw!("clip") => (property_id::CLIP, true),
        ak::fly_string_raw!("clip-path") => (property_id::CLIP_PATH, true),
        ak::fly_string_raw!("clip-rule") => (property_id::CLIP_RULE, true),
        ak::fly_string_raw!("color") => (property_id::COLOR, true),
        ak::fly_string_raw!("color-interpolation") => (property_id::COLOR_INTERPOLATION, true),
        ak::fly_string_raw!("color-interpolation-filters") => (property_id::COLOR_INTERPOLATION_FILTERS, true),
        ak::fly_string_raw!("cursor") => (property_id::CURSOR, true),
        ak::fly_string_raw!("cx") => (property_id::CX, is_ellipse_or_circle),
        ak::fly_string_raw!("cy") => (property_id::CY, is_ellipse_or_circle),
        ak::fly_string_raw!("d") => (property_id::D, class == NodeClassId::SVGPathElement),
        ak::fly_string_raw!("direction") => (property_id::DIRECTION, true),
        ak::fly_string_raw!("display") => (property_id::DISPLAY, true),
        ak::fly_string_raw!("dominant-baseline") => (property_id::DOMINANT_BASELINE, true),
        ak::fly_string_raw!("fill-opacity") => (property_id::FILL_OPACITY, true),
        ak::fly_string_raw!("fill-rule") => (property_id::FILL_RULE, true),
        ak::fly_string_raw!("filter") => (property_id::FILTER, true),
        ak::fly_string_raw!("flood-color") => (property_id::FLOOD_COLOR, true),
        ak::fly_string_raw!("flood-opacity") => (property_id::FLOOD_OPACITY, true),
        ak::fly_string_raw!("font-family") => (property_id::FONT_FAMILY, true),
        ak::fly_string_raw!("font-size") => (property_id::FONT_SIZE, true),
        ak::fly_string_raw!("font-size-adjust") => (property_id::FONT_SIZE_ADJUST, true),
        ak::fly_string_raw!("font-style") => (property_id::FONT_STYLE, true),
        ak::fly_string_raw!("font-variant") => (property_id::FONT_VARIANT, true),
        ak::fly_string_raw!("font-weight") => (property_id::FONT_WEIGHT, true),
        ak::fly_string_raw!("font-stretch") => (property_id::FONT_WIDTH, true),
        ak::fly_string_raw!("height") => (property_id::HEIGHT, has_size_presentation_attributes),
        ak::fly_string_raw!("image-rendering") => (property_id::IMAGE_RENDERING, true),
        ak::fly_string_raw!("letter-spacing") => (property_id::LETTER_SPACING, true),
        ak::fly_string_raw!("marker-end") => (property_id::MARKER_END, true),
        ak::fly_string_raw!("marker-mid") => (property_id::MARKER_MID, true),
        ak::fly_string_raw!("marker-start") => (property_id::MARKER_START, true),
        ak::fly_string_raw!("mask") => (property_id::MASK, true),
        ak::fly_string_raw!("mask-type") => (property_id::MASK_TYPE, true),
        ak::fly_string_raw!("opacity") => (property_id::OPACITY, true),
        ak::fly_string_raw!("overflow") => (property_id::OVERFLOW, true),
        ak::fly_string_raw!("paint-order") => (property_id::PAINT_ORDER, true),
        ak::fly_string_raw!("pointer-events") => (property_id::POINTER_EVENTS, true),
        ak::fly_string_raw!("r") => (property_id::R, class == NodeClassId::SVGCircleElement),
        ak::fly_string_raw!("rx") => (property_id::RX, is_ellipse_or_rect),
        ak::fly_string_raw!("ry") => (property_id::RY, is_ellipse_or_rect),
        ak::fly_string_raw!("shape-rendering") => (property_id::SHAPE_RENDERING, true),
        ak::fly_string_raw!("stop-color") => (property_id::STOP_COLOR, true),
        ak::fly_string_raw!("stop-opacity") => (property_id::STOP_OPACITY, true),
        // FIXME: The `stroke` attribute and CSS `stroke` property are not the same! But our support is limited enough
        //        that they are equivalent for now.
        ak::fly_string_raw!("stroke") => (property_id::STROKE, true),
        ak::fly_string_raw!("stroke-dasharray") => (property_id::STROKE_DASHARRAY, true),
        ak::fly_string_raw!("stroke-dashoffset") => (property_id::STROKE_DASHOFFSET, true),
        ak::fly_string_raw!("stroke-linecap") => (property_id::STROKE_LINECAP, true),
        ak::fly_string_raw!("stroke-linejoin") => (property_id::STROKE_LINEJOIN, true),
        ak::fly_string_raw!("stroke-miterlimit") => (property_id::STROKE_MITERLIMIT, true),
        ak::fly_string_raw!("stroke-opacity") => (property_id::STROKE_OPACITY, true),
        ak::fly_string_raw!("stroke-width") => (property_id::STROKE_WIDTH, true),
        ak::fly_string_raw!("vector-effect") => (property_id::VECTOR_EFFECT, true),
        ak::fly_string_raw!("text-anchor") => (property_id::TEXT_ANCHOR, true),
        ak::fly_string_raw!("text-decoration") => (property_id::TEXT_DECORATION, true),
        ak::fly_string_raw!("text-rendering") => (property_id::TEXT_RENDERING, true),
        ak::fly_string_raw!("text-overflow") => (property_id::TEXT_OVERFLOW, true),
        // INTEROP: mask and view derive from SVGGraphicsElement internally, but browsers ignore
        //          their transform attribute.
        ak::fly_string_raw!("transform") => (
            property_id::TRANSFORM,
            class.is_a(NodeClassId::SVGGraphicsElement)
                && !matches!(class, NodeClassId::SVGMaskElement | NodeClassId::SVGViewElement),
        ),
        ak::fly_string_raw!("gradientTransform") => (property_id::TRANSFORM, is_gradient),
        ak::fly_string_raw!("patternTransform") => (property_id::TRANSFORM, is_pattern),
        ak::fly_string_raw!("transform-origin") => (property_id::TRANSFORM_ORIGIN, true),
        ak::fly_string_raw!("unicode-bidi") => (property_id::UNICODE_BIDI, true),
        ak::fly_string_raw!("visibility") => (property_id::VISIBILITY, true),
        ak::fly_string_raw!("white-space") => (property_id::WHITE_SPACE, true),
        ak::fly_string_raw!("width") => (property_id::WIDTH, has_size_presentation_attributes),
        ak::fly_string_raw!("word-spacing") => (property_id::WORD_SPACING, true),
        ak::fly_string_raw!("writing-mode") => (property_id::WRITING_MODE, true),
        ak::fly_string_raw!("x") => (property_id::X, is_positioned),
        ak::fly_string_raw!("y") => (property_id::Y, is_positioned),
        _ => return None,
    };
    applies.then_some(property)
}

const MAXIMUM_PARSED_VALUES: usize = 4096;
const MAXIMUM_LENGTH_OF_KEPT_VALUE: usize = 256;

/// What each text of an attribute parses to, which is nothing if it is invalid.
// NB: The page picks the texts, so the hasher is seeded.
type ValuesByText = HashMap<Box<[u16]>, Option<StyleValueArc>, foldhash::quality::RandomState>;

#[derive(Default)]
struct ParsedValues {
    /// By the property and whether the document is in quirks mode.
    by_property: FastMap<(u16, bool), ValuesByText>,
    count: usize,
}

thread_local! {
    static PARSED_VALUES: RefCell<ParsedValues> = RefCell::default();
}

/// As parse_presentation_attribute(), sharing the value with the other attributes that hold the same.
// OPTIMIZATION: Every copy of an icon repeats its presentation attributes.
pub(super) fn shared_presentation_attribute_value(quirks: bool, property: u16, value: &[u16]) -> Option<StyleValueArc> {
    // NB: A CSS function may parse differently in another document of the same mode.
    let depends_on_document =
        !matches!(property, property_id::D | property_id::TRANSFORM) && value.contains(&u16::from(b'('));
    if value.len() > MAXIMUM_LENGTH_OF_KEPT_VALUE || depends_on_document {
        return parse_presentation_attribute(quirks, property, value);
    }
    let kept = PARSED_VALUES.with_borrow(|values| {
        values
            .by_property
            .get(&(property, quirks))
            .and_then(|by_value| by_value.get(value))
            .cloned()
    });
    if let Some(parsed) = kept {
        return parsed;
    }
    let parsed = parse_presentation_attribute(quirks, property, value);
    PARSED_VALUES.with_borrow_mut(|values| {
        // NB: A page that generates its attributes would grow this without bound.
        if values.count >= MAXIMUM_PARSED_VALUES {
            *values = ParsedValues::default();
        }
        values.count += 1;
        values
            .by_property
            .entry((property, quirks))
            .or_default()
            .insert(value.into(), parsed.clone());
    });
    parsed
}

/// The value that `value`, the value of a presentation attribute for `property`, parses to, if it is valid.
pub(crate) fn parse_presentation_attribute(quirks: bool, property: u16, value: &[u16]) -> Option<StyleValueArc> {
    // NB: The d attribute is raw SVG path data, rather than a CSS path() function.
    if property == property_id::D {
        return parse_utf16_path(value, true)
            .and_then(|path| path_value(path, 0))
            .map(StyleValueArc::new);
    }
    // NB: The CSS transform property does not accept the SVG transform list grammar, but as in CSS, an empty value is
    //     invalid.
    if property == property_id::TRANSFORM {
        return parse_svg_transform_matrix(Utf16StringUnits::Utf16(value)).map(matrix_value);
    }
    parse_attribute_as_css_value(quirks, true, property, value)
}

pub(crate) fn is_presentational_hint(element: Element<'_>, name: usize) -> bool {
    presentation_attribute_property(element.node().class_id(), name).is_some()
}

/// Borrows the properties that the presentation attributes of the element set, in attribute order.
pub(crate) fn with_presentation_attribute_style<R>(
    element: Element<'_>,
    read: impl FnOnce(&[(u16, StyleValueArc)]) -> R,
) -> R {
    let node = NodeRef::from(element.node());
    let mut style = state(&node).presentation_attribute_style.borrow_mut();
    let style = style.get_or_insert_with(|| {
        let class = node.class_id();
        let quirks = in_quirks_mode(element);
        element
            .attributes()
            .iter()
            .filter(|attribute| attribute.name().namespace().is_none())
            .filter_map(|attribute| {
                let property = presentation_attribute_property(class, attribute.name().as_string().raw_identity())?;
                let value = code_units(attribute.value().units());
                Some((property, shared_presentation_attribute_value(quirks, property, &value)?))
            })
            .collect()
    });
    read(style)
}

/// Appends the properties that the presentation attributes of `element` set to `hints`.
pub(crate) fn presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    with_presentation_attribute_style(element, |style| {
        for (property, value) in style {
            hints.set(*property, value.clone());
        }
    });
}

/// Sets the property that the attribute `name` of `element` sets to what its new value parses to, if the element's
/// presentation attribute style was asked for before. Answers whether that changed the style.
fn update_presentation_attribute_style(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
) -> bool {
    let mut style = state(&element).presentation_attribute_style.borrow_mut();
    let Some(style) = style.as_mut() else {
        return false;
    };
    let Some(property) = presentation_attribute_property(element.class_id(), name.local_name().raw_identity()) else {
        return false;
    };
    let quirks = in_quirks_mode(as_element(main_thread, element));
    let value = changed_attribute_value(main_thread, element, name, |value| code_units(value.units()))
        .and_then(|value| shared_presentation_attribute_value(quirks, property, &value));
    let existing = style.iter().position(|(existing, _)| *existing == property);
    match (value, existing) {
        (Some(value), Some(index)) => {
            if style[index].1 == value {
                return false;
            }
            style[index].1 = value;
        }
        (Some(value), None) => {
            style.push((property, value));
        }
        (None, Some(index)) => {
            style.remove(index);
        }
        (None, None) => return false,
    }
    true
}

/// The part of the attribute change steps that runs before the style engine hears of the change.
pub(crate) fn attribute_change_steps_before_base(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    value_changed: bool,
) {
    if value_changed
        && name.namespace().is_none()
        && update_presentation_attribute_style(main_thread, element, name)
        && element.is_connected()
    {
        presentation_attribute_style_changed(main_thread, element);
    }
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    let has_namespace = name.namespace().is_some();

    html_or_svg_element::attribute_change_steps(main_thread, element, name);
    global_event_handler_attribute_change_steps(main_thread, element, name);

    // NB: The elements that fit their content into a viewport lay it out by their viewBox and preserveAspectRatio.
    if !has_namespace
        && matches!(
            local_name,
            ak::fly_string_raw!("viewBox") | ak::fly_string_raw!("preserveAspectRatio")
        )
    {
        set_needs_layout_update(main_thread, element, LayoutUpdateReason::SVGViewBoxChange);
    }

    // NB: The width and height of an <svg> element give its box its natural size, or its size where it is nested, as those
    //     of a <symbol> do, also where author style overrides the presentational hints they map to, so that no style
    //     changes.
    if !has_namespace
        && value_changed
        && matches!(
            element.class_id(),
            NodeClassId::SVGSVGElement | NodeClassId::SVGSymbolElement
        )
        && matches!(local_name, ak::fly_string_raw!("width") | ak::fly_string_raw!("height"))
    {
        set_needs_layout_update(main_thread, element, LayoutUpdateReason::SVGNaturalSizeChange);
    }

    // NB: The boxes that reference a <mask>, <clipPath> or <marker> are laid out by its area and coordinate systems.
    if referencing_boxes_read_attribute(element.class_id(), local_name) {
        for referencing_element in resource_box_referencing_elements(element) {
            set_needs_layout_update(
                main_thread,
                referencing_element,
                LayoutUpdateReason::SVGResourceElementAttributeChange,
            );
        }
    }

    if value_changed {
        use_element::svg_element_changed(main_thread, element);
        if element.is_connected() {
            note_paint_resource_description_may_have_changed(element);
        }
        if layout_reads_attribute(element.class_id(), local_name) {
            republish_attribute_facts(main_thread, element);
        }
    }
}

fn referencing_boxes_read_attribute(class: NodeClassId, name: usize) -> bool {
    match class {
        NodeClassId::SVGMaskElement => matches!(
            name,
            ak::fly_string_raw!("maskUnits")
                | ak::fly_string_raw!("maskContentUnits")
                | ak::fly_string_raw!("x")
                | ak::fly_string_raw!("y")
                | ak::fly_string_raw!("width")
                | ak::fly_string_raw!("height")
        ),
        NodeClassId::SVGClipPathElement => name == ak::fly_string_raw!("clipPathUnits"),
        NodeClassId::SVGMarkerElement => matches!(
            name,
            ak::fly_string_raw!("markerWidth")
                | ak::fly_string_raw!("markerHeight")
                | ak::fly_string_raw!("markerUnits")
                | ak::fly_string_raw!("refX")
                | ak::fly_string_raw!("refY")
                | ak::fly_string_raw!("orient")
                | ak::fly_string_raw!("viewBox")
                | ak::fly_string_raw!("preserveAspectRatio")
        ),
        _ => false,
    }
}

/// Whether publish_attribute_facts() reads the attribute `name` of an element of the class `class`.
fn layout_reads_attribute(class: NodeClassId, name: usize) -> bool {
    match name {
        ak::fly_string_raw!("viewBox")
        | ak::fly_string_raw!("preserveAspectRatio")
        | ak::fly_string_raw!("clipPathUnits")
        | ak::fly_string_raw!("maskUnits")
        | ak::fly_string_raw!("maskContentUnits")
        | ak::fly_string_raw!("patternUnits")
        | ak::fly_string_raw!("patternContentUnits")
        | ak::fly_string_raw!("markerWidth")
        | ak::fly_string_raw!("markerHeight")
        | ak::fly_string_raw!("markerUnits")
        | ak::fly_string_raw!("refX")
        | ak::fly_string_raw!("refY")
        | ak::fly_string_raw!("orient")
        | ak::fly_string_raw!("x1")
        | ak::fly_string_raw!("y1")
        | ak::fly_string_raw!("x2")
        | ak::fly_string_raw!("y2")
        | ak::fly_string_raw!("points")
        | ak::fly_string_raw!("pathLength")
        | ak::fly_string_raw!("dx")
        | ak::fly_string_raw!("dy")
        | ak::fly_string_raw!("textLength")
        | ak::fly_string_raw!("lengthAdjust")
        | ak::fly_string_raw!("href")
        | ak::fly_string_raw!("startOffset")
        | ak::fly_string_raw!("path")
        | ak::fly_string_raw!("side") => true,
        ak::fly_string_raw!("x") | ak::fly_string_raw!("y") => {
            class.is_a(NodeClassId::SVGTextPositioningElement) || class == NodeClassId::SVGMaskElement
        }
        ak::fly_string_raw!("width") | ak::fly_string_raw!("height") => matches!(
            class,
            NodeClassId::SVGSVGElement
                | NodeClassId::SVGSymbolElement
                | NodeClassId::SVGMaskElement
                | NodeClassId::SVGPatternElement
        ),
        _ => false,
    }
}

pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, element: NodeRef) {
    html_or_svg_element::insertion_steps(main_thread, element);
    use_element::svg_element_inserted(main_thread, element);
    if is_paint_resource_element(element) {
        element
            .document_core()
            .set_open_flag(DOCUMENT_OPEN_HAS_HAD_SVG_PAINT_RESOURCE, true);
    }
    note_paint_resource_description_may_have_changed(element);
}

pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    note_paint_resource_description_may_have_changed(element);

    if !use_element::svg_element_removed_from_tree(main_thread, element, old_root) {
        return;
    }

    // NB: The resource boxes built from this element are in the layout subtrees of the elements that reference it.
    if let Some(elements) = state(&element).resource_box_referencing_elements.get() {
        for referencing_element in elements.take().iter().filter_map(WeakNode::get) {
            set_needs_layout_tree_update(
                main_thread,
                referencing_element,
                LayoutTreeUpdateReason::SVGResourceElementRemoved,
            );
        }
    }

    // NB: A reference to a gradient or a filter builds no resource box, and resolves as the display list is recorded.
    if element.element_core().and_then(|core| core.id()).is_some() {
        // SAFETY: The document is live.
        unsafe { web_svg_resource_element_removed(element.document()) };
    }
}

pub(crate) fn moving_steps(
    _main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    if describes_paint_resource(element) || describes_paint_resource(old_ancestor) {
        note_paint_resources_changed(element.document());
    }
}

pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _kind: ChildrenChangeKind,
    _removed_child: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    use_element::svg_element_changed(main_thread, element);
    note_paint_resource_description_may_have_changed(element);
}

pub(crate) fn adopting_steps(_main_thread: &mut MainThread<'_>, element: NodeRef, _old_document: NodeRef) {
    // NB: How a presentation attribute parses depends on the mode of the node document.
    state(&element).presentation_attribute_style.replace(None);
}

fn is_resource_element(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::SVGGradientElement)
        || matches!(
            class,
            NodeClassId::SVGMarkerElement
                | NodeClassId::SVGPatternElement
                | NodeClassId::SVGClipPathElement
                | NodeClassId::SVGMaskElement
                | NodeClassId::SVGFilterElement
        )
}

fn inclusive_svg_ancestors(node: NodeRef) -> impl Iterator<Item = NodeRef> {
    node.inclusive_ancestors()
        .take_while(|node| node.class_id().is_a(NodeClassId::SVGElement))
}

/// Whether `element` describes a paint server or a filter.
fn is_paint_resource_element(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::SVGGradientElement)
        || matches!(class, NodeClassId::SVGPatternElement | NodeClassId::SVGFilterElement)
}

/// Whether `node` is an SVG element in or under one that describes a paint server or a filter.
// OPTIMIZATION: Most documents never have such an element, and need no walk over the ancestors.
fn describes_paint_resource(node: NodeRef) -> bool {
    node.document_core()
        .has_open_flag(DOCUMENT_OPEN_HAS_HAD_SVG_PAINT_RESOURCE)
        && inclusive_svg_ancestors(node).any(is_paint_resource_element)
}

pub(crate) fn note_paint_resources_changed(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_svg_note_paint_resources_changed(document) };
}

pub(crate) fn note_paint_resource_description_may_have_changed(element: NodeRef) {
    if describes_paint_resource(element) {
        note_paint_resources_changed(element.document());
    }
}

/// The live elements whose layout subtrees hold a resource box built from `element`.
fn resource_box_referencing_elements(element: NodeRef) -> Vec<NodeRef> {
    let Some(elements) = state(&element).resource_box_referencing_elements.get() else {
        return Vec::new();
    };
    let mut elements = elements.borrow_mut();
    elements.retain(|element| element.get().is_some());
    elements.iter().filter_map(WeakNode::get).collect()
}

/// Whether boxes elsewhere in the document may show `element` while an ancestor of it is display:none.
pub(crate) fn is_referenceable_in_display_none_subtree(element: NodeRef) -> bool {
    if element.class_id().is_a(NodeClassId::SVGGeometryElement)
        && element.element_core().and_then(|core| core.id()).is_some()
    {
        return true;
    }
    core::iter::successors(Some(element), |&element| parent_or_shadow_host_element(element))
        .take_while(|element| element.class_id().is_a(NodeClassId::SVGElement))
        .any(is_resource_element)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_svg_element_is_referenceable_in_display_none_subtree(element: EntryNode<'_>) -> bool {
    let (_, element) = element.enter();
    is_referenceable_in_display_none_subtree(element)
}

/// Notes that the layout subtree of `referencing_element` holds a resource box built from `element`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_svg_element_register_resource_box_referencing_element(
    element: EntryNode<'_>,
    referencing_element: &LentNode,
) {
    let (main_thread, element) = element.enter();
    let referencing_element = referencing_element.hold(&main_thread);
    let mut elements = state(&element)
        .resource_box_referencing_elements
        .get_or_init(Box::default)
        .borrow_mut();
    elements.retain(|element| element.get().is_some_and(|element| element != referencing_element));
    elements.push(WeakNode::new(referencing_element));
}

/// Has the layout subtrees built again that hold a resource box built from `element`, an SVG element, or from an SVG
/// element it is in.
pub(crate) fn rebuild_resource_boxes(main_thread: &mut MainThread<'_>, element: NodeRef) {
    for element in inclusive_svg_ancestors(element) {
        for referencing_element in resource_box_referencing_elements(element) {
            set_needs_layout_tree_update(
                main_thread,
                referencing_element,
                LayoutTreeUpdateReason::SVGResourceContentChange,
            );
        }
    }
}

/// Updates the boxes that a clip path with `element` in it clips, after the style of the element changed from `old` to
/// `new`.
pub(crate) fn update_boxes_clipped_by_enclosing_clip_path(
    _: &mut MainThread<'_>,
    element: NodeRef,
    read: &BegunRead,
    old: Option<&Record>,
    new: Option<&Record>,
) {
    let (Some(old), Some(new)) = (old, new) else {
        return;
    };
    let clip_inputs = |record: &Record| {
        let style = record.computed_values();
        (style.visibility(), style.inherited_svg().clip_rule)
    };
    if clip_inputs(old) == clip_inputs(new) {
        return;
    }
    for clip_path in
        inclusive_svg_ancestors(element).filter(|element| element.class_id() == NodeClassId::SVGClipPathElement)
    {
        for referencing_element in resource_box_referencing_elements(clip_path) {
            // SAFETY: The element is live, and C++ holds the read.
            unsafe { web_svg_schedule_clip_update(read, referencing_element) };
        }
    }
}
