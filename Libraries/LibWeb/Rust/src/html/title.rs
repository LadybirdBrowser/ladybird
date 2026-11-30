/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The title element, https://html.spec.whatwg.org/multipage/semantics.html#the-title-element

use core::cell::UnsafeCell;

use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeType;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::child_text_content;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::BorrowedString;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The title element whose text the text attribute's setter replaces, while it does.
#[repr(transparent)]
struct TitleTextReplacement(UnsafeCell<Option<NodeRef>>);

// SAFETY: Only the main thread reads or writes the element, which every access proves with its token.
unsafe impl Sync for TitleTextReplacement {}

static TITLE_TEXT_REPLACEMENT: TitleTextReplacement = TitleTextReplacement(UnsafeCell::new(None));

/// The title element whose text the text attribute's setter replaces, if it is doing so.
#[inline(always)]
fn title_text_replacement(_main_thread: &MainThread<'_>) -> Option<NodeRef> {
    // SAFETY: Only the main thread reaches the element, see TitleTextReplacement.
    unsafe { *TITLE_TEXT_REPLACEMENT.0.get() }
}

#[inline(always)]
fn set_title_text_replacement(_main_thread: &mut MainThread<'_>, element: Option<NodeRef>) {
    // SAFETY: Only the main thread reaches the element, see TitleTextReplacement, and nothing borrows it across this.
    unsafe { *TITLE_TEXT_REPLACEMENT.0.get() = element };
}

/// Tells the page of the title of the document of `element`, which `element` may have changed.
fn report_title_change_to_page(main_thread: &mut MainThread<'_>, element: NodeRef) {
    hooks::document_title_changed(main_thread, element.document());
}

/// The insertion steps of a title element.
// NB: Inserting or removing a title element can change which one is the document's title element, and so the
//     document's title, without any change to a title element's own children.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    if inserted_node.is_connected() {
        report_title_change_to_page(main_thread, inserted_node);
    }
}

/// The removing steps of a title element.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    if old_root.node_type() == NodeType::DOCUMENT_NODE {
        report_title_change_to_page(main_thread, removed_node);
    }
}

/// The children changed steps of a title element.
pub(crate) fn children_changed_steps(main_thread: &mut MainThread<'_>, element: NodeRef, _: Option<NodeRef>) {
    // NB: A disconnected title element isn't the document's title element, so changing its text changes nothing.
    if title_text_replacement(main_thread) != Some(element) && element.is_connected() {
        report_title_change_to_page(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn text(main_thread: &MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // The text attribute's getter must return this title element's child text content.
    child_text_content(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn set_text(main_thread: &mut MainThread<'_>, element: NodeRef, value: BorrowedString) {
    // The text attribute's setter must string replace all with the given value within this title element.
    // NB: Replacing the children removes the old text before it inserts the new one. The page hears the title once,
    //     after both steps, rather than an empty title in between.
    let replacement = title_text_replacement(main_thread);
    set_title_text_replacement(main_thread, Some(element));
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, element, value, list)) };
    set_title_text_replacement(main_thread, replacement);
    report_title_change_to_page(main_thread, element);
}

/// Sets the text of `element`, a title element, to the string whose raw word is `value`, for DOM::Document's title
/// setter.
///
/// # Safety
///
/// The element must be a live title element, `value` the raw word of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_title_element_set_text(element: &NodeCell, value: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The string is live for the call.
    let value = unsafe { BorrowedString::from_raw(value) };
    set_text(&mut main_thread, element, value);
}
