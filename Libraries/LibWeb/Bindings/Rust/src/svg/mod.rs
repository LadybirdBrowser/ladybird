/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVG interfaces implemented in C++ that Rust implements, the SVG data type and list interfaces, and
//! the interfaces of SVG Animations, https://svgwg.org/specs/animations/

pub(crate) mod filter_primitive_standard_attributes;
pub(crate) mod reflection;
pub(crate) mod svg_angle;
pub(crate) mod svg_animated_angle;
pub(crate) mod svg_animated_boolean;
pub(crate) mod svg_animated_enumeration;
pub(crate) mod svg_animated_integer;
pub(crate) mod svg_animated_length;
pub(crate) mod svg_animated_length_list;
pub(crate) mod svg_animated_number;
pub(crate) mod svg_animated_number_list;
pub(crate) mod svg_animated_points;
pub(crate) mod svg_animated_preserve_aspect_ratio;
pub(crate) mod svg_animated_rect;
pub(crate) mod svg_animated_string;
pub(crate) mod svg_animated_transform_list;
pub(crate) mod svg_circle_element;
pub(crate) mod svg_clip_path_element;
pub(crate) mod svg_component_transfer_function_element;
pub(crate) mod svg_element;
pub(crate) mod svg_ellipse_element;
pub(crate) mod svg_filter_element;
pub(crate) mod svg_foreign_object_element;
pub(crate) mod svg_geometry_element;
pub(crate) mod svg_gradient_element;
pub(crate) mod svg_graphics_element;
pub(crate) mod svg_image_element;
pub(crate) mod svg_length;
pub(crate) mod svg_length_list;
pub(crate) mod svg_line_element;
pub(crate) mod svg_linear_gradient_element;
pub(crate) mod svg_list;
pub(crate) mod svg_marker_element;
pub(crate) mod svg_mask_element;
pub(crate) mod svg_number;
pub(crate) mod svg_number_list;
pub(crate) mod svg_pattern_element;
pub(crate) mod svg_point_list;
pub(crate) mod svg_polygon_element;
pub(crate) mod svg_polyline_element;
pub(crate) mod svg_preserve_aspect_ratio;
pub(crate) mod svg_radial_gradient_element;
pub(crate) mod svg_rect_element;
pub(crate) mod svg_script_element;
pub(crate) mod svg_stop_element;
pub(crate) mod svg_string_list;
pub(crate) mod svg_style_element;
pub(crate) mod svg_text_content_element;
pub(crate) mod svg_text_path_element;
pub(crate) mod svg_transform;
pub(crate) mod svg_transform_list;
pub(crate) mod svg_unit_types;
pub(crate) mod svg_uri_reference;
pub(crate) mod svg_use_element;
pub(crate) mod svga_element;
pub(crate) mod svgfe_blend_element;
pub(crate) mod svgfe_color_matrix_element;
pub(crate) mod svgfe_component_transfer_element;
pub(crate) mod svgfe_composite_element;
pub(crate) mod svgfe_convolve_matrix_element;
pub(crate) mod svgfe_diffuse_lighting_element;
pub(crate) mod svgfe_displacement_map_element;
pub(crate) mod svgfe_distant_light_element;
pub(crate) mod svgfe_drop_shadow_element;
pub(crate) mod svgfe_flood_element;
pub(crate) mod svgfe_gaussian_blur_element;
pub(crate) mod svgfe_image_element;
pub(crate) mod svgfe_merge_element;
pub(crate) mod svgfe_merge_node_element;
pub(crate) mod svgfe_morphology_element;
pub(crate) mod svgfe_offset_element;
pub(crate) mod svgfe_point_light_element;
pub(crate) mod svgfe_specular_lighting_element;
pub(crate) mod svgfe_spot_light_element;
pub(crate) mod svgfe_turbulence_element;
pub(crate) mod svgm_path_element;
pub(crate) mod svgsvg_element;
pub(crate) mod time_event;
