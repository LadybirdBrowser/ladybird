/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fieldset element, https://html.spec.whatwg.org/multipage/form-elements.html#the-fieldset-element

use super::form;
use super::form_controls::refresh_disabled_state_of_descendant_form_controls;
use super::presentational_hints::has_attribute;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::stage::MainThread;

/// The insertion steps of a fieldset element, which tell its node document that it has one, as the invalidation of the
/// validity pseudo-classes needs to know.
pub(crate) fn insertion_steps(_main_thread: &mut MainThread<'_>, field_set: NodeRef) {
    form::note_connected(field_set);
}

/// The removing steps of a fieldset element, which tell its node document that the element left.
pub(crate) fn removing_steps(
    _main_thread: &mut MainThread<'_>,
    field_set: NodeRef,
    _: IsSubtreeRoot,
    _: NodeRef,
    _: NodeRef,
) {
    form::note_removed(field_set);
}

/// The attribute change steps of a fieldset element: a change to its disabled attribute changes which of its
/// descendant form controls are disabled.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-fieldset-disabled
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    field_set: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if matches!(name.local_name().units(), ak::Utf16StringUnits::Ascii(b"disabled")) {
        refresh_disabled_state_of_descendant_form_controls(main_thread, field_set);
    }
}

/// The children changed steps of a fieldset element: removing a legend element child can change which legend element
/// child is the first, which the descendants of a disabled fieldset are not disabled in.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-fieldset-disabled
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    field_set: NodeRef,
    _: ChildrenChangeKind,
    removed_child: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    let removed_legend = removed_child.is_some_and(|child| child.class_id().is_a(NodeClassId::HTMLLegendElement));
    if !removed_legend {
        return;
    }
    let is_disabled = field_set
        .read(main_thread)
        .as_element()
        .is_some_and(|field_set| has_attribute(field_set, ak::fly_string_raw!("disabled")));
    if is_disabled {
        refresh_disabled_state_of_descendant_form_controls(main_thread, field_set);
    }
}
