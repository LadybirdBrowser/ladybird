/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod attribute_parser;
mod parser;
mod path_parser;
pub(crate) mod stroke_style;

pub use attribute_parser::{parse_svg_integer, parse_svg_preserve_aspect_ratio};
pub use path_parser::*;
