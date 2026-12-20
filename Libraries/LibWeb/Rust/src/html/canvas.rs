/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The canvas element, https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::html::microsyntaxes::parse_non_negative_integer_units;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://html.spec.whatwg.org/multipage/canvas.html#obtain-numeric-values
fn obtain_numeric_value(main_thread: &MainThread<'_>, canvas: NodeRef, local_name: usize, default_value: u32) -> u32 {
    // The rules for parsing non-negative integers must be used to obtain their numeric values. If an attribute is
    // missing, or if parsing its value returns an error, then the default value must be used instead. The width
    // attribute defaults to 300, and the height attribute defaults to 150.
    let element = canvas
        .read(main_thread)
        .as_element()
        .expect("a canvas element is an element");
    attribute(element, local_name)
        .and_then(|value| parse_non_negative_integer_units(value.units()))
        .filter(|&value| value <= 2147483647)
        .unwrap_or(default_value)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
pub(crate) fn width(main_thread: &MainThread<'_>, canvas: NodeRef) -> u32 {
    // The width and height IDL attributes must reflect the respective content attributes of the same name, with the
    // same defaults.
    obtain_numeric_value(main_thread, canvas, ak::fly_string_raw!("width"), 300)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
pub(crate) fn height(main_thread: &MainThread<'_>, canvas: NodeRef) -> u32 {
    // The width and height IDL attributes must reflect the respective content attributes of the same name, with the
    // same defaults.
    obtain_numeric_value(main_thread, canvas, ak::fly_string_raw!("height"), 150)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
///
/// # Safety
///
/// `canvas` must be a live canvas element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_canvas_width(canvas: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, canvas) = unsafe { main_thread_and_node(canvas) };
    width(&main_thread, canvas)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
///
/// # Safety
///
/// As for [`rust_html_canvas_width`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_canvas_height(canvas: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, canvas) = unsafe { main_thread_and_node(canvas) };
    height(&main_thread, canvas)
}
