/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The summary element, https://html.spec.whatwg.org/multipage/interactive-elements.html#the-summary-element

use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::event::EventRef;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::BorrowedString;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The open attribute of details elements, a short string, which is its own interned string.
const OPEN: usize = ak::utf16_short_string_raw("open").expect("open is a short string");

fn is_details_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLDetailsElement)
}

// AD-HOC: The spec defines the association between a summary element and it's details element only for author defined
//         summary elements (i.e. the first summary element child of a details element) but we want the same behavior
//         to apply to the default summary - the spec doesn't specify how to do this so we piggy back on the existing
//         algorithms for author defined summary elements.
// NB: A details element hosts no shadow root but its internal one, whose only summary element is its default summary.
fn associated_details_element(summary: NodeRef) -> Option<NodeRef> {
    if let Some(parent) = summary.parent().filter(|parent| is_details_element(*parent)) {
        let first_summary_child = core::iter::successors(parent.first_child(), |child| child.next_sibling())
            .find(|child| child.class_id().is_a(NodeClassId::HTMLSummaryElement));
        if first_summary_child == Some(summary) {
            return Some(parent);
        }
    }

    let root = summary.root();
    root.is_shadow_root()
        .then(|| root.host())
        .flatten()
        .filter(|host| is_details_element(*host))
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#summary-for-its-parent-details
pub(crate) fn is_summary_for_its_parent_details(summary: NodeRef) -> bool {
    // A summary element is a summary for its parent details if the following algorithm returns true:

    // 1. If this summary element has no parent, then return false.
    if !summary.parent().is_some_and(NodeRef::is_element) {
        return false;
    }

    // 2. Let parent be this summary element's parent.
    // 3. If parent is not a details element, then return false.
    // 4. If parent's first summary element child is not this summary element, then return false.
    // 5. Return true.
    associated_details_element(summary).is_some()
}

/// Whether `summary`, a summary element, is the summary for its parent details, which C++ asks as it works out whether
/// the element is focusable and whether a key activates it.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#summary-for-its-parent-details
///
/// # Safety
///
/// The element must be a live summary element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_summary_is_summary_for_its_parent_details(summary: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let summary = unsafe { NodeRef::from_cell(summary, &main_thread) };
    is_summary_for_its_parent_details(summary)
}

/// The activation behavior of a summary element.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-summary-element:activation-behaviour
pub(crate) fn activation_behavior(main_thread: &mut MainThread<'_>, summary: NodeRef, _event: EventRef, _: bool) {
    // The activation behavior of summary elements is to run the following steps:

    // 1. If this summary element is not the summary for its parent details, then return.
    if !is_summary_for_its_parent_details(summary) {
        return;
    }

    // 2. Let parent be this summary element's parent.
    let parent = associated_details_element(summary).expect("the summary for its parent details has a parent details");

    // 3. If the open attribute is present on parent, then remove it. Otherwise, set parent's open attribute to the empty
    //    string.
    // SAFETY: The interned local name lives for as long as the program does.
    let open = unsafe { BorrowedString::from_raw(OPEN) };
    if !remove_an_attribute_by_name(main_thread, parent, open) {
        set_an_attribute_value(main_thread, parent, OPEN, ak::Utf16String::default(), 0, 0);
    }
}
