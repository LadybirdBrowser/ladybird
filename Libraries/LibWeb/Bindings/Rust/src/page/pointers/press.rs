/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the mouse is, the press of it that is going on, and the selection that follows it.

use core::cell::{Cell, RefCell};

use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::mouse_selection::{
    MouseSelectionInput, MouseSelectionOutcome, MouseSelectionStep, mouse_selection_step,
};
use libweb_rust::html::pointer_input;

use super::Pointers;
use super::contact::ContentPointers;
use super::mouse_input::MouseInput;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::navigable_scrolling::for_pointers as scrolls;

/// Refers to a node, which it does not keep alive.
#[derive(Default, Trace)]
pub(super) struct WeakNodeSlot(#[gc(untraced = "the reference is weak")] RefCell<Option<WeakCppCell>>);

impl WeakNodeSlot {
    pub(super) fn get(&self) -> Option<DomNode> {
        let cell = self.0.borrow().as_ref()?.get()?;
        // SAFETY: The slot refers to a node.
        unsafe { DomNode::from_ptr(cell.as_ptr()) }
    }

    pub(super) fn set(&self, vm: &Vm, node: Option<DomNode>) {
        if self.get() == node {
            return;
        }
        // SAFETY: The node is live.
        let node = node.map(|node| WeakCppCell::new(vm, &unsafe { CppCell::from_raw(node.as_ptr()) }));
        self.0.replace(node);
    }

    pub(super) fn clear(&self) {
        self.0.replace(None);
    }
}

/// Where the platform told of the mouse last, and what it held there.
#[derive(Default)]
pub(super) struct MousePosition {
    /// The position in the visual viewport, or none where the mouse is not over the navigable.
    pub(super) last: Cell<Option<FfiCssPixelPoint>>,
    pub(super) screen: Cell<FfiCssPixelPoint>,
    /// UIEvents::MouseButton flags.
    pub(super) buttons: Cell<u32>,
    /// UIEvents::KeyModifier flags.
    pub(super) modifiers: Cell<u32>,
}

/// The press of the mouse that is going on.
#[derive(Default, Trace)]
pub(super) struct MousePress {
    /// The node that the press began at, which clicks are fired at.
    pub(super) target: WeakNodeSlot,
    /// The node that the last press went to, also once that ended.
    pub(super) last_target: WeakNodeSlot,
    /// The navigable container whose content navigable the last press of the primary button went to.
    pub(super) container: WeakNodeSlot,
    /// Where the press began in the visual viewport.
    #[gc(untraced)]
    pub(super) position: Cell<Option<FfiCssPixelPoint>>,
    #[gc(untraced)]
    pub(super) click_count: Cell<i32>,
    /// Whether the pointer was locked as the press began.
    #[gc(untraced)]
    pub(super) was_locked: Cell<bool>,
    /// Whether the press of the primary button opened the context menu.
    #[gc(untraced)]
    pub(super) opened_context_menu: Cell<bool>,
    /// Whether the press may start a drag and drop.
    #[gc(untraced)]
    pub(super) is_drag_candidate: Cell<bool>,
    /// Whether the press put off changing the selection it landed in.
    #[gc(untraced)]
    pub(super) preserved_selection: Cell<bool>,
    /// The button and click count of a press that this document has no target of, but whose release still goes to it: one
    /// that ended as it opened the context menu, or one that began in the page around this one.
    #[gc(untraced)]
    pub(super) press_to_release: Cell<Option<(u32, i32)>>,
}

/// What a press does to the page that it is in. Laid out as PressEvent in Page/Pointers.h.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(super) enum PressEvent {
    /// The press goes to content of the document, rather than to its scrollbars or to a document nested in it.
    GoesToContent,
    /// The mouse events go to the navigable of the document until the press ends.
    IsTracked,
    /// The navigable of the document gets the focus.
    TakesFocus,
    /// The keys of the user scroll something else in the document.
    ChangesKeyboardScrollTarget,
}

unsafe extern "C" {
    /// Tells the page of `document`, which is live, of the event.
    fn web_page_note_press_event(document: &NodeCell, event: PressEvent);
    /// Has the hover follow what is under the mouse in `document`, which is live, once a frame shows that.
    fn web_page_note_hover_may_be_stale(document: &NodeCell);
}

pub(super) fn notify(document: DomNode, event: PressEvent) {
    // SAFETY: The document is live.
    unsafe { web_page_note_press_event(document.cell(), event) };
}

impl Pointers {
    /// Records where the mouse is as input tells of it.
    pub(super) fn record_mouse_position(&self, handles_outdated_input: bool, input: &MouseInput) {
        let mouse = &self.mouse_position;
        // An outdated event leaves the pointer where the newer move went, but tells of the buttons and modifiers held now.
        mouse.buttons.set(input.buttons);
        mouse.modifiers.set(input.modifiers);
        if !handles_outdated_input {
            mouse.last.set(Some(input.position));
            mouse.screen.set(input.screen_position);
        }
    }

    pub(super) fn note_hover_may_be_stale(&self) {
        // The next move hovers where the pointer is, where none has said yet.
        if self.mouse_position.last.get().is_some()
            && let Some(document) = self.active_document.get()
        {
            // SAFETY: The document is live.
            unsafe { web_page_note_hover_may_be_stale(document.cell()) };
        }
    }

    /// Ends the press, whose clicks are counted on from `click_count`.
    pub(super) fn clear_press(&self, click_count: i32) {
        self.mouse.end_media_controls_slider_drag(Vm::of_this_thread());
        let press = &self.press;
        if let Some(target) = press.target.get() {
            pointer_input::set_node_and_ancestors_being_activated(target.on_main_thread(), target.cell(), false);
        }
        press.target.clear();
        press.position.set(None);
        press.click_count.set(click_count);
        press.was_locked.set(false);
        press.opened_context_menu.set(false);
        press.is_drag_candidate.set(false);
        press.preserved_selection.set(false);
        press.press_to_release.set(None);
    }

    /// Ends the press, whose release goes to another document.
    pub(super) fn end_press_elsewhere(&self) {
        self.press.container.clear();
        self.clear_press(0);
        self.stop_selection();
    }

    /// Has the selection stop following the mouse.
    pub(super) fn stop_selection(&self) {
        self.selection.stop();
        self.stop_auto_scroll();
    }

    fn stop_auto_scroll(&self) {
        if self.has_started_auto_scroll.take()
            && let Some(document) = self.active_document.get()
        {
            scrolls::stop_auto_scroll(document.cell());
        }
    }

    /// Takes `step` of the selection that follows the mouse in `document`, the active document. Runs script.
    pub(super) fn take_selection_step(
        &self,
        vm: &Vm,
        document: DomNode,
        step: MouseSelectionStep,
        input: &MouseSelectionInput<'_>,
    ) -> MouseSelectionOutcome {
        let outcome = mouse_selection_step(on_main_thread(vm), &self.selection, document.cell(), step, input);
        if outcome.stopped {
            self.stop_auto_scroll();
        }
        if let Some(caret) = outcome.caret_paintable {
            self.has_started_auto_scroll.set(true);
            scrolls::start_auto_scroll(document.cell(), caret);
        }
        outcome
    }

    fn child_of_press(&self) -> Option<super::PointersRef> {
        ContentPointers::of(self.press.container.get()?).local()
    }

    /// Whether a mouse press is going on in this document or in a same-process document nested in it.
    pub(super) fn mouse_press_began_in_subtree(&self) -> bool {
        self.press.target.get().is_some()
            || self
                .child_of_press()
                .is_some_and(|child| child.mouse_press_began_in_subtree())
    }

    /// Whether a mouse press is going on, or the mouse is captured, in this document or in a same-process document nested
    /// in it that a press went to.
    pub(super) fn mouse_is_held_in_subtree(&self) -> bool {
        self.press.target.get().is_some()
            || self.mouse.is_captured()
            || self
                .child_of_press()
                .is_some_and(|child| child.mouse_is_held_in_subtree())
    }
}
