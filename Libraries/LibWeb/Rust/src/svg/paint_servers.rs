/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The paint servers of SVG, as the attributes and styles of a gradient or pattern element and of the gradients or
//! patterns it references describe them, which painting fills and strokes shapes with.
//! https://svgwg.org/svg2-draft/pservers.html

use std::collections::HashSet;

use libgfx_rust::{AffineTransform, Color, InterpolationColorSpace};

use crate::css::css_enums::color_interpolation;
use crate::css::style_value::RetainedString;
use crate::dom::box_description::dom_node_of_row;
use crate::dom::element::Element;
use crate::dom::hooks::encoding_parse_url;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::Node;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::presentational_hints::{attribute, attribute_in_no_namespace};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::row_reads::RowSnapshot;
use crate::layout::svg_formatting_context::{FfiSvgNumberPercentage, SvgAttributeFacts};
use crate::painting::display_list::commands::OptionalAffineTransform;
use crate::painting::host::{
    FfiSvgGradientDescription, FfiSvgGradientKind, FfiSvgGradientSpreadMethod, FfiSvgPatternDescription,
};
use crate::painting::paint_read::PaintRead;
use crate::painting::svg_paint_resources::{
    PublishedSvgGradient, PublishedSvgGradientStop, PublishedSvgPaintServer, PublishedSvgPattern,
    SvgPaintResourceResolution,
};
use crate::stage::MainThread;
use crate::svg::attribute_parser::{
    parse_svg_number_percentage, parse_svg_spread_method, parse_svg_transform_matrix, parse_svg_units,
    parse_svg_view_box,
};
use crate::svg::style_references::{decode_fragment_identifier, paint_url};

/// The value of the attribute of `element` in no namespace whose local name is `name`, as a number or a percentage, or
/// none where it is not present or invalid.
pub(crate) fn number_percentage_attribute(element: Element<'_>, name: usize) -> Option<FfiSvgNumberPercentage> {
    let (value, is_percentage) =
        attribute_in_no_namespace(element, name).and_then(|value| parse_svg_number_percentage(value.units()))?;
    Some(FfiSvgNumberPercentage {
        value: if is_percentage { value / 100.0 } else { value },
        is_percentage,
    })
}

pub(crate) fn percentage(value: f32) -> FfiSvgNumberPercentage {
    FfiSvgNumberPercentage {
        value: value / 100.0,
        is_percentage: true,
    }
}

/// The transform that the transform list of the attribute of `element` in no namespace whose local name is `name`
/// gives, or none where it is not present or invalid.
/// https://svgwg.org/svg2-draft/coords.html#TransformProperty
pub(crate) fn transform_attribute(element: Element<'_>, name: usize) -> Option<AffineTransform> {
    let attribute = attribute_in_no_namespace(element, name).map(|value| value.units());
    if let Some(transforms) = super::animation::animated_transforms(element.node().into(), attribute) {
        return Some(super::attribute_parser::transform_matrix(
            transforms
                .into_iter()
                .map(|(kind, values)| super::attribute_parser::Transform { kind, values }),
        ));
    }
    parse_svg_transform_matrix(attribute?)
}

fn is_gradient(class_id: NodeClassId) -> bool {
    matches!(
        class_id,
        NodeClassId::SVGLinearGradientElement | NodeClassId::SVGRadialGradientElement
    )
}

/// The ID that the fragment of the URL of the href of `element` names, if any.
pub(crate) fn referenced_id(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<Vec<u16>> {
    let link = {
        let view = element.read(main_thread).as_element()?;
        attribute(view, ak::fly_string_raw!("href"))
            .or_else(|| attribute(view, ak::fly_string_raw!("xlink:href")))?
            .to_utf16_string()
    };
    if link.as_units().is_empty() {
        return None;
    }
    let url = encoding_parse_url(main_thread, element, &link)?;
    let id = url.fragment().filter(|id| !id.is_empty())?;
    Some(
        String::from_utf8_lossy(&liburl_rust::url::percent_decode_bytes(id.as_bytes()))
            .encode_utf16()
            .collect(),
    )
}

/// The element that the href of `element` references by its URL's fragment, in the shadow tree `element` is in or else
/// in its document, if any.
fn referenced_element(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<NodeRef> {
    let id = referenced_id(main_thread, element)?;
    let id = ak::Utf16StringUnits::Utf16(&id);
    let root = element.root();
    root.is_shadow_root()
        .then(|| get_an_element_by_id(root, id))
        .flatten()
        .or_else(|| get_an_element_by_id(element.document(), id))
}

/// `gradient` followed by the gradients its href references in turn, up to the first that references one of them.
// FIXME: This entire function is an ad-hoc hack!
fn gradient_chain(main_thread: &mut MainThread<'_>, gradient: NodeRef) -> Vec<NodeRef> {
    let mut chain = vec![gradient];
    let mut seen = HashSet::from([gradient]);
    while let Some(linked) = referenced_element(main_thread, *chain.last().expect("the chain holds the gradient")) {
        if !is_gradient(linked.class_id()) || !seen.insert(linked) {
            break;
        }
        chain.push(linked);
    }
    chain
}

/// The value of the attribute of the first gradient in `chain` that has a valid one, among those of the same kind as
/// the first, as `parse` gives it.
fn inherited_attribute<T>(
    main_thread: &MainThread<'_>,
    chain: &[NodeRef],
    parse: impl Fn(Element<'_>) -> Option<T>,
) -> Option<T> {
    let class_id = chain[0].class_id();
    chain
        .iter()
        .take_while(|gradient| gradient.class_id() == class_id)
        .find_map(|gradient| parse(gradient.read(main_thread).as_element()?))
}

/// The value of the attribute of the first gradient in `chain` that has a valid one, of any kind, as `parse` gives it.
fn inherited_common_attribute<T>(
    main_thread: &MainThread<'_>,
    chain: &[NodeRef],
    parse: impl Fn(Element<'_>) -> Option<T>,
) -> Option<T> {
    chain
        .iter()
        .find_map(|gradient| parse(gradient.read(main_thread).as_element()?))
}

/// The color stops of the gradient, those of the first gradient in `chain` that has any, with their offsets clamped
/// and ordered.
fn color_stops(main_thread: &MainThread<'_>, chain: &[NodeRef]) -> Vec<PublishedSvgGradientStop> {
    let stops_of = |gradient: &NodeRef| -> Vec<Element<'_>> {
        gradient
            .read(main_thread)
            .children()
            .filter(|child| child.class_id() == NodeClassId::SVGStopElement)
            .filter_map(Node::as_element)
            .collect()
    };
    let Some(stops) = chain.iter().map(stops_of).find(|stops| !stops.is_empty()) else {
        return Vec::new();
    };
    let mut largest_offset = 0.0f32;
    stops
        .into_iter()
        .map(|stop| {
            // https://svgwg.org/svg2-draft/pservers.html#StopElementOffsetAttribute
            let offset =
                number_percentage_attribute(stop, ak::fly_string_raw!("offset")).map_or(0.0, |offset| offset.value);

            // https://svgwg.org/svg2-draft/pservers.html#StopNotes
            // Gradient offset values less than 0 (or less than 0%) are rounded up to 0%.
            // Gradient offset values greater than 1 (or greater than 100%) are rounded down to 100%.
            let offset = offset.clamp(0.0, 1.0);

            // Each gradient offset value is required to be equal to or greater than the previous gradient stop's
            // offset value. If a given gradient stop's offset value is not equal to or greater than all previous
            // offset values, then the offset value is adjusted to be equal to the largest of all previous offset
            // values.
            let offset = offset.max(largest_offset);
            largest_offset = offset;

            // https://svgwg.org/svg2-draft/pservers.html#StopColorProperty
            // https://svgwg.org/svg2-draft/pservers.html#StopOpacityProperty
            let color = stop.installed_style().map_or(Color::from_rgb(0, 0, 0), |style| {
                let computed_values = style.computed_values();
                let svg_reset = computed_values.svg_reset();
                Color(svg_reset.stop_color.resolve(computed_values.current_color()))
                    .with_opacity(svg_reset.stop_opacity)
            });
            PublishedSvgGradientStop {
                color,
                position: offset,
            }
        })
        .collect()
}

/// Makes `sink` the gradient that `gradient` and the gradients its href references describe, with its color stops.
fn push_gradient_paint_server(main_thread: &mut MainThread<'_>, gradient: NodeRef, sink: &mut PublishedSvgPaintServer) {
    let chain = gradient_chain(main_thread, gradient);
    let main_thread = &*main_thread;
    let element = gradient
        .read(main_thread)
        .as_element()
        .expect("a gradient is an element");

    let mut description = FfiSvgGradientDescription {
        kind: if gradient.class_id() == NodeClassId::SVGRadialGradientElement {
            FfiSvgGradientKind::Radial
        } else {
            FfiSvgGradientKind::Linear
        },
        // https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementGradientUnitsAttribute
        units_are_object_bounding_box: inherited_common_attribute(main_thread, &chain, |gradient| {
            attribute_in_no_namespace(gradient, ak::fly_string_raw!("gradientUnits"))
                .and_then(|value| parse_svg_units(value.units()))
        })
        .map(|units| units == 0)
        .unwrap_or(true),
        // https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementSpreadMethodAttribute
        spread_method: inherited_common_attribute(main_thread, &chain, |gradient| {
            attribute_in_no_namespace(gradient, ak::fly_string_raw!("spreadMethod"))
                .and_then(|value| parse_svg_spread_method(value.units()))
        })
        .map_or(FfiSvgGradientSpreadMethod::Pad, |spread_method| match spread_method {
            1 => FfiSvgGradientSpreadMethod::Repeat,
            2 => FfiSvgGradientSpreadMethod::Reflect,
            _ => FfiSvgGradientSpreadMethod::Pad,
        }),
        // https://svgwg.org/svg2-draft/painting.html#ColorInterpolationProperty
        color_space: match element
            .installed_style()
            .map(|style| style.computed_values().inherited_svg().color_interpolation)
        {
            Some(color_interpolation::LINEARRGB) => InterpolationColorSpace::LinearRGB,
            _ => InterpolationColorSpace::SRGB,
        },
        // https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementGradientTransformAttribute
        gradient_transform: OptionalAffineTransform::from(inherited_common_attribute(
            main_thread,
            &chain,
            |gradient| transform_attribute(gradient, ak::fly_string_raw!("gradientTransform")),
        )),
        x1: FfiSvgNumberPercentage::default(),
        y1: FfiSvgNumberPercentage::default(),
        x2: FfiSvgNumberPercentage::default(),
        y2: FfiSvgNumberPercentage::default(),
        cx: FfiSvgNumberPercentage::default(),
        cy: FfiSvgNumberPercentage::default(),
        r: FfiSvgNumberPercentage::default(),
        fx: FfiSvgNumberPercentage::default(),
        fy: FfiSvgNumberPercentage::default(),
        fr: FfiSvgNumberPercentage::default(),
    };
    let number_percentage = |name: usize| {
        inherited_attribute(main_thread, &chain, |gradient| {
            number_percentage_attribute(gradient, name)
        })
    };
    // NB: A negative radius is an error, which leaves the radius to the referenced gradients.
    let radius = |name: usize| {
        inherited_attribute(main_thread, &chain, |gradient| {
            number_percentage_attribute(gradient, name).filter(|radius| radius.value >= 0.0)
        })
    };
    match description.kind {
        FfiSvgGradientKind::Linear => {
            // https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementX1Attribute
            // If the attribute is not specified, the effect is as if a value of '0%' were specified.
            description.x1 = number_percentage(ak::fly_string_raw!("x1")).unwrap_or(percentage(0.0));
            description.y1 = number_percentage(ak::fly_string_raw!("y1")).unwrap_or(percentage(0.0));
            // If the attribute is not specified, the effect is as if a value of '100%' were specified.
            description.x2 = number_percentage(ak::fly_string_raw!("x2")).unwrap_or(percentage(100.0));
            description.y2 = number_percentage(ak::fly_string_raw!("y2")).unwrap_or(percentage(0.0));
        }
        FfiSvgGradientKind::Radial => {
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementCXAttribute
            description.cx = number_percentage(ak::fly_string_raw!("cx")).unwrap_or(percentage(50.0));
            description.cy = number_percentage(ak::fly_string_raw!("cy")).unwrap_or(percentage(50.0));
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementRAttribute
            description.r = radius(ak::fly_string_raw!("r")).unwrap_or(percentage(50.0));
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementFXAttribute
            // If attribute ‘fx’ is not specified, ‘fx’ will coincide with the presentational value of ‘cx’ for the
            // element whether the value for 'cx' was inherited or not.
            description.fx = number_percentage(ak::fly_string_raw!("fx")).unwrap_or(description.cx);
            description.fy = number_percentage(ak::fly_string_raw!("fy")).unwrap_or(description.cy);
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementFRAttribute
            // If the attribute is not specified, the effect is as if a value of '0%' were specified.
            description.fr = radius(ak::fly_string_raw!("fr")).unwrap_or(percentage(0.0));
        }
    }

    *sink = PublishedSvgPaintServer::Gradient(PublishedSvgGradient {
        description,
        stops: color_stops(main_thread, &chain),
    });
}

/// `pattern` followed by the patterns its href references in turn, up to the first that references one of them.
// FIXME: This can only resolve same-document references. The spec allows cross-document references.
fn pattern_chain(main_thread: &mut MainThread<'_>, pattern: NodeRef) -> Vec<NodeRef> {
    let mut chain = vec![pattern];
    let mut seen = HashSet::from([pattern]);
    loop {
        let last = *chain.last().expect("the chain holds the pattern");
        let Some(id) = referenced_id(main_thread, last) else {
            break;
        };
        let Some(linked) = get_an_element_by_id(last.document(), ak::Utf16StringUnits::Utf16(&id)) else {
            break;
        };
        if linked.class_id() != NodeClassId::SVGPatternElement || !seen.insert(linked) {
            break;
        }
        chain.push(linked);
    }
    chain
}

/// The units of the attribute of the first pattern in `chain` that has a valid one, or `initial`.
fn inherited_units(main_thread: &MainThread<'_>, chain: &[NodeRef], name: usize, initial: u8) -> u8 {
    inherited_common_attribute(main_thread, chain, |pattern| {
        attribute_in_no_namespace(pattern, name).and_then(|value| parse_svg_units(value.units()))
    })
    .unwrap_or(initial)
}

/// The number or percentage of the attribute of the first pattern in `chain` that has a valid one, or zero.
fn inherited_number_percentage(main_thread: &MainThread<'_>, chain: &[NodeRef], name: usize) -> FfiSvgNumberPercentage {
    inherited_common_attribute(main_thread, chain, |pattern| number_percentage_attribute(pattern, name))
        .unwrap_or_default()
}

// https://svgwg.org/svg2-draft/pservers.html#PatternElementPatternUnitsAttribute
fn pattern_units(main_thread: &MainThread<'_>, chain: &[NodeRef]) -> u8 {
    // Initial value: objectBoundingBox
    inherited_units(main_thread, chain, ak::fly_string_raw!("patternUnits"), 0)
}

// https://svgwg.org/svg2-draft/pservers.html#PatternElementPatternContentUnitsAttribute
fn pattern_content_units(main_thread: &MainThread<'_>, chain: &[NodeRef]) -> u8 {
    // Initial value: userSpaceOnUse
    inherited_units(main_thread, chain, ak::fly_string_raw!("patternContentUnits"), 1)
}

/// Writes the coordinate systems and the tile size of a `<pattern>` `element`, which it inherits from the patterns its
/// href references where it has none, into `facts`.
pub(crate) fn write_pattern_facts(main_thread: &mut MainThread<'_>, element: NodeRef, facts: &mut SvgAttributeFacts) {
    if element.class_id() != NodeClassId::SVGPatternElement {
        return;
    }
    // OPTIMIZATION: A pattern that gives all four attributes itself inherits none of them, so it needs no chain.
    let gives_all_itself = element.read(main_thread).as_element().is_some_and(|pattern| {
        [
            ak::fly_string_raw!("patternUnits"),
            ak::fly_string_raw!("patternContentUnits"),
        ]
        .into_iter()
        .all(|name| {
            attribute_in_no_namespace(pattern, name).is_some_and(|value| parse_svg_units(value.units()).is_some())
        }) && [ak::fly_string_raw!("width"), ak::fly_string_raw!("height")]
            .into_iter()
            .all(|name| number_percentage_attribute(pattern, name).is_some())
    });
    let chain = if gives_all_itself {
        vec![element]
    } else {
        pattern_chain(main_thread, element)
    };
    facts.content_units = pattern_content_units(main_thread, &chain);
    facts.rarer_mut().pattern_units = pattern_units(main_thread, &chain);
    // https://svgwg.org/svg2-draft/pservers.html#PatternElementWidthAttribute
    facts.rarer_mut().pattern_width = inherited_number_percentage(main_thread, &chain, ak::fly_string_raw!("width"));
    // https://svgwg.org/svg2-draft/pservers.html#PatternElementHeightAttribute
    facts.rarer_mut().pattern_height = inherited_number_percentage(main_thread, &chain, ak::fly_string_raw!("height"));
}

/// The pattern whose children are the content of `pattern`: the first in its href chain that has child elements, if
/// any has.
fn pattern_content_element(main_thread: &mut MainThread<'_>, pattern: NodeRef) -> Option<NodeRef> {
    let chain = pattern_chain(main_thread, pattern);
    chain
        .into_iter()
        .find(|pattern| pattern.read(main_thread).children().any(|child| child.is_element()))
}

/// Makes `sink` the pattern that `pattern` and the patterns its href references describe, whose tile `pattern_box`
/// lays out.
fn push_pattern_paint_server(
    main_thread: &mut MainThread<'_>,
    pattern: NodeRef,
    sink: &mut PublishedSvgPaintServer,
    pattern_box: NodeSlotId,
) {
    let chain = pattern_chain(main_thread, pattern);
    let main_thread = &*main_thread;
    let element = pattern.read(main_thread).as_element().expect("a pattern is an element");
    let number_percentage = |name: usize| inherited_number_percentage(main_thread, &chain, name);
    let description = FfiSvgPatternDescription {
        pattern_box,
        units_are_object_bounding_box: pattern_units(main_thread, &chain) == 0,
        content_units_are_object_bounding_box: pattern_content_units(main_thread, &chain) == 0,
        has_view_box: attribute_in_no_namespace(element, ak::fly_string_raw!("viewBox"))
            .is_some_and(|value| parse_svg_view_box(value.units()).is_some()),
        // https://svgwg.org/svg2-draft/pservers.html#PatternElementXAttribute
        x: number_percentage(ak::fly_string_raw!("x")),
        // https://svgwg.org/svg2-draft/pservers.html#PatternElementYAttribute
        y: number_percentage(ak::fly_string_raw!("y")),
        width: number_percentage(ak::fly_string_raw!("width")),
        height: number_percentage(ak::fly_string_raw!("height")),
        // https://svgwg.org/svg2-draft/pservers.html#PatternElementPatternTransformAttribute
        pattern_transform_attribute: OptionalAffineTransform::from(inherited_common_attribute(
            main_thread,
            &chain,
            |pattern| transform_attribute(pattern, ak::fly_string_raw!("patternTransform")),
        )),
    };
    let css_transform = element.installed_style().map_or_else(Vec::new, |style| {
        let resolved_transforms = &style.computed_values().transform().resolved_transforms;
        // SAFETY: The list holds `length` transforms while the style lives.
        unsafe { ak::slice_from_raw_parts(resolved_transforms.pointer.cast_const(), resolved_transforms.length) }
            .to_vec()
    });
    *sink = PublishedSvgPaintServer::Pattern(PublishedSvgPattern {
        description,
        css_transform,
    });
}

/// The element `element` names by the URL `url`: the text after the first `#` of the URL as written, decoded, as an id
/// in its document or else in the shadow tree it is in.
// FIXME: Complete and use the entire URL, not just the fragment.
fn element_named_by_url(element: NodeRef, url: &RetainedString) -> Option<NodeRef> {
    let mut units = Vec::new();
    url.units().append_to(&mut units);
    let fragment_offset = units.iter().position(|&unit| unit == u16::from(b'#'))?;
    let fragment = decode_fragment_identifier(&units[fragment_offset + 1..]);
    if fragment.is_empty() {
        return None;
    }
    let id = ak::Utf16StringUnits::Utf16(&fragment);
    get_an_element_by_id(element.document(), id).or_else(|| {
        let root = element.root();
        root.is_shadow_root().then(|| get_an_element_by_id(root, id)).flatten()
    })
}

/// Resolves the paint server that the fill, or with `is_stroke` the stroke, of the row in `slot` of the layout of
/// `document` names into `published`.
pub(crate) fn resolve_paint_server(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    snapshot: &RowSnapshot,
    rows: &impl PaintRead,
    slot: NodeSlotId,
    is_stroke: bool,
    published: &mut PublishedSvgPaintServer,
) -> SvgPaintResourceResolution {
    let graphics_element = dom_node_of_row(main_thread, document, snapshot, slot)
        .filter(|node| node.class_id().is_a(NodeClassId::SVGGraphicsElement));
    let Some(graphics_element) = graphics_element else {
        return SvgPaintResourceResolution::NotFound;
    };
    let paint_server = rows.node_style_if_live(slot).and_then(|style| {
        let svg = style.inherited_svg();
        paint_url(if is_stroke { &svg.stroke } else { &svg.fill })
            .and_then(|url| element_named_by_url(graphics_element, url))
    });
    let Some(paint_server) = paint_server else {
        return SvgPaintResourceResolution::NotFound;
    };
    let is_gradient = paint_server.class_id().is_a(NodeClassId::SVGGradientElement);
    if !is_gradient && paint_server.class_id() != NodeClassId::SVGPatternElement {
        return SvgPaintResourceResolution::NotFound;
    }
    // FIXME: A style update that stops at MAX_STYLE_UPDATE_PASSES can leave a resource in a hidden subtree without the
    //        style it restores to it, so such a resource waits for a later frame.
    let has_style = paint_server
        .read(main_thread)
        .as_element()
        .is_some_and(|element| element.installed_style().is_some());
    if !has_style {
        return SvgPaintResourceResolution::NotYet;
    }
    if is_gradient {
        push_gradient_paint_server(main_thread, paint_server, published);
        return SvgPaintResourceResolution::Resolved;
    }
    let Some(content_element) = pattern_content_element(main_thread, paint_server) else {
        return SvgPaintResourceResolution::Resolved;
    };
    let mut child = rows.node_first_child_if_live(slot);
    while let Some(candidate) = child {
        if rows.node_kind_if_live(candidate) == Some(NodeKind::SVGPatternBox)
            && dom_node_of_row(main_thread, document, snapshot, candidate) == Some(content_element)
        {
            push_pattern_paint_server(main_thread, paint_server, published, candidate);
            break;
        }
        child = rows.node_next_sibling_if_live(candidate);
    }
    SvgPaintResourceResolution::Resolved
}
