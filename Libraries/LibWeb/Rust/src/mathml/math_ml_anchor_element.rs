/*
 * Copyright (c) 2023, Jonah Shafran <jonahshafran@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of MathML a elements, see dom/element_steps.rs.

use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::hyperlink;
use crate::stage::MayRunScript;

pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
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
