/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The keys of a navigable. Rust/src/html/key_input.rs handles them, with what the pointers and the scrolls of the
//! navigable keep.

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::key_input::{
    self, EventHandlerRef, EventResult, KeyScroll, KeyStroke, KeyboardActivationStep, TextEditingCommand,
    UserKeyPressOrPaste,
};
use libweb_rust::html::pointer_input;

use super::contact::ContentPointers;
use super::exports::{LentPointers, as_ptr};
use super::legacy_mouse::MouseContext;
use super::mouse_input::MouseInput;
use super::{PRIMARY_BUTTON, Pointers, dom_node, is_connected, node_document, pointers_of_page};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::navigable_scrolling::for_pointers as scrolls;

unsafe extern "C" {
    fn web_dom_element_set_being_activated(element: *mut c_void, activated: bool);
}

fn event_handler_of(pointers: &LentPointers) -> EventHandlerRef {
    EventHandlerRef::new(NonNull::from(pointers).cast())
}

impl Pointers {
    /// The node whose box the scroll keys scroll from, or none for the viewport.
    fn scroll_target_of_keys(&self, vm: &Vm) -> Option<DomNode> {
        let document = self.active_document.get()?;
        if let Some(focused_area) = pointer_input::focused_area_of(on_main_thread(vm), document.cell()) {
            // SAFETY: The document keeps its focused area alive.
            return Some(unsafe { dom_node(focused_area) });
        }
        // Clicking a non-focusable scroll container still makes it the target of subsequent scroll keys.
        let last_press_target = self.press.last_target.get()?;
        (is_connected(vm, last_press_target) && node_document(vm, last_press_target) == document)
            .then_some(last_press_target)
    }

    fn set_keyboard_activation_target(&self, vm: &Vm, target: Option<DomNode>) {
        let set_being_activated = |element: Option<DomNode>, activated| {
            if let Some(element) = element {
                // SAFETY: The element is live.
                unsafe { web_dom_element_set_being_activated(element.as_ptr(), activated) };
            }
        };
        if target.is_none() {
            set_being_activated(self.keyboard_activation_target.get(), false);
        }
        self.keyboard_activation_target.set(vm, target);
        set_being_activated(target, true);
    }
}

/// Handles a key that the user pressed, which the platform's key bindings resolved to the `command_count` commands at
/// `commands`.
///
/// # Safety
///
/// The commands must be live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_keydown(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    key: &KeyStroke,
    commands: *const TextEditingCommand,
    command_count: usize,
) -> EventResult {
    let _user_key_press = UserKeyPressOrPaste::new();
    let vm = Vm::of_this_thread();
    if key.key == KeyCode::Key_Escape as u32
        && pointers.is_dragging_and_dropping()
        && pointers.press.is_drag_candidate.get()
    {
        let mouse = &pointers.mouse_position;
        let input = MouseInput::at(
            mouse.last.get().unwrap_or_default(),
            mouse.screen.get(),
            PRIMARY_BUTTON,
            mouse.buttons.get(),
            key.modifiers,
        );
        return pointers.cancel_drag_and_drop(vm, context, &input);
    }
    // SAFETY: Guaranteed by the caller.
    let commands = unsafe { ak::slice_from_raw_parts(commands, command_count) };
    key_input::handle_keydown(on_main_thread(vm), event_handler_of(pointers), key, commands)
}

/// Handles a key that the user released.
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_keyup(
    pointers: &LentPointers,
    key: &KeyStroke,
) -> EventResult {
    let _user_key_press = UserKeyPressOrPaste::new();
    // Keyup events as a result of auto-repeat are not fired.
    // See: https://w3c.github.io/uievents/#events-keyboard-event-order
    if key.repeat {
        return EventResult::Dropped;
    }
    if let Some(document) = pointers.active_document.get() {
        scrolls::release_scroll_key(document.cell(), key.key);
    }
    key_input::handle_keyup(on_main_thread(Vm::of_this_thread()), event_handler_of(pointers), key)
}

/// The active document of the navigable, or null.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_active_document(pointers: &LentPointers) -> *mut c_void {
    as_ptr(pointers.active_document.get())
}

/// Whether `container` is a navigable container that has a content navigable, whose pointers go to `content` if this
/// process hosts it.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_of_content(container: &NodeCell, content: &mut EventHandlerRef) -> bool {
    let content_pointers = ContentPointers::of(DomNode::from(container));
    if let Some(pointers) = content_pointers.local() {
        *content = event_handler_of(&pointers);
        return true;
    }
    content_pointers.is_in_another_process()
}

/// Takes the step with the element that the release of Space activates, which is `element` if the step sets it.
///
/// # Safety
///
/// The element must be a live element or null.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_keyboard_activation_target(
    pointers: &LentPointers,
    step: KeyboardActivationStep,
    element: *mut c_void,
) -> *mut c_void {
    let target = pointers.keyboard_activation_target.get();
    if step != KeyboardActivationStep::Get {
        // SAFETY: Guaranteed by the caller.
        let element = unsafe { DomNode::from_ptr(element) };
        pointers.set_keyboard_activation_target(Vm::of_this_thread(), element);
    }
    as_ptr(target)
}

/// Notes that media controls keep the press of the key from the page.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_add_key_kept_by_media_controls(pointers: &LentPointers, key: u32) {
    pointers.keys_kept_by_media_controls.borrow_mut().insert(key);
}

/// Forgets that media controls keep the press of the key from the page, and answers whether they did.
///
/// The focus may have moved to another navigable of the page since the press.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_take_key_kept_by_media_controls(pointers: &LentPointers, key: u32) -> bool {
    let Some(document) = pointers.active_document.get() else {
        return false;
    };
    let mut was_kept = false;
    for pointers in pointers_of_page(Vm::of_this_thread(), document).values().iter() {
        was_kept |= pointers.keys_kept_by_media_controls.borrow_mut().remove(&key);
    }
    was_kept
}

/// Scrolls `document`, the active document, as the key does where nothing else takes it.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_scroll_for_key(
    pointers: &LentPointers,
    document: &NodeCell,
    key: u32,
    scroll: KeyScroll,
) {
    let target = pointers.scroll_target_of_keys(Vm::of_this_thread());
    scrolls::scroll_for_key(document, target.as_ref().map(DomNode::cell), key, scroll);
}

/// The node whose box the scroll keys scroll from, or null for the viewport.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_scroll_target_of_keys(pointers: &LentPointers) -> *mut c_void {
    as_ptr(pointers.scroll_target_of_keys(Vm::of_this_thread()))
}
