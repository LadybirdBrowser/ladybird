/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The browser transfers HTML buffers to C++, so both sides must use the same allocator.
#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub(crate) mod cow_column;
pub(crate) mod cow_map;
#[cfg(not(test))]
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
pub(crate) mod heap_size;
#[cfg(not(test))]
pub mod incremental_document_parser;
pub(crate) mod main_thread_cell;
#[cfg(test)]
mod url_test_stubs;
pub(crate) use libcompositing_rust::fast_hash;

pub(crate) mod animations;
pub mod crypto;
pub(crate) mod css;
pub mod dom;
pub mod domurl;
pub mod editing;
pub mod html;
pub(crate) mod layout;
pub(crate) mod mathml;
pub(crate) mod namespace;
pub(crate) mod paint_stage;
pub(crate) mod painting;
pub(crate) mod platform;
pub(crate) mod render_state;
pub mod selection;
pub(crate) mod stage;
pub(crate) mod stage_thread;
pub(crate) mod style_layout_pool;
pub(crate) mod svg;
pub(crate) mod translation;
pub mod web_audio;

// What libweb_bindings_rust, whose interfaces are implemented in Rust, uses of this crate.
pub use animations::animation::AnimationRecordRef;
pub use animations::bindings_api as web_animations;
pub use css::declaration_block::{CssomDeclarationContext, DeclarationBlock as NativeDeclarationBlock};
pub use css::font_feature_values::FontFeatureValuesRuleKind;
pub use css::media_list::{MediaList as NativeMediaList, MediaListDeleteResult, MediaQueries as NativeMediaQueries};
pub use css::parser::syntax_parser::is_accepted_position_try_property;
pub use css::parser::value_parser::{
    IntersectionObserverMargin, parse_an_intersection_observer_margin, serialize_intersection_observer_margins,
};
pub use css::rule::cssom;
pub use css::rule::{NativeRule, NativeRuleList, NativeRuleType, RuleInsertionResult, RuleRemovalResult};
pub use css::style::sheet_input::media_queries_match_document;
/// The state and the steps of font faces and font computers that are not objects.
pub mod fonts {
    pub use crate::css::media_features::FfiViewportSize;
    pub use crate::css::style::font_computer::{AddFontFaces, FontComputerState};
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
pub use css::style::scope_sheets;
pub use css::style::sheet_input;
pub use css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};

/// Public surface used by `ua_stylesheet_compiler` and the generated `PreparsedUserAgentStyleSheets.rs`.
pub mod ua_stylesheets {
    pub use crate::css::calc::{CalcNodeHandle, CalcNumericValue, FfiNumericType, StaticCalcExpr, StaticCalcNode};
    pub use crate::css::counter_style::CounterStyleData;
    pub use crate::css::css_string::{CssString, CssStringList, StaticCssString};
    pub use crate::css::declaration_block::{DeclarationEntry, SharedDeclarationBlock, StaticDeclarationBlock};
    pub use crate::css::descriptor_block::{DescriptorBlockData, DescriptorData};
    pub use crate::css::keyframes::KeyframeData;
    pub use crate::css::layer_names::LayerNames;
    pub use crate::css::media_list::MediaListData;
    pub use crate::css::namespace_rule::NamespaceRuleData;
    pub use crate::css::parser::query_parser::FfiQueryHandle;
    pub use crate::css::parser::syntax_parser::{
        ParsedDeclarationList, ParsedRule, ParsedRuleChild, ParsedRuleKind, ParsedRulePayload, ParsedStyleSheet,
        RuleSelectors,
    };
    pub use crate::css::selector::Direction;
    pub use crate::css::selector_arena::{
        ArgumentRare, AttributeRare, Component, ComponentBits, ListStart, NthRare, PoolRange, PseudoElementRare,
        PseudoElementRareValue, QualifiedRare, SelectorArena, SelectorArenaSerial,
    };
    pub use crate::css::static_data::{
        PreparsedUserAgentStyleSheets, StaticArc, StaticArcInner, StaticAtomEntry, StaticSlice, StaticThinSlice,
        UserAgentStyleSheetKind, register_preparsed_ua_stylesheets,
    };
    pub use crate::css::style::index::StyleAtomID;
    pub use crate::css::style::pipeline::compute::WrittenValueChecks;
    pub use crate::css::style::pipeline::rule_store::StaticBlockCascadeData;
    pub use crate::css::style_value::{
        BackgroundSizePayload, BorderImageSlicePayload, BorderRadiusPayload, BorderRadiusRectPayload,
        CalculatedPayload, ColorBase, ColorFunctionPayload, ColorMixPayload, ColorSchemePayload, ContentPayload,
        CounterDefinitionsPayload, CounterPayload, CounterStylePayload, CounterStyleSystemPayload, FunctionPayload,
        GridTrackPlacementPayload, LightDarkPayload, PositionPayload, RatioPayload, RectPayload, RetainedByteList,
        RetainedCounterDefinition, RetainedCounterDefinitionList, RetainedNumericRangeByType, RetainedNumericRangeList,
        RetainedPropertyIdList, RetainedStyleValueData, RetainedStyleValueDataList, ScrollbarColorPayload,
        ShadowPayload, ShorthandPayload, StaticRetainedStyleValueDataList, StaticUnresolvedLatin1, StyleValueBox,
        StyleValueData, TransformationPayload, UnresolvedBox,
    };
    pub use crate::css::style_value_arc::{StyleValueAllocation, StyleValueArc};
    pub use crate::css::thin_slice::ThinSlice;
    pub use crate::css::ua_stylesheet_codegen::compile_ua_stylesheets;
}
pub use layout::bidi::BidiLine;
pub use layout::paint_timing;

/// The names of the CSS properties and of their legacy aliases, which have an accessor on CSSStyleProperties, each with
/// the ID of its property, as a Web::CSS::PropertyID.
pub fn css_property_names() -> impl Iterator<Item = (&'static str, u16)> {
    css::property_metadata::PROPERTY_NAME_LOOKUP.iter().copied()
}
pub use css::canvas_values;
pub use css::image_resource_key;
pub use css::serialize::TextSink;
pub use css::typed_om;
pub use html::media::media_element_playback_manager;
pub use painting::svg_filter::build_canvas_filter;
pub use svg::animation as svg_animation;
pub use svg::svg_length_value;
pub use svg::svg_svg_element::{
    current_translate_is_writable as svg_current_translate_is_writable,
    set_current_translate as svg_set_current_translate,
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

unsafe fn bytes_from_raw<'a>(bytes: *const u8, len: usize) -> Option<&'a [u8]> {
    unsafe {
        if len == 0 {
            return Some(&[]);
        }
        if bytes.is_null() {
            ak::warnln!("bytes_from_raw: null pointer with non-zero length {len}");
            return None;
        }
        Some(ak::slice_from_raw_parts(bytes, len))
    }
}
