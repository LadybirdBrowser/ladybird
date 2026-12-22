/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::color_resolution::{ColorResolutionInput, EMPTY_INPUT, Rgba, to_color};
use crate::css::computed_value_types::{InheritedTextValues, InheritedUIValues};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::style_value::StyleValueData;

/// What a color resolves against in a computed style: the used color-scheme picks `light-dark()`
/// branches and system colors, and the computed `color` is what `currentcolor` names. A missing group
/// leaves its part unset. The values resolved here are absolutized, so no length context is needed.
pub(crate) fn for_style_groups<'a>(
    inherited_ui_values: Option<&'a InheritedUIValues>,
    inherited_text_values: Option<&'a InheritedTextValues>,
) -> ColorResolutionInput<'a> {
    ColorResolutionInput {
        scheme: inherited_ui_values.map(|values| values.color_scheme),
        current_color: inherited_text_values.map(|values| Rgba::from_packed(values.color)),
        current_color_value: inherited_text_values.and_then(|values| unsafe {
            // SAFETY: A non-null handle points at the style value the group payload retains.
            values.color_style_value.pointer.cast::<StyleValueData>().as_ref()
        }),
        length: None,
        channels: None,
    }
}

pub(crate) fn for_style(style: ComputedValuesView<'_>) -> ColorResolutionInput<'_> {
    for_style_groups(Some(style.inherited_ui()), Some(style.inherited_text()))
}

/// # Safety
/// `style` must be null or point at an `FfiColorResolutionStyle` whose group payloads are live for `'a`.
pub(crate) unsafe fn for_ffi_style<'a>(style: *const FfiColorResolutionStyle) -> ColorResolutionInput<'a> {
    // SAFETY: Guaranteed by the caller.
    let Some(style) = (unsafe { style.as_ref() }) else {
        return EMPTY_INPUT;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        for_style_groups(
            style.inherited_ui_values.cast::<InheritedUIValues>().as_ref(),
            style.inherited_text_values.cast::<InheritedTextValues>().as_ref(),
        )
    }
}

/// The computed style a color resolves against, as the host names it: the element's or layout node's
/// InheritedUIValues and InheritedTextValues group payloads, either of which may be null.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiColorResolutionStyle {
    pub inherited_ui_values: *const core::ffi::c_void,
    pub inherited_text_values: *const core::ffi::c_void,
}

/// A resolved color handed back to C++; `resolved` is false when the value names no color.
#[repr(C)]
pub struct FfiResolvedColorValue {
    pub resolved: bool,
    pub rgba: [u8; 4],
}

/// Resolves a parsed style value to an sRGB color against a style record of `host`'s document, as the record
/// computes its own values: its used color-scheme and `color`, and its lengths. A null record names no style.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_value_to_color_against_style_record(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    style_record: u64,
    value: &crate::css::style_value::StyleValueData,
) -> FfiResolvedColorValue {
    let color = crate::css::style::engine_calls::with_engine(read, host, |engine| {
        engine.color_against_style_record(style_record, value)
    });
    match color {
        Some(color) => FfiResolvedColorValue {
            resolved: true,
            rgba: [color.r, color.g, color.b, color.a],
        },
        None => FfiResolvedColorValue {
            resolved: false,
            rgba: [0; 4],
        },
    }
}

/// Resolves an absolutized style value to an sRGB color against a style, or declines.
///
/// # Safety
/// `style` must be null or point at a style whose group payloads outlive the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_value_to_color(
    value: &crate::css::style_value::StyleValueData,
    style: *const FfiColorResolutionStyle,
) -> FfiResolvedColorValue {
    // SAFETY: Guaranteed by the caller.
    let resolution_input = unsafe { for_ffi_style(style) };
    match to_color(value, &resolution_input) {
        Some(color) => FfiResolvedColorValue {
            resolved: true,
            rgba: [color.r, color.g, color.b, color.a],
        },
        None => FfiResolvedColorValue {
            resolved: false,
            rgba: [0; 4],
        },
    }
}
