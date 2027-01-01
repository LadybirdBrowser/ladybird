/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod calc;
pub mod calc_size;
pub mod color_conversion;
pub mod color_interpolation;
pub mod color_resolution;
pub mod computed_value_types;
pub mod computed_values;
pub mod container_conditions;
pub mod counter_style;
pub mod css_enums;
pub mod css_path;
pub mod css_string;
pub mod declaration_block;
pub mod deferred_string_releases;
pub mod descriptor_block;
pub mod descriptor_metadata;
pub mod display;
pub mod ffi_support;
pub mod font_feature_values;
pub mod font_palette_values;
pub mod function_signature;
pub mod image_type;
pub(crate) mod import_rule;
pub mod keyframes;
pub mod layer_names;
pub(crate) mod math_functions;
pub mod media_features;
pub mod media_list;
pub mod named_colors;
pub mod namespace_rule;
pub mod parser;
pub mod property_metadata;
pub(crate) mod property_rule;
pub mod retained_fly_string;
pub mod rule;
pub(crate) mod scope_selectors;
pub mod selector;
pub mod selector_arena;
pub mod selector_operations;
pub mod selector_parser;
pub mod selector_serialization;
pub(crate) mod selector_tree;
pub mod serialize;
pub mod static_data;
pub mod style;
pub mod style_compute;
pub mod style_rule;
pub mod style_value;
pub mod style_value_arc;
pub mod table_group_builder;
pub mod thin_slice;
pub mod transform_functions;
pub mod typed_om;
pub(crate) mod ua_stylesheet_codegen;
pub mod value_codes;

pub use libcompositing_rust::{css_pixels, easing};
pub use libweb_css_syntax::css_tokenizer;

pub mod dimension_units {
    include!(concat!(env!("OUT_DIR"), "/dimension_units_generated.rs"));
}
