/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The canvas element, https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use crate::dom::element_visibility::is_being_rendered;
use crate::dom::entry_node::EntryNode;
use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::hooks;
use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_object_hooks;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::html::microsyntaxes::parse_non_negative_integer_units;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

unsafe extern "C" {
    fn web_html_canvas_element_register(canvas: RawNodeRef);
    fn web_html_canvas_element_unregister(canvas: RawNodeRef);
    fn web_html_canvas_element_push_paint_facts(canvas: RawNodeRef);
    fn web_html_canvas_element_drop_capture_sources(capture_sources: NonNull<c_void>);
}

/// https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element
pub(crate) fn represents_embedded_content(main_thread: &mut MainThread<'_>, canvas: NodeRef) -> bool {
    // In interactive visual media, if scripting is enabled for the canvas element, and if support for canvas elements
    // has been enabled, then the canvas element represents embedded content consisting of a dynamically created image,
    // the element's bitmap.
    !hooks::scripting_is_disabled(main_thread, canvas)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#being-used-as-relevant-canvas-fallback-content
pub(crate) fn is_being_used_as_relevant_canvas_fallback_content(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> bool {
    // An element whose nearest canvas element ancestor is being rendered and represents embedded content is an element
    // that is being used as relevant canvas fallback content.
    let Some(canvas) = element
        .ancestors()
        .find(|ancestor| ancestor.class_id() == NodeClassId::HTMLCanvasElement)
    else {
        return false;
    };
    is_being_rendered(main_thread, canvas) && represents_embedded_content(main_thread, canvas)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum CanvasContextMode {
    #[default]
    None,
    TwoD,
    BitmapRenderer,
    WebGL,
    WebGL2,
    Placeholder,
}

/// What a canvas element keeps about its canvas in the Compositor.
#[derive(Default)]
pub struct CanvasPresentation {
    /// Whether the context drew something since it was presented last.
    pub has_unpresented_content: Cell<bool>,
    /// The id of the canvas that the OffscreenCanvas of a placeholder canvas element commits frames to.
    pub placeholder_canvas_id: Cell<Option<u64>>,
    /// Whether the last frame that a placeholder canvas element heard of is not origin-clean.
    pub placeholder_frame_is_tainted: Cell<bool>,
    connection_serial: Cell<Option<u64>>,
    /// A CanvasCaptureSources that C++ allocates.
    capture_sources: Cell<Option<NonNull<c_void>>>,
}

impl CanvasPresentation {
    /// Whether a stream may capture the canvas as it changes.
    pub fn has_capture_sources(&self) -> bool {
        self.capture_sources.get().is_some()
    }
}

impl Drop for CanvasPresentation {
    fn drop(&mut self) {
        if let Some(capture_sources) = self.capture_sources.take() {
            // SAFETY: Only this holds the capture sources, and nothing uses them after this.
            unsafe { web_html_canvas_element_drop_capture_sources(capture_sources) };
        }
    }
}

/// The canvas context mode of a canvas element, and the context that is bound to it, if the mode is that of one.
#[derive(Default)]
pub(crate) struct CanvasContextField {
    mode: Cell<CanvasContextMode>,
    pub(crate) context: WrappableMember,
    presentation: CanvasPresentation,
}

/// The canvas context mode of the canvas element, and the cell of its context, if it has one.
pub(crate) fn context(canvas: NodeRef) -> (CanvasContextMode, Option<NonNull<c_void>>) {
    rare_extras(canvas)
        .and_then(|extras| extras.rarer())
        .map_or((CanvasContextMode::None, None), |rarer| {
            (rarer.canvas_context.mode.get(), rarer.canvas_context.context.get())
        })
}

/// What the canvas element keeps about its canvas in the Compositor.
pub(crate) fn presentation<'a>(main_thread: &mut MainThread<'_>, canvas: NodeRef) -> &'a CanvasPresentation {
    &ensure_rare_extras(main_thread, canvas)
        .ensure_rarer()
        .canvas_context
        .presentation
}

/// Sets the canvas context mode of the canvas element, whose mode is none, and binds the context of that mode to it.
pub(crate) fn set_context(
    main_thread: &mut MainThread<'_>,
    canvas: NodeRef,
    mode: CanvasContextMode,
    context: Option<NonNull<c_void>>,
) {
    let field = &ensure_rare_extras(main_thread, canvas).ensure_rarer().canvas_context;
    assert!(field.mode.replace(mode) == CanvasContextMode::None);
    if let Some(context) = context {
        field.context.set(context);
    }
}

pub(crate) fn creation_steps(_: &mut MainThread<'_>, canvas: NodeRef) {
    // SAFETY: The element is live.
    unsafe { web_html_canvas_element_register(canvas) };
}

pub(crate) fn finalize(canvas: NodeRef) {
    (node_object_hooks::hooks().finalize_canvas)(canvas.cell());
    // SAFETY: The element stays intact until the collector destroys it.
    unsafe { web_html_canvas_element_unregister(canvas) };
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    canvas: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let name = name.local_name().raw_identity();
    if name == ak::fly_string_raw!("width") || name == ak::fly_string_raw!("height") {
        (node_object_hooks::hooks().canvas_dimensions_changed)(canvas.cell());
        // SAFETY: The element is live.
        unsafe { web_html_canvas_element_push_paint_facts(canvas) };
        set_needs_layout_update(main_thread, canvas, LayoutUpdateReason::CanvasWidthOrHeightChange);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_canvas_capture_sources(canvas: EntryNode<'_>) -> Option<NonNull<c_void>> {
    let (_, canvas) = canvas.enter();
    rare_extras(canvas)?
        .rarer()?
        .canvas_context
        .presentation
        .capture_sources
        .get()
}

/// # Safety
///
/// As for [`rust_html_canvas_width`]. `capture_sources` must be a CanvasCaptureSources that nothing else frees.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_canvas_set_capture_sources(canvas: EntryNode<'_>, capture_sources: NonNull<c_void>) {
    let (mut main_thread, canvas) = canvas.enter();
    let old_sources = presentation(&mut main_thread, canvas)
        .capture_sources
        .replace(Some(capture_sources));
    assert!(old_sources.is_none());
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_canvas_has_connection_serial(canvas: EntryNode<'_>, serial: u64) -> bool {
    let (_, canvas) = canvas.enter();
    rare_extras(canvas)
        .and_then(|extras| extras.rarer())
        .is_some_and(|rarer| rarer.canvas_context.presentation.connection_serial.get() == Some(serial))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_canvas_set_connection_serial(canvas: EntryNode<'_>, serial: u64) {
    let (mut main_thread, canvas) = canvas.enter();
    presentation(&mut main_thread, canvas)
        .connection_serial
        .set(Some(serial));
}

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_canvas_context_mode(canvas: EntryNode<'_>) -> CanvasContextMode {
    let (_, canvas) = canvas.enter();
    context(canvas).0
}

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
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_canvas_width(canvas: EntryNode<'_>) -> u32 {
    let (main_thread, canvas) = canvas.enter();
    width(&main_thread, canvas)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_canvas_height(canvas: EntryNode<'_>) -> u32 {
    let (main_thread, canvas) = canvas.enter();
    height(&main_thread, canvas)
}

#[cfg(test)]
mod test_stubs {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    #[unsafe(no_mangle)]
    extern "C" fn web_html_canvas_element_drop_capture_sources(_capture_sources: NonNull<c_void>) {
        unreachable!("the unit tests make no capture sources")
    }
}
