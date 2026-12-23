/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The summary element, https://html.spec.whatwg.org/multipage/interactive-elements.html#the-summary-element

use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::event::EventRef;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::BorrowedString;
use crate::html::focus::is_html_element_focusable;
use crate::html::focus::meets_focusable_area_rendering_requirements;
use crate::stage::MainThread;

/// The raw word of the interned string of the open attribute of details elements.
const OPEN: BorrowedString<'static> = BorrowedString::constant("open");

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
        let first_summary_child = parent
            .children()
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

/// https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-summary-element
pub(crate) fn is_focusable(main_thread: &mut MainThread<'_>, summary: NodeRef) -> bool {
    // summary elements that are the first summary element child of a details element
    is_html_element_focusable(main_thread, summary)
        || (is_summary_for_its_parent_details(summary)
            && meets_focusable_area_rendering_requirements(main_thread, summary))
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
    if !remove_an_attribute_by_name(main_thread, parent, OPEN) {
        set_an_attribute_value(main_thread, parent, OPEN, ak::Utf16String::default(), None, None);
    }
}
