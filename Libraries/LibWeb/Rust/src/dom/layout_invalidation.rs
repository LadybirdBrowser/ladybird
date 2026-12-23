/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Marking the layout of nodes as out of date, which C++ does, see DOM/Node.cpp.

use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::stage::MainThread;

unsafe extern "C" {
    fn web_dom_set_needs_layout_tree_update(node: RawNodeRef);
}

pub(crate) fn set_needs_layout_tree_update(_: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_layout_tree_update(node) };
}
