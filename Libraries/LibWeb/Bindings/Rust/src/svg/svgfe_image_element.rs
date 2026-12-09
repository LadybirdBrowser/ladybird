/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEImageElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEImageElement

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};
pub(crate) use crate::svg::svg_fit_to_view_box::preserve_aspect_ratio;
pub(crate) use crate::svg::svg_uri_reference::href;
