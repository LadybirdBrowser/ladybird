/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The filter graph of an SVG `<filter>`, as its primitives' attributes and styles describe it, which painting and
//! canvas filters apply.
//! https://drafts.fxtf.org/filter-effects-1/#FilterElement

use core::ffi::c_void;
use core::ptr::NonNull;

use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{
    Color, CompositingAndBlendingOperator, FloatRect, IntRect, IntSize, InterpolationColorSpace, enclosing_int_rect,
};

use crate::css::css_enums::color_interpolation;
use crate::css::parser::value_parser::parse_attribute_as_css_type;
use crate::css::style_compute::{absolute_length_to_px, length_unit_is_absolute};
use crate::css::style_value::StyleValueData;
use crate::css::value_codes::{VALUE_TYPE_LENGTH_PERCENTAGE, VALUE_TYPE_NUMBER};
use crate::dom::element::Element;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::Node;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::strings::units_equal_ascii;
use crate::html::decoded_image::{DecodedImageKind, facts_of};
use crate::html::image_provider::natural_size_of_image_data;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::layout::node_data::NodeSlotId;
use crate::layout::svg_formatting_context::FfiSvgNumberPercentage;
use crate::painting::host::visual_context::{
    FfiSvgFilterPrimitiveKind, FfiSvgFilterRegion, SUBREGION_SPECIFIES_HEIGHT, SUBREGION_SPECIFIES_WIDTH,
    SUBREGION_SPECIFIES_X, SUBREGION_SPECIFIES_Y, SvgFilterPrimitiveValues,
};
use crate::painting::paint_read::GeometryRead;
use crate::painting::paintable_geometry::page_rect_or_default;
use crate::painting::svg_filter::SvgFilterPrimitive;
use crate::painting::svg_paint_resources::PublishedSvgFilter;
use crate::painting::svg_paint_resources::SvgPaintResourceResolution;
use crate::stage::MainThread;
use crate::svg::attribute_parser::{
    parse_svg_integer, parse_svg_number, parse_svg_number_optional_number, parse_svg_preserve_aspect_ratio,
    parse_svg_table_values,
};
use crate::svg::style_references::decode_fragment_identifier;
use crate::svg::svg_fe_image_element;
use liburl_rust::url::ExcludeFragment;

unsafe extern "C" {
    /// A frame of the C++ HTML::DecodedImageData `image_data` of `width` by `height` pixels, as `element` draws it,
    /// allocated with `new` for the caller to adopt, or null if it has none.
    fn web_html_decoded_image_data_frame(
        image_data: NonNull<c_void>,
        element: RawNodeRef,
        width: i32,
        height: i32,
    ) -> *mut c_void;
}

/// The value of the attribute of `element` in no namespace whose local name is `name`, as the code units of a filter
/// result name.
fn name_attribute(element: Element<'_>, name: usize) -> Vec<u16> {
    attribute_in_no_namespace(element, name).map_or_else(Vec::new, |value| code_units(value.units()).to_vec())
}

/// The value of a number attribute, or `initial` where it is not present or invalid.
// https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumber__baseVal
fn number_attribute(element: Element<'_>, name: usize, initial: f32) -> f32 {
    attribute_in_no_namespace(element, name)
        .and_then(|value| parse_svg_number(value.units()))
        .unwrap_or(initial)
}

/// The two numbers of a <number-optional-number> attribute, where a missing second number is the first, or `initial`
/// for both where the attribute is not present or invalid.
// https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumber__baseVal
fn number_optional_number_attribute(element: Element<'_>, name: usize, initial: f32) -> (f32, f32) {
    attribute_in_no_namespace(element, name)
        .and_then(|value| parse_svg_number_optional_number(value.units()))
        .map_or((initial, initial), |(first, second)| (first, second.unwrap_or(first)))
}

/// The numeric type value of the keyword an enumerated attribute is, matched case-sensitively, or `initial` where the
/// attribute is not present or invalid.
// https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedEnumeration__baseVal
fn enumeration_attribute(element: Element<'_>, name: usize, keywords: &[(&str, u16)], initial: u16) -> u16 {
    let Some(value) = attribute_in_no_namespace(element, name) else {
        return initial;
    };
    keywords
        .iter()
        .find(|(keyword, _)| units_equal_ascii(value.units(), keyword))
        .map_or(initial, |&(_, numeric_value)| numeric_value)
}

/// A coordinate or length attribute, as a number of user units or a percentage.
// https://drafts.csswg.org/filter-effects-1/#FilterEffectsRegion
// FIXME: Resolve font-relative lengths and math functions too.
fn number_percentage_attribute(element: Element<'_>, name: usize) -> Option<FfiSvgNumberPercentage> {
    let value = code_units(attribute_in_no_namespace(element, name)?.units());
    // NB: An SVG length is parsed using the CSS syntax [ <number> | <length> | <percentage> ].
    let style_value = parse_attribute_as_css_type(false, VALUE_TYPE_NUMBER, &value)
        .or_else(|| parse_attribute_as_css_type(false, VALUE_TYPE_LENGTH_PERCENTAGE, &value))?;
    match *style_value {
        StyleValueData::Number { value } => Some(FfiSvgNumberPercentage {
            value: value as f32,
            is_percentage: false,
        }),
        StyleValueData::Percentage { value } => Some(FfiSvgNumberPercentage {
            value: value as f32 / 100.0,
            is_percentage: true,
        }),
        StyleValueData::Length { value, unit } => {
            // A zero length is zero in any unit, so it resolves even where its unit doesn't yet.
            if value == 0.0 {
                return Some(FfiSvgNumberPercentage::default());
            }
            if !length_unit_is_absolute(unit) {
                return None;
            }
            Some(FfiSvgNumberPercentage {
                value: absolute_length_to_px(value, unit)? as f32,
                is_percentage: false,
            })
        }
        _ => None,
    }
}

fn percentage(value: f32) -> FfiSvgNumberPercentage {
    FfiSvgNumberPercentage {
        value: value / 100.0,
        is_percentage: true,
    }
}

// https://drafts.fxtf.org/filter-effects-1/#ColorInterpolationFiltersProperty
fn operating_color_space(element: Element<'_>) -> InterpolationColorSpace {
    // linearRGB performs color operations in the linear-light sRGB color space; auto and sRGB use gamma-encoded sRGB.
    let color_interpolation_filters = element
        .installed_style()
        .map_or(color_interpolation::LINEARRGB, |style| {
            style.computed_values().inherited_svg().color_interpolation_filters
        });
    if color_interpolation_filters == color_interpolation::LINEARRGB {
        InterpolationColorSpace::LinearRGB
    } else {
        InterpolationColorSpace::SRGB
    }
}

// https://www.w3.org/TR/filter-effects-1/#FloodColorProperty
// https://www.w3.org/TR/filter-effects-1/#FloodOpacityProperty
fn set_flood(values: &mut SvgFilterPrimitiveValues, element: Element<'_>) {
    let Some(style) = element.installed_style() else {
        values.flood_color = Color::from_rgb(0, 0, 0);
        values.flood_opacity = 1.0;
        return;
    };
    let computed_values = style.computed_values();
    let svg_reset = computed_values.svg_reset();
    values.flood_color = Color(svg_reset.flood_color.resolve(computed_values.current_color()));
    values.flood_opacity = svg_reset.flood_opacity;
}

// https://drafts.fxtf.org/filter-effects/#dom-svgfeblendelement-mode
fn blend_mode(element: Element<'_>) -> CompositingAndBlendingOperator {
    use CompositingAndBlendingOperator as Operator;
    const MODES: [(&str, Operator); 18] = [
        ("normal", Operator::Normal),
        ("multiply", Operator::Multiply),
        ("screen", Operator::Screen),
        ("overlay", Operator::Overlay),
        ("darken", Operator::Darken),
        ("lighten", Operator::Lighten),
        ("color-dodge", Operator::ColorDodge),
        ("color-burn", Operator::ColorBurn),
        ("hard-light", Operator::HardLight),
        ("soft-light", Operator::SoftLight),
        ("difference", Operator::Difference),
        ("exclusion", Operator::Exclusion),
        ("hue", Operator::Hue),
        ("saturation", Operator::Saturation),
        ("color", Operator::Color),
        ("luminosity", Operator::Luminosity),
        ("plus-darker", Operator::PlusDarker),
        ("plus-lighter", Operator::PlusLighter),
    ];
    let Some(value) = attribute_in_no_namespace(element, ak::fly_string_raw!("mode")) else {
        return Operator::Normal;
    };
    MODES
        .iter()
        .find(|(keyword, _)| units_equal_ascii(value.units(), keyword))
        .map_or(Operator::Normal, |&(_, operator)| operator)
}

/// The numbers of the list of numbers attribute of `element` whose local name is `name`.
fn number_list_attribute(element: Element<'_>, name: usize) -> Vec<f32> {
    attribute_in_no_namespace(element, name).map_or_else(Vec::new, |value| parse_svg_table_values(value.units()))
}

// https://drafts.fxtf.org/filter-effects/#element-attrdef-fecomponenttransfer-type
fn color_table(element: Element<'_>) -> Box<[u8; 256]> {
    let mut result = Box::new([0u8; 256]);
    let identity = |result: &mut [u8; 256]| {
        for (index, entry) in result.iter_mut().enumerate() {
            *entry = index as u8;
        }
    };
    // NB: A value rounds to the nearest integer, ties to even, and saturates, with NaN as 0, as AK::clamp_to<u8>()
    //     has it.
    let to_u8 = |value: f32| (value * 255.0).round_ties_even() as u8;

    let function_type = enumeration_attribute(
        element,
        ak::fly_string_raw!("type"),
        &[
            ("identity", 1),
            ("table", 2),
            ("discrete", 3),
            ("linear", 4),
            ("gamma", 5),
        ],
        0,
    );
    match function_type {
        // https://drafts.fxtf.org/filter-effects/#attr-valuedef-type-table
        2 => {
            let table_values = number_list_attribute(element, ak::fly_string_raw!("tableValues"));

            // An empty list results in an identity transfer function.
            let Some(&last) = table_values.last() else {
                identity(&mut result);
                return result;
            };

            // For a value C < 1 find k such that: k/n <= C < (k+1)/n
            // The result C' is given by: C' = vk + (C - k/n)*n * (vk+1 - vk)
            let segments = table_values.len() as f32 - 1.0;
            for (index, entry) in result.iter_mut().enumerate() {
                // If C = 1 then: C' = vn.
                if index == 255 || segments == 0.0 {
                    *entry = to_u8(last);
                    continue;
                }

                let offset = index as f32 / 255.0;
                let segment_index = (offset * segments) as usize;
                let segment_start = segment_index as f32 / segments;
                let offset_in_segment = offset - segment_start;
                let segment_length = 1.0 / segments;
                let progress_in_segment = offset_in_segment / segment_length;

                let start = table_values[segment_index];
                let end = table_values[segment_index + 1];
                *entry = to_u8(start + (end - start) * progress_in_segment);
            }
        }
        // https://drafts.fxtf.org/filter-effects/#attr-valuedef-type-discrete
        3 => {
            let table_values = number_list_attribute(element, ak::fly_string_raw!("tableValues"));

            // An empty list results in an identity transfer function.
            let Some(&last) = table_values.last() else {
                identity(&mut result);
                return result;
            };

            // For a value C < 1 find k such that: k/n <= C < (k+1)/n
            // The result C' is given by: C' = vk + (C - k/n)*n * (vk+1 - vk)
            for (index, entry) in result.iter_mut().take(255).enumerate() {
                let value_index = (index as f32 / 255.0 * table_values.len() as f32) as usize;
                *entry = to_u8(table_values[value_index]);
            }

            // If C = 1 then: C' = vn.
            result[255] = to_u8(last);
        }
        // https://drafts.fxtf.org/filter-effects/#attr-valuedef-type-linear
        4 => {
            let slope = number_attribute(element, ak::fly_string_raw!("slope"), 1.0);
            let intercept = number_attribute(element, ak::fly_string_raw!("intercept"), 0.0);
            for (index, entry) in result.iter_mut().enumerate() {
                *entry = to_u8(slope * index as f32 / 255.0 + intercept);
            }
        }
        // https://drafts.fxtf.org/filter-effects/#attr-valuedef-type-gamma
        5 => {
            let amplitude = number_attribute(element, ak::fly_string_raw!("amplitude"), 1.0);
            let exponent = number_attribute(element, ak::fly_string_raw!("exponent"), 1.0);
            let offset = number_attribute(element, ak::fly_string_raw!("offset"), 0.0);
            for (index, entry) in result.iter_mut().enumerate() {
                *entry = to_u8(amplitude * ak::math::pow(index as f32 / 255.0, exponent) + offset);
            }
        }
        // https://drafts.fxtf.org/filter-effects/#attr-valuedef-type-identity
        _ => identity(&mut result),
    }
    result
}

/// The image an feImage draws, and what the builder needs to know of it, or none where it has no frame to draw.
fn set_image(primitive: &mut SvgFilterPrimitive, element: Element<'_>, dest_width: i32, dest_height: i32) {
    let values = &mut primitive.values;
    let Some(image_data) = svg_fe_image_element::image_data(NodeRef::from(element.node())) else {
        return;
    };
    // SAFETY: The element keeps its image data alive, and the filter graph is built on the main thread.
    let natural_size = unsafe { natural_size_of_image_data(image_data) };
    let mut natural_width = natural_size.width.value.to_float();
    let mut natural_height = natural_size.height.value.to_float();
    let aspect_ratio = if natural_size.has_aspect_ratio {
        natural_size.aspect_ratio_numerator.to_float() / natural_size.aspect_ratio_denominator.to_float()
    } else {
        0.0
    };
    // A vector image draws at whatever size it's asked for, letterboxing itself into a size of another aspect
    // ratio. So ask for a frame of the image's own aspect ratio, large enough to cover the filtered element,
    // but no larger along either axis than the largest frame that size would ask for anyway.
    // An image missing a width or a height (an SVG with only a viewBox, e.g.) still has an aspect ratio, which
    // the missing dimensions follow - so it fits the subregion at that ratio.
    if (natural_width <= 0.0 || natural_height <= 0.0) && aspect_ratio > 0.0 {
        if natural_width > 0.0 {
            natural_height = natural_width / aspect_ratio;
        } else if natural_height > 0.0 {
            natural_width = natural_height * aspect_ratio;
        } else {
            natural_width = aspect_ratio;
            natural_height = 1.0;
        }
    }
    let (mut frame_width, mut frame_height) = (dest_width, dest_height);
    if natural_width > 0.0 && natural_height > 0.0 && dest_width > 0 && dest_height > 0 {
        let largest_side = dest_width.max(dest_height) as f32;
        let scale = (dest_width as f32 / natural_width).max(dest_height as f32 / natural_height);
        let scale = scale.min(largest_side / natural_width.max(natural_height));
        frame_width = ((natural_width * scale).ceil() as i32).max(1);
        frame_height = ((natural_height * scale).ceil() as i32).max(1);
    }
    // SAFETY: The element keeps its image data alive.
    let frame = unsafe {
        web_html_decoded_image_data_frame(image_data, NodeRef::from(element.node()), frame_width, frame_height)
    };
    if frame.is_null() {
        return;
    }
    // SAFETY: C++ allocated the frame for us to adopt.
    let frame = unsafe { ImageFrameHandle::adopt(frame) };
    values.image_src_rect = IntRect {
        x: 0,
        y: 0,
        width: frame.width(),
        height: frame.height(),
    };
    values.image_natural_width = natural_width;
    values.image_natural_height = natural_height;
    let (align, meet_or_slice) = attribute_in_no_namespace(element, ak::fly_string_raw!("preserveAspectRatio"))
        .and_then(|value| parse_svg_preserve_aspect_ratio(value.units()))
        .unwrap_or((5, 0));
    values.image_preserve_aspect_ratio_align = align;
    values.image_preserve_aspect_ratio_meet_or_slice = meet_or_slice;
    primitive.image_frame = Some(frame);
}

/// The primitive that the child `element` of a filter is, or none where it is no primitive the builder supports.
fn filter_primitive(element: Element<'_>, dest_width: i32, dest_height: i32) -> Option<SvgFilterPrimitive> {
    use FfiSvgFilterPrimitiveKind as Kind;

    let class_id = element.node().class_id();
    let mut primitive = SvgFilterPrimitive {
        values: SvgFilterPrimitiveValues {
            operating_color_space: operating_color_space(element),
            ..SvgFilterPrimitiveValues::default()
        },
        in1: Vec::new(),
        in2: Vec::new(),
        result: Vec::new(),
        merge_inputs: Vec::new(),
        color_matrix_values: Vec::new(),
        component_transfer_tables: [None, None, None, None],
        image_frame: None,
    };
    let values = &mut primitive.values;

    // https://drafts.csswg.org/filter-effects-1/#FilterPrimitiveSubRegion
    // An attribute the primitive doesn't specify takes its value from the default subregion, which depends on the
    // primitive's inputs, so the builder resolves that.
    for (name, field, specified_bit) in [
        (ak::fly_string_raw!("x"), &mut values.subregion_x, SUBREGION_SPECIFIES_X),
        (ak::fly_string_raw!("y"), &mut values.subregion_y, SUBREGION_SPECIFIES_Y),
        (
            ak::fly_string_raw!("width"),
            &mut values.subregion_width,
            SUBREGION_SPECIFIES_WIDTH,
        ),
        (
            ak::fly_string_raw!("height"),
            &mut values.subregion_height,
            SUBREGION_SPECIFIES_HEIGHT,
        ),
    ] {
        if let Some(value) = number_percentage_attribute(element, name) {
            *field = value;
            values.subregion_specified |= specified_bit;
        }
    }

    let mut has_in1 = true;
    let mut has_in2 = false;
    if class_id == NodeClassId::SVGFEFloodElement {
        values.kind = Kind::Flood;
        set_flood(values, element);
        has_in1 = false;
    } else if class_id == NodeClassId::SVGFEBlendElement {
        values.kind = Kind::Blend;
        values.blend_mode = blend_mode(element);
        has_in2 = true;
    } else if class_id == NodeClassId::SVGFEComponentTransferElement {
        values.kind = Kind::ComponentTransfer;
        // https://drafts.fxtf.org/filter-effects/#feComponentTransferElement
        // * If more than one transfer function element of the same kind is specified, the last occurrence is to be
        //   used.
        // * If any of the transfer function elements are unspecified, the feComponentTransfer must be processed as
        //   if those transfer function elements were specified with their type attributes set to identity.
        let mut argb_function_elements = [None; 4];
        for child in element.node().children() {
            let channel = match child.class_id() {
                NodeClassId::SVGFEFuncAElement => 0,
                NodeClassId::SVGFEFuncRElement => 1,
                NodeClassId::SVGFEFuncGElement => 2,
                NodeClassId::SVGFEFuncBElement => 3,
                _ => continue,
            };
            argb_function_elements[channel] = child.as_element();
        }
        primitive.component_transfer_tables = argb_function_elements.map(|function| function.map(color_table));
    } else if class_id == NodeClassId::SVGFECompositeElement {
        values.kind = Kind::Composite;
        // https://drafts.fxtf.org/filter-effects/#element-attrdef-fecomposite-operator
        // NB: The operator is over where the attribute is not present, and unknown where it names no operator the
        //     builder knows.
        values.composite_operator = match attribute_in_no_namespace(element, ak::fly_string_raw!("operator")) {
            Some(_) => enumeration_attribute(
                element,
                ak::fly_string_raw!("operator"),
                &[
                    ("over", 1),
                    ("in", 2),
                    ("out", 3),
                    ("atop", 4),
                    ("xor", 5),
                    ("arithmetic", 6),
                    ("lighter", 7),
                ],
                0,
            ) as u8,
            None => 1,
        };
        values.k1 = number_attribute(element, ak::fly_string_raw!("k1"), 0.0);
        values.k2 = number_attribute(element, ak::fly_string_raw!("k2"), 0.0);
        values.k3 = number_attribute(element, ak::fly_string_raw!("k3"), 0.0);
        values.k4 = number_attribute(element, ak::fly_string_raw!("k4"), 0.0);
        has_in2 = true;
    } else if class_id == NodeClassId::SVGFEGaussianBlurElement {
        values.kind = Kind::GaussianBlur;
        // https://drafts.fxtf.org/filter-effects/#element-attrdef-fegaussianblur-stddeviation
        (values.std_deviation_x, values.std_deviation_y) =
            number_optional_number_attribute(element, ak::fly_string_raw!("stdDeviation"), 0.0);
    } else if class_id == NodeClassId::SVGFEColorMatrixElement {
        values.kind = Kind::ColorMatrix;
        // https://drafts.fxtf.org/filter-effects/#dom-svgfecolormatrixelement-type
        values.color_matrix_type = enumeration_attribute(
            element,
            ak::fly_string_raw!("type"),
            &[
                ("matrix", 1),
                ("saturate", 2),
                ("hueRotate", 3),
                ("luminanceToAlpha", 4),
            ],
            1,
        );
        primitive.color_matrix_values = number_list_attribute(element, ak::fly_string_raw!("values"));
    } else if class_id == NodeClassId::SVGFEImageElement {
        // https://drafts.csswg.org/filter-effects-1/#feImageElement
        // An feImage whose image can't be rendered produces transparent black, which the builder makes of an Image
        // primitive without a frame.
        values.kind = Kind::Image;
        set_image(&mut primitive, element, dest_width, dest_height);
        has_in1 = false;
    } else if class_id == NodeClassId::SVGFEMergeElement {
        values.kind = Kind::Merge;
        primitive.merge_inputs = element
            .node()
            .children()
            .filter(|child| child.class_id() == NodeClassId::SVGFEMergeNodeElement)
            .filter_map(Node::as_element)
            .map(|merge_node| name_attribute(merge_node, ak::fly_string_raw!("in")))
            .collect();
        has_in1 = false;
    } else if class_id == NodeClassId::SVGFEMorphologyElement {
        values.kind = Kind::Morphology;
        // https://drafts.fxtf.org/filter-effects/#element-attrdef-femorphology-operator
        values.morphology_operator = enumeration_attribute(
            element,
            ak::fly_string_raw!("operator"),
            &[("erode", 1), ("dilate", 2)],
            1,
        ) as u8;
        (values.radius_x, values.radius_y) =
            number_optional_number_attribute(element, ak::fly_string_raw!("radius"), 0.0);
    } else if class_id == NodeClassId::SVGFEOffsetElement {
        values.kind = Kind::Offset;
        values.dx = number_attribute(element, ak::fly_string_raw!("dx"), 0.0);
        values.dy = number_attribute(element, ak::fly_string_raw!("dy"), 0.0);
    } else if class_id == NodeClassId::SVGFEDropShadowElement {
        values.kind = Kind::DropShadow;
        // The initial value for stdDeviation is 2.
        (values.std_deviation_x, values.std_deviation_y) =
            number_optional_number_attribute(element, ak::fly_string_raw!("stdDeviation"), 2.0);
        values.dx = number_attribute(element, ak::fly_string_raw!("dx"), 2.0);
        values.dy = number_attribute(element, ak::fly_string_raw!("dy"), 2.0);
        set_flood(values, element);
    } else if class_id == NodeClassId::SVGFETurbulenceElement {
        values.kind = Kind::Turbulence;
        // https://drafts.csswg.org/filter-effects/#dom-svgfeturbulenceelement-type
        values.turbulence_type = enumeration_attribute(
            element,
            ak::fly_string_raw!("type"),
            &[("fractalNoise", 1), ("turbulence", 2)],
            2,
        );
        (values.base_frequency_x, values.base_frequency_y) =
            number_optional_number_attribute(element, ak::fly_string_raw!("baseFrequency"), 0.0);
        values.num_octaves = attribute_in_no_namespace(element, ak::fly_string_raw!("numOctaves"))
            .and_then(|value| parse_svg_integer(&code_units(value.units())))
            .unwrap_or(1);
        values.seed = number_attribute(element, ak::fly_string_raw!("seed"), 0.0);
        // https://drafts.csswg.org/filter-effects/#element-attrdef-feturbulence-stitchtiles
        values.turbulence_stitches_tiles = enumeration_attribute(
            element,
            ak::fly_string_raw!("stitchTiles"),
            &[("stitch", 1), ("noStitch", 2)],
            2,
        ) == 1;
        if values.turbulence_stitches_tiles {
            // FIXME: Use the correct width and height
            let user_units = |value: Option<FfiSvgNumberPercentage>| {
                value
                    .filter(|value| !value.is_percentage)
                    .map_or(0.0, |value| value.value)
            };
            values.stitch_tile_width = user_units(number_percentage_attribute(element, ak::fly_string_raw!("width")));
            values.stitch_tile_height = user_units(number_percentage_attribute(element, ak::fly_string_raw!("height")));
        }
        has_in1 = false;
    } else if class_id == NodeClassId::SVGFEDisplacementMapElement {
        values.kind = Kind::DisplacementMap;
        const CHANNEL_SELECTORS: [(&str, u16); 4] = [("R", 1), ("G", 2), ("B", 3), ("A", 4)];
        values.scale = number_attribute(element, ak::fly_string_raw!("scale"), 0.0);
        values.x_channel_selector =
            enumeration_attribute(element, ak::fly_string_raw!("xChannelSelector"), &CHANNEL_SELECTORS, 4);
        values.y_channel_selector =
            enumeration_attribute(element, ak::fly_string_raw!("yChannelSelector"), &CHANNEL_SELECTORS, 4);
        has_in2 = true;
    } else {
        return None;
    }

    if has_in1 {
        primitive.in1 = name_attribute(element, ak::fly_string_raw!("in"));
    }
    if has_in2 {
        primitive.in2 = name_attribute(element, ak::fly_string_raw!("in2"));
    }
    primitive.result = name_attribute(element, ak::fly_string_raw!("result"));
    Some(primitive)
}

/// Adds the primitives of the `<filter>` `filter` to `primitives_used`, those used so far by the filters applied
/// together, and answers whether that leaves them within what they may have between them. A filter list that does not
/// fails to apply.
pub(crate) fn filter_fits_primitive_budget(filter: Node<'_>, primitives_used: &mut usize) -> bool {
    // INTEROP: Other engines treat a filter with more than a few hundred primitives as an error, which also keeps a
    //          chain of thousands of primitives from overflowing the stack of the painter that applies them one by one,
    //          and from taking seconds to apply.
    const MAX_PRIMITIVES: usize = 256;
    for child in filter.children() {
        if child.as_element().is_some() {
            *primitives_used += 1;
            if *primitives_used > MAX_PRIMITIVES {
                return false;
            }
        }
    }
    true
}

/// The size that a filter of the box in `slot` renders the images it draws for.
pub(crate) fn filtered_box_size(rows: &impl GeometryRead, slot: NodeSlotId) -> IntSize {
    let rect = page_rect_or_default(rows, slot).on_page();
    let rect = enclosing_int_rect(FloatRect {
        x: rect.x.to_float(),
        y: rect.y.to_float(),
        width: rect.width.to_float(),
        height: rect.height.to_float(),
    });
    IntSize {
        width: rect.width,
        height: rect.height,
    }
}

/// Resolves the SVG filter that the `url()` value `url` of the filter list of the row in `slot` names, of the layout of
/// `document`, into `published`.
pub(crate) fn resolve_filter_reference(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    rows: &impl GeometryRead,
    slot: NodeSlotId,
    url: &StyleValueData,
    published: &mut PublishedSvgFilter,
) -> SvgPaintResourceResolution {
    let StyleValueData::Url(url) = url else {
        panic!("a filter reference is a url");
    };
    let mut units = Vec::new();
    url.url.units().append_to(&mut units);
    let filter = (units.len() > 1 && units[0] == u16::from(b'#'))
        .then(|| get_an_element_by_id(document, ak::Utf16StringUnits::Utf16(&units[1..])))
        .flatten()
        .filter(|element| element.class_id() == NodeClassId::SVGFilterElement);
    let Some(filter) = filter else {
        return SvgPaintResourceResolution::NotFound;
    };
    let filter = filter.read(main_thread);
    if !filter_fits_primitive_budget(filter, &mut 0) {
        return SvgPaintResourceResolution::NotFound;
    }
    // FIXME: A style update that stops at MAX_STYLE_UPDATE_PASSES can leave a resource in a hidden subtree without the
    //        style it restores to it, so such a resource waits for a later frame.
    let primitive_has_no_style = filter.children().any(|child| {
        child.class_id().is_a(NodeClassId::SVGElement)
            && child
                .as_element()
                .is_some_and(|element| element.installed_style().is_none())
    });
    if primitive_has_no_style {
        return SvgPaintResourceResolution::NotYet;
    }
    let size = filtered_box_size(rows, slot);
    push_filter_primitives(filter, published, size.width, size.height);
    published.vector_images_rendered_for = filter
        .children()
        .filter(|child| child.class_id() == NodeClassId::SVGFEImageElement)
        .filter_map(|child| svg_fe_image_element::image_data(NodeRef::from(child)))
        // SAFETY: The element keeps its image data alive.
        .any(|image_data| unsafe { facts_of(image_data) }.kind == DecodedImageKind::Vector)
        .then_some(size);
    SvgPaintResourceResolution::Resolved
}

/// The code units of the fragment of `url`, percent-decoded, if `url` is a URL of the document of `node`.
fn fragment_of_local_url(node: NodeRef, url: &ak::Utf16String) -> Option<Vec<u16>> {
    let units = code_units(url.as_units());
    if let Some(fragment) = units.strip_prefix(&[u16::from(b'#')]) {
        return Some(decode_fragment_identifier(fragment));
    }
    let url = node.document_object().encoding_parse_url(url.as_units())?;
    let document_url = node.document().document_core().url.get();
    if url.serialize(ExcludeFragment::Yes) != document_url.serialize(ExcludeFragment::Yes) {
        return None;
    }
    Some(decode_fragment_identifier(
        &url.fragment()?.encode_utf16().collect::<Vec<_>>(),
    ))
}

/// The filter graph of the `<filter>` that `url` in the filter list of the 2D context of `canvas` names, whose style is
/// up to date, for a bitmap of `width` by `height` pixels, if there is one that applies. Its primitives are added to
/// `primitives_used`, and `origin_clean` is unset if it draws an image that is not origin-clean.
pub(crate) fn resolve_canvas_filter_reference(
    main_thread: &mut MainThread<'_>,
    canvas: NodeRef,
    url: &ak::Utf16String,
    (width, height): (i32, i32),
    primitives_used: &mut usize,
    origin_clean: &mut bool,
) -> Option<PublishedSvgFilter> {
    let id = fragment_of_local_url(canvas, url).filter(|id| !id.is_empty())?;
    let filter = get_an_element_by_id(canvas.document(), ak::Utf16StringUnits::Utf16(&id))
        .filter(|element| element.class_id() == NodeClassId::SVGFilterElement)?;

    // A filter inside a display:none subtree isn't rendered, and leaves the draw unfiltered.
    let is_rendered = |element: Element<'_>| {
        element
            .installed_style()
            .is_some_and(|style| !style.computed_values().display().is_none())
    };
    let mut ancestor = Some(filter);
    while let Some(element) = ancestor.and_then(|node| node.read(main_thread).as_element()) {
        if !is_rendered(element) {
            return None;
        }
        ancestor = ancestor.and_then(NodeRef::parent);
    }

    // NB: Every filter a list refers to counts toward one budget, as a CSS filter's one resolved filter does.
    let filter = filter.read(main_thread);
    if !filter_fits_primitive_budget(filter, primitives_used) {
        return None;
    }
    // NB: An image that hasn't loaded yet draws nothing, since only the frames available now go to the compositor.
    let draws_cross_origin_image = filter
        .children()
        .filter(|child| child.class_id() == NodeClassId::SVGFEImageElement)
        .filter_map(|child| svg_fe_image_element::image_data(NodeRef::from(child)))
        // SAFETY: The element keeps its image data alive.
        .any(|image_data| unsafe { facts_of(image_data) }.is_cors_cross_origin.get());
    if draws_cross_origin_image {
        *origin_clean = false;
    }
    let mut published = PublishedSvgFilter::default();
    push_filter_primitives(filter, &mut published, width, height);
    Some(published)
}

/// Builds the filter graph of the `<filter>` `filter` into `published`, for an element whose painted size is
/// `dest_width` by `dest_height` device pixels: its filter region and each of its primitives, in order.
fn push_filter_primitives(filter: Node<'_>, published: &mut PublishedSvgFilter, dest_width: i32, dest_height: i32) {
    let filter_element = filter.as_element().expect("a filter is an element");

    let units_are_object_bounding_box = |name: usize, initial: u16| {
        enumeration_attribute(
            filter_element,
            name,
            &[("userSpaceOnUse", 1), ("objectBoundingBox", 2)],
            initial,
        ) == 2
    };
    // https://drafts.fxtf.org/filter-effects/#element-attrdef-filter-filterunits
    // https://drafts.fxtf.org/filter-effects/#element-attrdef-filter-primitiveunits
    published.region = FfiSvgFilterRegion {
        filter_units_are_object_bounding_box: units_are_object_bounding_box(ak::fly_string_raw!("filterUnits"), 2),
        primitive_units_are_object_bounding_box: units_are_object_bounding_box(
            ak::fly_string_raw!("primitiveUnits"),
            1,
        ),
        // If the attribute is not specified, the effect is as if a value of -10% (x, y) or 120% (width, height) were
        // specified.
        x: number_percentage_attribute(filter_element, ak::fly_string_raw!("x")).unwrap_or(percentage(-10.0)),
        y: number_percentage_attribute(filter_element, ak::fly_string_raw!("y")).unwrap_or(percentage(-10.0)),
        width: number_percentage_attribute(filter_element, ak::fly_string_raw!("width")).unwrap_or(percentage(120.0)),
        height: number_percentage_attribute(filter_element, ak::fly_string_raw!("height")).unwrap_or(percentage(120.0)),
    };

    for child in filter.children() {
        let Some(element) = child.as_element() else {
            continue;
        };
        if let Some(primitive) = filter_primitive(element, dest_width, dest_height) {
            published.primitives.push(primitive);
        }
    }
}
