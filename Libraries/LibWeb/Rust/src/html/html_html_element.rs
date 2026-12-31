/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The html element, https://html.spec.whatwg.org/multipage/semantics.html#the-html-element

use super::body::body_element;
use super::body::is_body_or_frameset;
use crate::css::style::element_facts::ELEMENT_FACTS_CONSTRUCTION;
use crate::css::style::element_facts::record_element_facts;
use crate::dom::cssom_view;
use crate::dom::document::body_element_may_have_changed;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::layout_invalidation::LayoutTreeUpdateReason;
use crate::dom::layout_invalidation::set_needs_layout_tree_update;
use crate::dom::node_ref::NodeRef;
use crate::layout::node_data::NodeFlag;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

pub(crate) fn children_changed_steps(
    main_thread: &mut MayRunScript<'_>,
    html: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    publish_body_construction_facts(main_thread, html);

    if html.is_connected() {
        let has_body = body_element(html.document()).is_some();
        body_element_may_have_changed(main_thread, html.document(), has_body);
    }
}

pub(super) fn publish_body_construction_facts(main_thread: &mut MainThread<'_>, html: NodeRef) {
    for child in html.children().filter(|&child| is_body_or_frameset(child)) {
        publish_whether_element_is_body(main_thread, child);
    }
}

pub(super) fn publish_whether_element_is_body(main_thread: &mut MainThread<'_>, element: NodeRef) {
    record_element_facts(main_thread, element, ELEMENT_FACTS_CONSTRUCTION);

    // The box of an element that starts or stops being the body element is built again.
    if box_is_of_body_element(main_thread, element)
        .is_some_and(|box_is_of_body| box_is_of_body != (body_element(element.document()) == Some(element)))
    {
        set_needs_layout_tree_update(main_thread, element, LayoutTreeUpdateReason::StyleChange);
    }
}

fn box_is_of_body_element(main_thread: &MainThread<'_>, element: NodeRef) -> Option<bool> {
    if !element.read(main_thread).core().has_layout_box() {
        return None;
    }
    let host = cssom_view::host_of(main_thread, element)?;
    let row = cssom_view::layout_node(main_thread, host, element)?;
    let flags = host.row_identities(cssom_view::forced_read()).identity_flags(row);
    Some(flags & NodeFlag::IsBody as u32 != 0)
}
