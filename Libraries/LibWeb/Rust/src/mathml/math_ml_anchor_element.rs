/*
 * Copyright (c) 2023, Jonah Shafran <jonahshafran@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of MathML a elements, see dom/element_steps.rs.

use crate::dom::element::as_element;
use crate::dom::hooks::{self, FocusStep};
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::focus::is_focusable_by_tabindex;
use crate::html::hyperlink;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    anchor: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    super::attribute_change_steps(main_thread, anchor, name, old_value, value_changed);

    if name.namespace().is_none() && name.local_name().raw_identity() == ak::fly_string_raw!("href") {
        hyperlink::href_attribute_changed(main_thread, anchor);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute
pub(crate) fn is_focusable(main_thread: &mut MainThread<'_>, anchor: NodeRef) -> bool {
    // NB: A MathML a element with an href attribute is focusable, as an HTML a element with one is.
    is_focusable_by_tabindex(main_thread, anchor)
        || (attribute_in_no_namespace(as_element(main_thread, anchor), ak::fly_string_raw!("href")).is_some()
            && hooks::focus_step(main_thread, anchor, FocusStep::MeetsFocusableAreaRenderingRequirements).0)
}
