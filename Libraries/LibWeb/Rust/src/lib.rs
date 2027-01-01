/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

#[cfg(test)]
#[path = "../../../../Tests/LibRegex/unicode_test_stubs.rs"]
mod unicode_test_stubs;

pub(crate) mod cow_column;
pub(crate) mod cow_map;
pub mod encoding_declaration_prescan;
pub mod encoding_detection;
#[cfg(not(test))]
pub mod encoding_sniffing;
pub(crate) mod fork;
pub(crate) mod fork_vec;
#[cfg(test)]
mod gc_test_stubs;
#[cfg(test)]
mod gfx_test_stubs;
pub(crate) use libweb_css_parser::heap_size;
#[cfg(test)]
#[path = "../../../../Tests/LibWeb/css_test_stubs.rs"]
mod css_test_stubs;
#[cfg(not(test))]
pub mod incremental_document_parser;
pub(crate) mod main_thread_cell;
#[cfg(test)]
#[path = "../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;
// The unit tests link the C++ libraries through it that the library's users do.
#[cfg(test)]
use ladybird_test_links as _;
pub(crate) use libcompositing_rust::fast_hash;

pub(crate) mod animations;
pub mod bindings_hooks;
pub mod compositor;
pub mod crypto;
pub(crate) mod css;
pub mod dom;
pub mod domurl;
pub mod editing;
pub mod html;
pub mod image_decoder;
pub(crate) mod layout;
pub(crate) mod mathml;
pub(crate) mod namespace;
pub mod page;
pub(crate) mod paint_stage;
pub(crate) mod painting;
pub(crate) use libweb_css_parser::platform;
pub(crate) mod render_state;
pub mod selection;
pub mod service_worker;
pub(crate) mod stage;
pub(crate) mod stage_thread;
pub(crate) mod style_layout_pool;
pub(crate) mod svg;
pub mod thread_pool;
pub mod translation;
mod unicode;
pub mod webdriver;

// What libweb_bindings_rust, whose interfaces are implemented in Rust, uses of this crate.
pub use animations::animation::AnimationRecordRef;
pub use animations::bindings_api as web_animations;
pub use css::custom_property_registration;
pub use css::declaration_block::{
    CssomDeclarationContext, DeclarationBlock as NativeDeclarationBlock, SharedDeclarationBlock,
};
pub use css::descriptor_metadata::at_rule_id;
pub use css::font_feature_values::FontFeatureValuesRuleKind;
pub use css::media_list::{MediaList as NativeMediaList, MediaListDeleteResult, MediaQueries as NativeMediaQueries};
/// https://drafts.csswg.org/css-values-5/#request-url-modifiers
pub mod request_url_modifiers {
    pub use crate::css::css_enums::{cross_origin_modifier_value, referrer_policy_modifier_value};
    pub use crate::css::style_value::RetainedRequestUrlModifier;
}
pub use css::parser::syntax_parser::ParsedStyleSheet;
pub use css::parser::syntax_parser::is_accepted_position_try_property;
pub use css::parser::value_parser::{
    IntersectionObserverMargin, parse_an_intersection_observer_margin, serialize_intersection_observer_margins,
};
pub use css::property_metadata::property_id;
pub use css::rule::cssom;
pub use css::rule::{NativeRule, NativeRuleList, NativeRuleType, RuleInsertionResult, RuleRemovalResult};
pub use css::style::sheet_input::media_queries_match_document;
/// The state and the steps of font faces and font computers that are not objects.
pub mod fonts {
    pub use crate::css::media_features::FfiViewportSize;
    pub use crate::css::style::font_computer::{AddFontFaces, FontComputerHooks, FontComputerState};
    pub use crate::css::style::font_face_descriptors::{FontDisplay, FontFaceDescriptor, FontFaceKey, FontFaceValues};
    pub use crate::css::style::font_face_snapshot::{FontFaceGroup, FontFaceTable, PublishedFontFace};
    pub use crate::css::style::font_face_sources::{FontLoadKey, LoadableFontSource, loadable_font_sources};
    pub use crate::css::style::sheet_fonts::{
        FontFaceRuleDescriptors, FontFaceRuleId, FontRule, effective_font_face_rules, families_with_font_values,
        font_face_rules_of_document, font_rules, font_rules_of_rule, length_resolution_context_of_document,
        set_font_face_rule_descriptor,
    };
    pub use crate::css::style::{PublishedFontFaces, scope_sheets::ScopeSheet};
    pub use crate::css::style_compute::FfiLengthResolutionContext;
}
pub use css::style::applied_rules;
pub use css::style::computed_style_read;
pub use css::style::environment_changes;
pub use css::style::inspected_style;
pub use css::style::scope_sheets;
pub use css::style::sheet_imports::StyleSheetImport;
pub use css::style::sheet_input;
pub use css::style::sheet_parsing::FetchedStyleSheet;
pub use css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag, StyleSheetSource};
pub use html::event_loop::task::run_in_decoded_svg_document;

pub use layout::bidi::BidiLine;
pub use layout::paint_timing;
pub use layout::text_chunker::for_each_font_run;
pub use libweb_css_parser::ua_stylesheets;

pub mod typed_om {
    pub use crate::css::table_group_builder::{parse_a_string_into_an_abstract_matrix, transform_matrix};
    pub use crate::css::typed_om::*;
}

pub use css::canvas_values;
pub use css::image_resource_key;
/// The names of the CSS properties and of their legacy aliases, which have an accessor on CSSStyleProperties, each with
/// the ID of its property, as a Web::CSS::PropertyID.
pub use css::property_metadata::PROPERTY_NAME_LOOKUP as CSS_PROPERTY_NAMES;
pub use css::serialize::TextSink;
pub use html::media::media_element_playback_manager;
pub use painting::svg_filter::build_canvas_filter;
pub use svg::animation as svg_animation;
pub use svg::parse_svg_order;
pub use svg::svg_length_value;
pub use svg::svg_svg_element::{
    current_scale as svg_current_scale, current_translate_is_writable as svg_current_translate_is_writable,
    set_current_scale as svg_set_current_scale, set_current_translate as svg_set_current_translate,
};
pub use svg::{
    TRANSFORM_MATRIX, TRANSFORM_ROTATE, TRANSFORM_SCALE, TRANSFORM_SKEW_X, TRANSFORM_SKEW_Y, TRANSFORM_TRANSLATE,
    gfx_path_from_path_data, parse_svg_angle, parse_svg_integer, parse_svg_length_list, parse_svg_number,
    parse_svg_number_optional_number, parse_svg_number_percentage, parse_svg_points, parse_svg_preserve_aspect_ratio,
    parse_svg_table_values, parse_svg_transform, parse_svg_view_box,
};

/// The red, green, blue and alpha of a CSS <color> in ASCII that needs nothing to be resolved against, or None for any
/// other value, as the color cache of the 2D canvas contexts parses it.
pub fn parse_simple_color_ascii(source: &[u8]) -> Option<[u8; 4]> {
    css::parser::color_parser::parse_simple_color(source.into())
}

/// The red, green, blue and alpha of a CSS <color> in UTF-16 that needs nothing to be resolved against, or None for any
/// other value, as the color cache of the 2D canvas contexts parses it.
pub fn parse_simple_color_utf16(source: &[u16]) -> Option<[u8; 4]> {
    css::parser::color_parser::parse_simple_color(source.into())
}

/// The red, green, blue and alpha of an 8-bit sRGB color converted to the predefined color space of a 2D canvas (the
/// underlying value of a Web::Bindings::PredefinedColorSpace), and clipped to its gamut, as the 'relative-colorimetric'
/// rendering intent does. https://html.spec.whatwg.org/multipage/canvas.html#predefinedcolorspace
pub fn srgb_color_in_predefined_color_space(color: [u8; 4], predefined_color_space: u8) -> [u8; 4] {
    css::color_resolution::srgb_color_in_predefined_color_space(color, predefined_color_space)
}

/// https://drafts.csswg.org/css-images-3/#default-sizing
/// The concrete object size of an object with the natural width, height and aspect ratio (as raw CSSPixels values) and
/// no specified size, against the default object size, in whole pixels.
pub fn concrete_object_size_without_specified_size(
    natural_width: Option<i32>,
    natural_height: Option<i32>,
    natural_aspect_ratio: Option<(i32, i32)>,
    default_object_size: (i32, i32),
) -> (i32, i32) {
    use css::css_pixels::{CssPixelSize, CssPixels};
    use layout::replaced_sizing::{Fraction, SizeWithAspectRatio, run_default_sizing_algorithm};
    let natural = SizeWithAspectRatio {
        width: natural_width.map(CssPixels::from_raw),
        height: natural_height.map(CssPixels::from_raw),
        aspect_ratio: natural_aspect_ratio.map(|(numerator, denominator)| {
            Fraction::of(CssPixels::from_raw(numerator), CssPixels::from_raw(denominator))
        }),
    };
    let default_object_size = CssPixelSize::new(
        CssPixels::from_integer(i64::from(default_object_size.0)),
        CssPixels::from_integer(i64::from(default_object_size.1)),
    );
    let size = run_default_sizing_algorithm(None, None, &natural, default_object_size);
    (size.width.to_int(), size.height.to_int())
}

// NB: Only C++ calls into the HTML tokenizer and parser, so nothing in this crate names them. Linking the crate keeps
//     their extern "C" functions in the static library.
extern crate libweb_html_tokenizer;

use crate::rust_panic::abort_on_panic;
