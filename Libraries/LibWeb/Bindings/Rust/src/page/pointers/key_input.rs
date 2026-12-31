/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The keys of a navigable. Rust/src/html/key_input.rs handles them, with what the pointers and the scrolls of the
//! navigable keep.

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::ScriptHook;

use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::key_input::{
    self, EventHandlerRef, EventResult, KeyStroke, TextEditingCommand, UserKeyPressOrPaste,
};
use libweb_rust::html::key_input_hooks::PointersHooks;
use libweb_rust::html::pointer_input;

use super::contact::ContentPointers;
use super::exports::{LentPointers, as_ptr};
use super::legacy_mouse::MouseContext;
use super::mouse_input::MouseInput;
use super::{PRIMARY_BUTTON, Pointers, dom_node, is_connected, node_document, pointers_of_page};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::navigable_scrolling::for_pointers as scrolls;

fn event_handler_of(pointers: &LentPointers) -> EventHandlerRef {
    // SAFETY: These are the pointers of a navigable.
    unsafe { EventHandlerRef::from_cell(NonNull::from(pointers).cast()) }
}

fn pointers_of(handler: &EventHandlerRef) -> &LentPointers {
    // SAFETY: The event handler is the cell of the pointers of a navigable, which is alive.
    unsafe { handler.cell().cast().as_ref() }
}

fn cell_of(node: DomNode) -> NonNull<NodeCell> {
    NonNull::from(node.cell())
}

pub(crate) const HOOKS: PointersHooks = PointersHooks {
    active_document: |handler| pointers_of(&handler).active_document.get().map(cell_of),
    content_navigable: |container| {
        let content = ContentPointers::of(DomNode::from(container));
        match content.local() {
            Some(pointers) => Some(Ok(event_handler_of(&pointers))),
            None => content.is_in_another_process().then_some(Err(())),
        }
    },
    is_handling_mouse_selection: |handler| pointers_of(&handler).selection.is_going_on(),
    keyboard_activation_target: |handler| pointers_of(&handler).keyboard_activation_target.get().map(cell_of),
    set_keyboard_activation_target: |handler, element| {
        pointers_of(&handler).set_keyboard_activation_target(Vm::of_this_thread(), element.map(DomNode::from));
    },
    add_key_kept_by_media_controls: |handler, key| {
        pointers_of(&handler)
            .keys_kept_by_media_controls
            .borrow_mut()
            .insert(key);
    },
    take_key_kept_by_media_controls,
    scroll_for_key: ScriptHook::new(|handler, document, key, scroll| {
        let target = pointers_of(&handler).scroll_target_of_keys(Vm::of_this_thread());
        scrolls::scroll_for_key(document, target.as_ref().map(DomNode::cell), key, scroll);
    }),
};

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

    pub(super) fn set_keyboard_activation_target(&self, vm: &Vm, target: Option<DomNode>) {
        let set_being_activated = |element: Option<DomNode>, activated| {
            if let Some(element) = element {
                pointer_input::set_being_activated(on_main_thread(vm), element.cell(), activated);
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

/// Unsets the element that the release of Space activates, which stops its activation. For Document.cpp.
#[unsafe(no_mangle)]
extern "C" fn web_page_pointers_forget_keyboard_activation_target(pointers: &LentPointers) {
    pointers.set_keyboard_activation_target(Vm::of_this_thread(), None);
}

/// The focus may have moved to another navigable of the page since the press.
fn take_key_kept_by_media_controls(handler: EventHandlerRef, key: u32) -> bool {
    let Some(document) = pointers_of(&handler).active_document.get() else {
        return false;
    };
    let mut was_kept = false;
    for pointers in pointers_of_page(Vm::of_this_thread(), document).values().iter() {
        was_kept |= pointers.keys_kept_by_media_controls.borrow_mut().remove(&key);
    }
    was_kept
}

/// The node whose box the scroll keys scroll from, or null for the viewport.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_scroll_target_of_keys(pointers: &LentPointers) -> *mut c_void {
    as_ptr(pointers.scroll_target_of_keys(Vm::of_this_thread()))
}
