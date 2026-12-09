/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The paint servers of SVG, as the attributes and styles of a gradient element and of the gradients it references
//! describe them, which painting fills and strokes shapes with.
//! https://svgwg.org/svg2-draft/pservers.html

use core::ffi::c_void;

use libgfx_rust::{AffineTransform, Color, InterpolationColorSpace, multiply_affine};

use crate::css::css_enums::color_interpolation;
use crate::dom::element::Element;
use crate::dom::hooks::encoding_parse_url;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::{Node, NodeCell};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::presentational_hints::{attribute, attribute_in_no_namespace};
use crate::layout::svg_formatting_context::FfiSvgNumberPercentage;
use crate::painting::display_list::commands::OptionalAffineTransform;
use crate::painting::host::{FfiSvgGradientDescription, FfiSvgGradientKind, FfiSvgGradientSpreadMethod};
use crate::painting::svg_paint_resources::{PublishedSvgGradient, PublishedSvgGradientStop, PublishedSvgPaintServer};
use crate::stage::MainThread;
use crate::svg::attribute_parser::{
    TRANSFORM_MATRIX, TRANSFORM_ROTATE, TRANSFORM_SCALE, TRANSFORM_SKEW_X, TRANSFORM_SKEW_Y, TRANSFORM_TRANSLATE,
    parse_svg_number_percentage, parse_svg_spread_method, parse_svg_transform, parse_svg_units,
};

crate::stage::main_thread_ffi_entries!(without_host);

/// The value of the attribute of `element` in no namespace whose local name is `name`, as a number or a percentage, or
/// none where it is not present or invalid.
pub(crate) fn number_percentage_attribute(element: Element<'_>, name: &str) -> Option<FfiSvgNumberPercentage> {
    let (value, is_percentage) =
        attribute_in_no_namespace(element, name).and_then(|value| parse_svg_number_percentage(value.units()))?;
    Some(FfiSvgNumberPercentage {
        value: if is_percentage { value / 100.0 } else { value },
        is_percentage,
    })
}

fn percentage(value: f32) -> FfiSvgNumberPercentage {
    FfiSvgNumberPercentage {
        value: value / 100.0,
        is_percentage: true,
    }
}

/// The transform that the transform list of the attribute of `element` in no namespace whose local name is `name`
/// gives, or none where it is not present or invalid.
/// https://svgwg.org/svg2-draft/coords.html#TransformProperty
pub(crate) fn transform_attribute(element: Element<'_>, name: &str) -> Option<AffineTransform> {
    let transforms = parse_svg_transform(attribute_in_no_namespace(element, name)?.units())?;
    Some(
        transforms
            .into_iter()
            .fold(AffineTransform::identity(), |transform, (kind, values)| {
                let [a, b, c, ..] = values;
                let next = match kind {
                    TRANSFORM_TRANSLATE => AffineTransform::new(1.0, 0.0, 0.0, 1.0, a, b),
                    TRANSFORM_SCALE => AffineTransform::new(a, 0.0, 0.0, b, 0.0, 0.0),
                    TRANSFORM_ROTATE => {
                        let (sin, cos) = ak::math::sincos(a.to_radians());
                        let rotation = AffineTransform::new(cos, sin, -sin, cos, 0.0, 0.0);
                        let around_center = multiply_affine(AffineTransform::new(1.0, 0.0, 0.0, 1.0, b, c), rotation);
                        multiply_affine(around_center, AffineTransform::new(1.0, 0.0, 0.0, 1.0, -b, -c))
                    }
                    TRANSFORM_SKEW_X => AffineTransform::new(1.0, 0.0, ak::math::tan(a.to_radians()), 1.0, 0.0, 0.0),
                    TRANSFORM_SKEW_Y => AffineTransform::new(1.0, ak::math::tan(a.to_radians()), 0.0, 1.0, 0.0, 0.0),
                    TRANSFORM_MATRIX => AffineTransform { values },
                    _ => unreachable!("the parser makes transforms of the known kinds"),
                };
                multiply_affine(transform, next)
            }),
    )
}

fn is_gradient(class_id: NodeClassId) -> bool {
    matches!(
        class_id,
        NodeClassId::SVGLinearGradientElement | NodeClassId::SVGRadialGradientElement
    )
}

/// The element that the href of `element` references by its URL's fragment, in the shadow tree `element` is in or else
/// in its document, if any.
pub(crate) fn referenced_element(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<NodeRef> {
    let link = {
        let view = element.read(main_thread).as_element()?;
        attribute(view, "href")
            .or_else(|| attribute(view, "xlink:href"))?
            .to_utf16_string()
    };
    if link.as_units().is_empty() {
        return None;
    }
    let url = encoding_parse_url(main_thread, element, &link)?;
    let id = url.fragment().filter(|id| !id.is_empty())?;
    let id: Vec<u16> = String::from_utf8_lossy(&liburl_rust::url::percent_decode_bytes(id.as_bytes()))
        .encode_utf16()
        .collect();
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
    while let Some(linked) = referenced_element(main_thread, *chain.last().expect("the chain holds the gradient")) {
        if !is_gradient(linked.class_id()) || chain.contains(&linked) {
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
            let offset = number_percentage_attribute(stop, "offset").map_or(0.0, |offset| offset.value);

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

/// Makes `sink`, the paint server handed to the callback, the gradient that `gradient` and the gradients its href
/// references describe, with its color stops.
///
/// # Safety
///
/// `gradient` must be a live linearGradient or radialGradient element and `sink` a live PublishedSvgPaintServer that
/// nothing else uses during the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_gradient_push_paint_server(gradient: &NodeCell, sink: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let sink = unsafe { &mut *sink.cast::<PublishedSvgPaintServer>() };
    // SAFETY: The gradient is live.
    let gradient = unsafe { NodeRef::from_cell(gradient, &main_thread) };
    let chain = gradient_chain(&mut main_thread, gradient);
    let main_thread = &main_thread;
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
            attribute_in_no_namespace(gradient, "gradientUnits").and_then(|value| parse_svg_units(value.units()))
        })
        .map(|units| units == 0)
        .unwrap_or(true),
        // https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementSpreadMethodAttribute
        spread_method: inherited_common_attribute(main_thread, &chain, |gradient| {
            attribute_in_no_namespace(gradient, "spreadMethod").and_then(|value| parse_svg_spread_method(value.units()))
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
            |gradient| transform_attribute(gradient, "gradientTransform"),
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
    let number_percentage = |name: &str| {
        inherited_attribute(main_thread, &chain, |gradient| {
            number_percentage_attribute(gradient, name)
        })
    };
    // NB: A negative radius is an error, which leaves the radius to the referenced gradients.
    let radius = |name: &str| {
        inherited_attribute(main_thread, &chain, |gradient| {
            number_percentage_attribute(gradient, name).filter(|radius| radius.value >= 0.0)
        })
    };
    match description.kind {
        FfiSvgGradientKind::Linear => {
            // https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementX1Attribute
            // If the attribute is not specified, the effect is as if a value of '0%' were specified.
            description.x1 = number_percentage("x1").unwrap_or(percentage(0.0));
            description.y1 = number_percentage("y1").unwrap_or(percentage(0.0));
            // If the attribute is not specified, the effect is as if a value of '100%' were specified.
            description.x2 = number_percentage("x2").unwrap_or(percentage(100.0));
            description.y2 = number_percentage("y2").unwrap_or(percentage(0.0));
        }
        FfiSvgGradientKind::Radial => {
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementCXAttribute
            description.cx = number_percentage("cx").unwrap_or(percentage(50.0));
            description.cy = number_percentage("cy").unwrap_or(percentage(50.0));
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementRAttribute
            description.r = radius("r").unwrap_or(percentage(50.0));
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementFXAttribute
            // If attribute ‘fx’ is not specified, ‘fx’ will coincide with the presentational value of ‘cx’ for the
            // element whether the value for 'cx' was inherited or not.
            description.fx = number_percentage("fx").unwrap_or(description.cx);
            description.fy = number_percentage("fy").unwrap_or(description.cy);
            // https://svgwg.org/svg2-draft/pservers.html#RadialGradientElementFRAttribute
            // If the attribute is not specified, the effect is as if a value of '0%' were specified.
            description.fr = radius("fr").unwrap_or(percentage(0.0));
        }
    }

    *sink = PublishedSvgPaintServer::Gradient(PublishedSvgGradient {
        description,
        stops: color_stops(main_thread, &chain),
    });
}
