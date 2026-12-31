/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The datalist element, https://html.spec.whatwg.org/multipage/form-elements.html#the-datalist-element
//!
//! An input element whose list attribute names a datalist element shows its options as suggestions, such as the ticks
//! of a slider. The steps here tell those inputs when the options of a datalist element may have changed, in a task
//! of their own.

use ak::Utf16StringUnits;

use crate::dom::element::as_element;
use crate::dom::element_core::DATA_LIST_INPUT_NOTIFICATION_QUEUED;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::html::event_loop::task::{TaskSource, queue_a_global_task, queue_an_element_task};
use crate::html::input_shadow_tree;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// Whether a task that tells the inputs that use `data_list` as their suggestions source element is queued.
#[inline(always)]
fn input_notification_queued(data_list: NodeRef) -> bool {
    let core = data_list.element_core().expect("a datalist element is an element");
    core.class_state() & DATA_LIST_INPUT_NOTIFICATION_QUEUED != 0
}

#[inline(always)]
fn set_input_notification_queued(data_list: NodeRef, queued: bool) {
    let core = data_list.element_core().expect("a datalist element is an element");
    let state = core.class_state();
    core.set_class_state(match queued {
        true => state | DATA_LIST_INPUT_NOTIFICATION_QUEUED,
        false => state & !DATA_LIST_INPUT_NOTIFICATION_QUEUED,
    });
}

/// Has the inputs whose list attribute names `data_list`, a datalist element, show its options as they are now.
///
/// NB: The inputs are told once for any number of changes before the next task, so that parsing a long list of
///     options does not search the document for each of them. Without an id, no list attribute names the element.
pub(crate) fn notify_inputs_using_this_as_suggestions_source(main_thread: &mut MainThread<'_>, data_list: NodeRef) {
    if input_notification_queued(data_list) {
        return;
    }
    let has_id = data_list
        .element_core()
        .expect("a datalist element is an element")
        .id()
        .is_some();
    if !has_id {
        return;
    }
    set_input_notification_queued(data_list, true);
    queue_an_element_task(
        main_thread,
        data_list,
        TaskSource::DOMManipulation,
        |main_thread, data_list| {
            set_input_notification_queued(data_list, false);
            let id_holder = data_list.element_core().expect("a datalist element is an element");
            notify_inputs(main_thread, data_list.root(), |list| {
                id_holder.id().is_some_and(|id| units_equal(id.units(), list.units()))
            });
        },
    );
}

/// Tells the inputs that use the datalist element that `node` is in, if any, as their suggestions source element that
/// its options changed.
pub(crate) fn notify_data_list_ancestor(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // NB: The inputs that show the options of a datalist as ticks read their values and whether they are disabled.
    let mut ancestor = node.parent();
    while let Some(current) = ancestor {
        if current.class_id() == NodeClassId::HTMLDataListElement {
            notify_inputs_using_this_as_suggestions_source(main_thread, current);
            return;
        }
        ancestor = current.parent();
    }
}

/// The insertion steps of datalist elements.
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, data_list: NodeRef) {
    notify_inputs_using_this_as_suggestions_source(main_thread, data_list);
}

/// The children changed steps of datalist elements.
pub(crate) fn children_changed_steps(
    main_thread: &mut MayRunScript<'_>,
    data_list: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    notify_inputs_using_this_as_suggestions_source(main_thread, data_list);
}

/// The removing steps of datalist elements.
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    _data_list: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    // NB: An input whose suggestions source element was this datalist, in a tree it has left, shows the suggestions of
    //     whatever element its list attribute now names.
    queue_notification_of_inputs_with_a_list(tree, old_root);
}

/// The attribute change steps of datalist elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    data_list: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    // NB: An input whose suggestions source element was this datalist, under an id it no longer has, shows the
    //     suggestions of whatever element its list attribute now names.
    if value_changed && matches!(name.local_name().units(), Utf16StringUnits::Ascii(b"id")) {
        queue_notification_of_inputs_with_a_list(main_thread, data_list.root());
    }
}

/// Queues a task that tells each input element in the tree of `root` that has a list attribute that its suggestions
/// source element changed.
fn queue_notification_of_inputs_with_a_list(main_thread: &mut MainThread<'_>, root: NodeRef) {
    queue_a_global_task(main_thread, root, TaskSource::DOMManipulation, |main_thread, root| {
        notify_inputs(main_thread, root, |_| true);
    });
}

/// Tells each input element in the subtree of `root` whose list attribute `matches` that its suggestions source element
/// changed.
fn notify_inputs(main_thread: &mut MayRunScript<'_>, root: NodeRef, matches: impl Fn(&StringField) -> bool) {
    let mut current = Some(root);
    while let Some(node) = current {
        current = node.next_in_subtree(root);
        if node.class_id() == NodeClassId::HTMLInputElement
            && attribute(as_element(main_thread, node), ak::fly_string_raw!("list")).is_some_and(&matches)
        {
            input_shadow_tree::suggestions_source_element_did_change(main_thread, node);
        }
    }
}
