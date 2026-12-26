/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(test)]
pub(crate) use libweb_css_parser::css::ffi_stats;
pub(crate) use libweb_css_parser::css::{
    calc, calc_size, color_conversion, color_interpolation, color_resolution, container_conditions, css_enums,
    css_path, css_pixels, css_string, css_tokenizer, declaration_block, descriptor_block, descriptor_metadata, display,
    easing, ffi_support, font_palette_values, function_signature, media_list, named_colors, parser, property_metadata,
    retained_fly_string, selector, selector_arena, selector_operations, selector_parser, selector_serialization,
    serialize, static_data, style_value, style_value_arc, thin_slice, typed_om, value_codes,
};

pub(crate) mod absolutize;
pub mod animated_overlay;
pub mod animation;
pub mod canvas_values;
pub mod cascaded_properties;
pub(crate) mod computed_color;
pub mod computed_longhand_table;
pub mod computed_value_types;
pub(crate) mod computed_value_views;
pub mod computed_values;
pub(crate) mod counter_representation;
pub(crate) mod counter_style;
pub mod custom_properties;
pub mod custom_property_registration;
pub(crate) mod dom_selector_matching;
pub(crate) mod element_states;
pub(crate) mod font_feature_values;
pub(crate) mod font_matching;
pub(crate) mod host_shared;
pub mod image_resource_key;
pub mod inline_style_blocks;
pub(crate) mod media_features;
pub(crate) mod resolved_value;
pub(crate) mod rule;
pub mod scroll_state;
pub(crate) mod state_invalidation;
pub mod style;
pub mod style_compute;
pub(crate) mod style_sheet;
pub(crate) mod svg_paint;
pub mod table_group_builder;
pub(crate) mod transform_functions;
pub mod transition;
