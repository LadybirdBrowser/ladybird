/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether elements are visible, skip their contents or are relevant to the user, as their style and layout have it.

use crate::css::css_enums::content_visibility;
use crate::dom::element::as_element;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::stage::MainThread;

// https://drafts.csswg.org/css-contain-2/#content-visibility
// content-visibility applies to elements for which size containment can apply, so a content-visibility: hidden element
// skips its contents only if it has a principal box that is not an internal table or ruby box (except a table cell),
// and not a non-atomic inline-level box.
// https://drafts.csswg.org/css-contain-2/#containment-size
fn content_visibility_hidden_skips_contents(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let Some(style) = as_element(main_thread, element).installed_style() else {
        return false;
    };
    let style = style.computed_values();
    if style.content_visibility() != content_visibility::HIDDEN {
        return false;
    }

    let display = style.display();
    if display.is_none() || display.is_contents() {
        return false;
    }
    if display.is_internal() && !display.is_table_cell() {
        return false;
    }
    if display.is_inline_outside() && display.is_flow_inside() {
        return false;
    }
    true
}

/// Whether `element` is in the skipped contents of a content-visibility: hidden ancestor. Style must be up to date.
/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
pub(crate) fn is_in_content_visibility_hidden_skipped_contents(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    core::iter::successors(flat_tree_parent_element(element), |&ancestor| {
        flat_tree_parent_element(ancestor)
    })
    .any(|ancestor| content_visibility_hidden_skips_contents(main_thread, ancestor))
}

/// See [`is_in_content_visibility_hidden_skipped_contents`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_is_in_content_visibility_hidden_skipped_contents(element: EntryNode<'_>) -> bool {
    let (main_thread, element) = element.enter();
    is_in_content_visibility_hidden_skipped_contents(&main_thread, element)
}
