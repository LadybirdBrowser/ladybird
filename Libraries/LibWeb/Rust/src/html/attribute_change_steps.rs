/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The attribute change steps of the HTML elements whose classes have them in Rust, see dom/element_steps.rs.

use crate::dom::hooks;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal_ascii;
use crate::html::select_rendering;
use crate::stage::MainThread;

/// The attribute change steps of an li element.
pub(crate) fn li(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: The value attribute of a list item gives its ordinal value, which renumbers the list of its list owner.
    if units_equal_ascii(name.local_name().units(), "value") {
        hooks::schedule_list_item_renumbering_for_list_owner(main_thread, element);
    }
}

/// The attribute change steps of an optgroup element.
pub(crate) fn optgroup(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    // NB: The rows of a list box show the label of the group, leave out a hidden group, and gray out the options of a
    //     disabled one.
    if name.namespace().is_some() || !value_changed {
        return;
    }
    let local_name = name.local_name().units();
    if !["label", "hidden", "disabled"]
        .iter()
        .any(|attribute| units_equal_ascii(local_name, attribute))
    {
        return;
    }
    if let Some(select) = element
        .parent()
        .filter(|parent| parent.class_id().is_a(NodeClassId::HTMLSelectElement))
    {
        select_rendering::list_box_options_did_change(main_thread, select);
    }
}
