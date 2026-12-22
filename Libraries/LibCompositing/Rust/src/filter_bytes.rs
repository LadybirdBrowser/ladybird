/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The device-pixel filter functions hosts build filter graphs from outside the style system.

use libgfx_rust::filter::{Filter, MAXIMUM_FILTER_DEPTH};
use libipc_rust::wire::{Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[repr(u8)]
pub enum FfiFilterFunctionKind {
    Blur,
    DropShadow,
    Color,
    HueRotate,
}

/// One function of a CSS filter list with its lengths already in device pixels, for a host that
/// builds filter graphs outside the style system: compositor animation samples and canvas filters.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[repr(C)]
pub struct FfiFilterFunction {
    pub kind: FfiFilterFunctionKind,
    /// The blur radius, drop shadow radius, color operation amount, or hue rotation in degrees.
    pub amount: f32,
    /// Drop shadow only.
    pub offset_x: f32,
    pub offset_y: f32,
    pub color: libgfx_rust::Color,
    /// Color only.
    pub color_operation: libgfx_rust::ColorFilterType,
}

impl From<FfiFilterFunction> for Filter {
    fn from(function: FfiFilterFunction) -> Self {
        match function.kind {
            FfiFilterFunctionKind::Blur => Filter::blur(function.amount, function.amount, None),
            FfiFilterFunctionKind::DropShadow => Filter::drop_shadow(
                function.offset_x,
                function.offset_y,
                function.amount,
                function.color,
                None,
            ),
            FfiFilterFunctionKind::Color => Filter::color(function.color_operation, function.amount, None),
            FfiFilterFunctionKind::HueRotate => Filter::hue_rotate(function.amount, None),
        }
    }
}

/// One graph applying each function to the output of the one before it, so the last function in
/// the list ends up outermost; `None` for an empty list. Each function nests the graph one level
/// deeper, so a list with more functions than a graph may nest deep has no graph either.
pub fn filter_functions_graph(functions: impl IntoIterator<Item = Filter>) -> Option<Filter> {
    let mut graph = None;
    for (index, mut outer) in functions.into_iter().enumerate() {
        if index == MAXIMUM_FILTER_DEPTH {
            return None;
        }
        if let Some(inner) = graph {
            match &mut outer {
                Filter::Blur { input, .. }
                | Filter::DropShadow { input, .. }
                | Filter::ColorFilter { input, .. }
                | Filter::HueRotate { input, .. }
                    if input.is_none() =>
                {
                    *input = Some(Box::new(inner));
                }
                _ => outer = Filter::compose(outer, inner),
            }
        }
        graph = Some(outer);
    }
    graph
}

#[cfg(test)]
mod tests {
    use super::*;
    use libgfx_rust::{Color, ColorFilterType};

    #[test]
    fn device_pixel_functions_lower_the_same_way() {
        let drop_shadow = FfiFilterFunction {
            kind: FfiFilterFunctionKind::DropShadow,
            amount: 3.0,
            offset_x: 1.0,
            offset_y: 2.0,
            color: Color(0x7f00ff00),
            color_operation: ColorFilterType::Brightness,
        };
        let invert = FfiFilterFunction {
            kind: FfiFilterFunctionKind::Color,
            amount: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            color: Color::TRANSPARENT,
            color_operation: ColorFilterType::Invert,
        };
        assert_eq!(filter_functions_graph([]), None);
        assert_eq!(
            filter_functions_graph([drop_shadow, invert].map(Filter::from)),
            Some(Filter::color(
                ColorFilterType::Invert,
                1.0,
                Some(Filter::drop_shadow(1.0, 2.0, 3.0, Color(0x7f00ff00), None))
            ))
        );
    }

    #[test]
    fn a_filter_with_its_own_input_keeps_it() {
        let inner = Filter::hue_rotate(45.0, None);
        let outer = Filter::gaussian_blur(2.0, 2.0, Some(Filter::hue_rotate(90.0, None)));
        assert_eq!(
            filter_functions_graph([inner.clone(), outer.clone()]),
            Some(Filter::compose(outer, inner))
        );
    }

    #[test]
    fn a_list_with_too_many_functions_has_no_graph() {
        // The walks of a graph this deep need more stack than a test thread has in an unoptimized build.
        let with_a_large_stack = std::thread::Builder::new().stack_size(64 << 20);
        let test = || {
            let functions = |count| std::iter::repeat_n(Filter::hue_rotate(0.0, None), count);
            let longest = filter_functions_graph(functions(MAXIMUM_FILTER_DEPTH)).unwrap();
            assert!(longest.serialize_within_maximum_depth().is_some());
            assert_eq!(filter_functions_graph(functions(MAXIMUM_FILTER_DEPTH + 1)), None);
        };
        with_a_large_stack.spawn(test).unwrap().join().unwrap();
    }
}
