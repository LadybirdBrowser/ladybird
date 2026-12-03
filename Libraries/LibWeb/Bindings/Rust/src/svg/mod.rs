/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVG interfaces implemented in C++ that Rust implements, the angle, boolean, enumeration, integer,
//! rect, string and preserveAspectRatio interfaces, and the interfaces of SVG Animations, https://svgwg.org/specs/animations/

pub(crate) mod svg_angle;
pub(crate) mod svg_animated_angle;
pub(crate) mod svg_animated_boolean;
pub(crate) mod svg_animated_enumeration;
pub(crate) mod svg_animated_integer;
pub(crate) mod svg_animated_preserve_aspect_ratio;
pub(crate) mod svg_animated_rect;
pub(crate) mod svg_animated_string;
pub(crate) mod svg_preserve_aspect_ratio;
pub(crate) mod svga_element;
pub(crate) mod time_event;
