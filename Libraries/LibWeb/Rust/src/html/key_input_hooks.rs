/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What handling keys and clipboard commands asks of the pointers of a navigable and of the clipboard, which the
//! bindings have.

use core::ptr::NonNull;

use ak::Utf16String;

use super::key_input::{ClipboardAction, EventHandlerRef, EventResult, KeyScroll, PasteMode};
use crate::bindings_hooks::bindings_hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::stage::{MainThread, ScriptHook};

/// None of these runs script.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct PointersHooks {
    /// The active document of the navigable of the event handler.
    pub active_document: fn(EventHandlerRef) -> Option<NonNull<NodeCell>>,
    /// The content navigable of a navigable container, if it has one, as Ok of its event handler, or as Err where
    /// another process hosts it.
    pub content_navigable: fn(container: &NodeCell) -> Option<Result<EventHandlerRef, ()>>,
    /// Whether the mouse is selecting text in the navigable, or did so until it was released just now.
    pub is_handling_mouse_selection: fn(EventHandlerRef) -> bool,
    /// The element that the release of Space activates, which the event handler holds weakly.
    pub keyboard_activation_target: fn(EventHandlerRef) -> Option<NonNull<NodeCell>>,
    /// Sets that element, which is being activated from now on, or none, which stops the activation.
    pub set_keyboard_activation_target: fn(EventHandlerRef, Option<&NodeCell>),
    /// Notes that media controls keep the press of the key from the page.
    pub add_key_kept_by_media_controls: fn(EventHandlerRef, key: u32),
    /// Forgets that media controls keep the press of the key from the page, and answers whether they did, in any
    /// navigable of the page that this process hosts.
    pub take_key_kept_by_media_controls: fn(EventHandlerRef, key: u32) -> bool,
    /// Scrolls the active document as the key does where nothing else takes it, which keeps the gesture of each box it
    /// scrolls in progress until the key is released.
    pub scroll_for_key: ScriptHook<fn(EventHandlerRef, document: &NodeCell, key: u32, KeyScroll)>,
}

/// Only a ScriptHook can run script, or update style or layout.
#[expect(clippy::type_complexity, reason = "the types name the arguments")]
pub struct ClipboardHooks {
    /// Fires the event of the copy or cut action at `target`, a node of `document`, with a data store of its own. Where
    /// the event is canceled, the script may access the clipboard, and the document is still fully active, writes the
    /// content that the listeners left to the clipboard. Answers whether the event was not canceled. Runs script.
    /// https://w3c.github.io/clipboard-apis/#fire-a-clipboard-event
    pub fire_copy_or_cut_event:
        ScriptHook<fn(target: &NodeCell, document: &NodeCell, ClipboardAction, may_access_clipboard: bool) -> bool>,
    /// Writes what is selected in the document, which is fully active, to the clipboard, as markup and as text, each
    /// unless it is empty.
    pub write_selected_contents: fn(document: &NodeCell, html: &Utf16String, text: &Utf16String),
    /// Writes the text to the clipboard for the user of a control of the user agent in the document. It is not the page's
    /// to read back, so the copy is not attributed to it.
    pub copy_text: fn(document: &NodeCell, text: String),
    /// Starts the paste action in the navigable of `document`, which goes on once the system clipboard's contents arrive.
    /// https://w3c.github.io/clipboard-apis/#paste-action
    pub request_paste: fn(document: &NodeCell, PasteMode) -> EventResult,
    /// Has the page of `document` update the primary selection to the text selected in its focused navigable. Can run
    /// layout, and leaves the tree as it is.
    pub update_primary_selection: ScriptHook<fn(document: &NodeCell)>,
}

/// Some of the hooks change the state of elements and scroll, so nothing borrowed from the tree may be held across a
/// call.
pub(crate) fn pointers_hooks(_main_thread: &mut MainThread<'_>) -> &'static PointersHooks {
    &bindings_hooks().pointers
}

/// One of the hooks runs script, so nothing borrowed from the tree may be held across a call.
pub(crate) fn clipboard_hooks(_main_thread: &mut MainThread<'_>) -> &'static ClipboardHooks {
    &bindings_hooks().clipboard
}

pub(crate) fn active_document(main_thread: &mut MainThread<'_>, handler: EventHandlerRef) -> Option<NodeRef> {
    let document = (pointers_hooks(main_thread).active_document)(handler);
    live_node(main_thread, document)
}

pub(crate) fn pressed_activation_target(main_thread: &mut MainThread<'_>, handler: EventHandlerRef) -> Option<NodeRef> {
    let target = (pointers_hooks(main_thread).keyboard_activation_target)(handler);
    live_node(main_thread, target)
}

fn live_node(main_thread: &MainThread<'_>, node: Option<NonNull<NodeCell>>) -> Option<NodeRef> {
    // SAFETY: The bindings give live nodes.
    node.map(|node| unsafe { NodeRef::from_cell(node.as_ref(), main_thread) })
}
