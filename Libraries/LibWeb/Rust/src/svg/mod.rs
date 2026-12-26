/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod animation;
mod attribute_parser;
pub(crate) mod box_kinds;
pub(crate) mod conditional_processing;
pub(crate) mod filter;
pub(crate) mod focus;
pub(crate) mod geometry;
pub(crate) use libweb_css_parser::svg::marker;
pub(crate) mod paint_servers;
use libweb_css_parser::svg::{parser, path_parser};
pub(crate) mod referrers;
pub(crate) mod reflected_objects;
pub(crate) mod resources;
pub(crate) mod stroke_style;
pub(crate) mod style_references;
pub(crate) mod svg_element;
pub(crate) mod svg_fe_image_element;
pub(crate) mod svg_image_element;
pub mod svg_length_value;
pub(crate) mod svg_svg_element;
pub(crate) mod text;
pub(crate) mod use_element;
pub(crate) mod view_box;

pub use attribute_parser::parse_svg_order;
pub use attribute_parser::{
    TRANSFORM_MATRIX, TRANSFORM_ROTATE, TRANSFORM_SCALE, TRANSFORM_SKEW_X, TRANSFORM_SKEW_Y, TRANSFORM_TRANSLATE,
    parse_svg_angle, parse_svg_integer, parse_svg_number, parse_svg_number_optional_number,
    parse_svg_number_percentage, parse_svg_points, parse_svg_preserve_aspect_ratio, parse_svg_table_values,
    parse_svg_transform, parse_svg_view_box,
};
pub use path_parser::*;
pub use text::parse_svg_length_list;
