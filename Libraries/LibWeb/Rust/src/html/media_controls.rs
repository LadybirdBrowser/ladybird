/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the controls that a media element shows in its user agent shadow tree ask of the input of the user: which events
//! stay inside them, and the drags of their sliders. C++ keeps the controls themselves, see HTML/MediaControls.h.

use core::ptr::NonNull;

use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::stage::MainThread;

/// The events that the media controls may keep. Laid out as MediaControls::KeptEvents in HTML/MediaControls.h.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeptEvents {
    /// The presses, clicks, touches and keys of the user, which every control keeps.
    UserInteraction,
    /// The moves of a pointer, which a slider keeps while it is dragged.
    PointerMove,
}

unsafe extern "C" {
    /// Whether `target`, a node in the shadow tree of the media element `host`, is in a control that keeps `events`.
    fn web_html_media_controls_keep_events(host: RawNodeRef, target: RawNodeRef, events: KeptEvents) -> bool;
    /// See [`start_slider_drag`].
    fn web_html_media_controls_start_slider_drag(
        host: &NodeCell,
        pressed_node: &NodeCell,
        viewport_x: f64,
    ) -> Option<NonNull<NodeCell>>;
    /// See [`continue_slider_drag`].
    fn web_html_media_controls_continue_slider_drag(host: &NodeCell, viewport_x: f64);
    /// See [`end_slider_drag`].
    fn web_html_media_controls_end_slider_drag(host: &NodeCell);
}

fn kept_events_with_type(event_type: usize) -> Option<KeptEvents> {
    match event_type {
        // NB: No other browser keeps auxclick, but a middle click on a control would open a link around the media element.
        ak::fly_string_raw!("auxclick")
        | ak::fly_string_raw!("click")
        | ak::fly_string_raw!("dblclick")
        | ak::fly_string_raw!("keydown")
        | ak::fly_string_raw!("keypress")
        | ak::fly_string_raw!("keyup")
        | ak::fly_string_raw!("mousedown")
        | ak::fly_string_raw!("mouseup")
        | ak::fly_string_raw!("pointercancel")
        | ak::fly_string_raw!("pointerdown")
        | ak::fly_string_raw!("pointerup")
        | ak::fly_string_raw!("touchcancel")
        | ak::fly_string_raw!("touchend")
        | ak::fly_string_raw!("touchmove")
        | ak::fly_string_raw!("touchstart") => Some(KeptEvents::UserInteraction),
        ak::fly_string_raw!("mousemove")
        | ak::fly_string_raw!("mouseout")
        | ak::fly_string_raw!("mouseover")
        | ak::fly_string_raw!("pointermove")
        | ak::fly_string_raw!("pointerout")
        | ak::fly_string_raw!("pointerover") => Some(KeptEvents::PointerMove),
        _ => None,
    }
}

/// Whether the media controls in the shadow tree of `host` keep an event of the type `event_type`, the raw word of an
/// interned string, that is dispatched at `target`, a node in that tree, from leaving the tree.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn keep_event(_: &MainThread<'_>, host: NodeRef, target: NodeRef, event_type: usize) -> bool {
    if !host.class_id().is_a(NodeClassId::HTMLMediaElement) {
        return false;
    }
    // SAFETY: The function is called on the main thread with live nodes, of which the host is a media element.
    kept_events_with_type(event_type)
        .is_some_and(|events| unsafe { web_html_media_controls_keep_events(host, target, events) })
}

fn media_element_with_controls_around(node: NodeRef) -> Option<NodeRef> {
    node.root()
        .host()
        .filter(|host| host.class_id().is_a(NodeClassId::HTMLMediaElement))
}

/// Whether `node` is in a control that keeps the presses on it.
pub(crate) fn keep_press_on(_: &MainThread<'_>, node: NodeRef) -> bool {
    media_element_with_controls_around(node).is_some_and(|host| {
        // SAFETY: The function is called on the main thread with live nodes, of which the host is a media element.
        unsafe { web_html_media_controls_keep_events(host, node, KeptEvents::UserInteraction) }
    })
}

/// The node to fire an event at that releases what was pressed, where `target` is what is released on.
///
/// The controls keep the release of a press that they kept. The page saw any other press, and gets its release at the
/// media element, which is where it would see a release on a control.
pub(crate) fn target_of_release(main_thread: &MainThread<'_>, press_was_kept: bool, target: NodeRef) -> NodeRef {
    if press_was_kept || !keep_press_on(main_thread, target) {
        return target;
    }
    media_element_with_controls_around(target).unwrap_or(target)
}

/// See [`keep_press_on`].
pub fn press_is_kept(cx: impl OnMainThread, pressed_node: &NodeCell) -> bool {
    let (main_thread, pressed_node) = main_thread_and_node(cx, pressed_node);
    keep_press_on(&main_thread, pressed_node)
}

/// See [`target_of_release`].
pub fn target_of_pointer_release(cx: impl OnMainThread, press_was_kept: bool, target: &NodeCell) -> NonNull<NodeCell> {
    let (main_thread, target) = main_thread_and_node(cx, target);
    NonNull::from(target_of_release(&main_thread, press_was_kept, target).cell())
}

/// The media element whose controls `node` is in, if it is in some.
pub fn media_element_of_controls(cx: impl OnMainThread, node: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (_, node) = main_thread_and_node(cx, node);
    media_element_with_controls_around(node).map(|host| NonNull::from(host.cell()))
}

/// The media element whose controls have a slider that is dragged, and that slider.
#[derive(Clone, Copy)]
pub struct DraggedSlider {
    pub host: NonNull<NodeCell>,
    pub slider: NonNull<NodeCell>,
}

/// Starts to drag the slider of media controls that `pressed_node` is in, if it is in one, to `viewport_x`.
pub fn start_slider_drag(cx: impl OnMainThread, pressed_node: &NodeCell, viewport_x: f64) -> Option<DraggedSlider> {
    let (_, node) = main_thread_and_node(cx, pressed_node);
    let host = media_element_with_controls_around(node)?;
    // SAFETY: The function is called on the main thread with live nodes, of which the host is a media element.
    let slider = unsafe { web_html_media_controls_start_slider_drag(host.cell(), pressed_node, viewport_x) }?;
    Some(DraggedSlider {
        host: NonNull::from(host.cell()),
        slider,
    })
}

/// Goes on with the drag of a slider of the media controls of `host`, if one is dragged, to `viewport_x`.
pub fn continue_slider_drag(cx: impl OnMainThread, host: &NodeCell, viewport_x: f64) {
    let _ = main_thread_and_node(cx, host);
    // SAFETY: The function is called on the main thread with a live media element.
    unsafe { web_html_media_controls_continue_slider_drag(host, viewport_x) };
}

/// Ends the drag of a slider of the media controls of `host`, if one is dragged, which leaves the slider where it is.
pub fn end_slider_drag(cx: impl OnMainThread, host: &NodeCell) {
    let _ = main_thread_and_node(cx, host);
    // SAFETY: The function is called on the main thread with a live media element.
    unsafe { web_html_media_controls_end_slider_drag(host) };
}

#[cfg(test)]
mod tests {
    use super::*;

    // The dispatch reaches this function of C++ from code that the tests link but do not run.
    #[unsafe(no_mangle)]
    extern "C" fn web_html_media_controls_keep_events(
        _host: RawNodeRef,
        _target: RawNodeRef,
        _events: KeptEvents,
    ) -> bool {
        unreachable!("no test shows media controls");
    }
}
