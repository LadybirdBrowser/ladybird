/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The attribute change steps of the HTML elements whose classes have them in Rust, see dom/element_steps.rs.

use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::list_item_renumbering;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::select_rendering;
use crate::stage::MayRunScript;

/// The attribute change steps of an li element.
pub(crate) fn li(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: The value attribute of a list item gives its ordinal value, which renumbers the list of its list owner.
    if name.local_name().raw_identity() == ak::fly_string_raw!("value") {
        list_item_renumbering::schedule_for_list_owner(main_thread, element);
    }
}

/// The attribute change steps of an optgroup element.
pub(crate) fn optgroup(
    main_thread: &mut MayRunScript<'_>,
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
    if !matches!(
        name.local_name().raw_identity(),
        ak::fly_string_raw!("label") | ak::fly_string_raw!("hidden") | ak::fly_string_raw!("disabled")
    ) {
        return;
    }
    flush_deferred_style_change_event(main_thread, element.document());
    if let Some(select) = element
        .parent()
        .filter(|parent| parent.class_id().is_a(NodeClassId::HTMLSelectElement))
    {
        select_rendering::options_did_change(main_thread, select);
    }
}
