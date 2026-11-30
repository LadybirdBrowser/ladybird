/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The legend element, https://html.spec.whatwg.org/multipage/form-elements.html#the-legend-element

use super::presentational_hints::has_attribute;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;

/// Has the form controls in `node` refresh their disabled state, where it is a fieldset element whose disabled attribute
/// is specified, for which the first legend element child decides which of its descendants it disables.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-fieldset-disabled
fn refresh_disabled_state_of_form_controls_under_disabled_field_set(
    main_thread: &mut MainThread<'_>,
    node: Option<NodeRef>,
) {
    let Some(field_set) = node.filter(|node| node.class_id().is_a(NodeClassId::HTMLFieldSetElement)) else {
        return;
    };
    let is_disabled = field_set
        .read(main_thread)
        .as_element()
        .is_some_and(|field_set| has_attribute(field_set, "disabled"));
    if is_disabled {
        hooks::refresh_disabled_state_of_descendant_form_controls(main_thread, field_set);
    }
}

/// The insertion steps of a legend element.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    refresh_disabled_state_of_form_controls_under_disabled_field_set(main_thread, inserted_node.parent());
}

/// The moving steps of a legend element.
pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    moved_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_parent: NodeRef,
) {
    if is_subtree_root != IsSubtreeRoot::Yes {
        return;
    }
    refresh_disabled_state_of_form_controls_under_disabled_field_set(main_thread, Some(old_parent));
    let parent = moved_node.parent();
    if parent != Some(old_parent) {
        refresh_disabled_state_of_form_controls_under_disabled_field_set(main_thread, parent);
    }
}
