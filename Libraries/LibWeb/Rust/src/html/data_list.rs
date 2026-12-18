/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The datalist element, https://html.spec.whatwg.org/multipage/form-elements.html#the-datalist-element
//!
//! An input element whose list attribute names a datalist element shows its options as suggestions, such as the ticks
//! of a slider. The steps here tell those inputs when the options of a datalist element may have changed, in a task
//! that hooks::data_list_step() queues.

use ak::Utf16StringUnits;

use crate::dom::element::as_element;
use crate::dom::element_core::DATA_LIST_INPUT_NOTIFICATION_QUEUED;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks;
use crate::dom::hooks::DataListStep;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNullableNodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal;
use crate::html::input_shadow_tree;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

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
    hooks::data_list_step(main_thread, data_list, DataListStep::QueueInputNotification, data_list);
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
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, data_list: NodeRef) {
    notify_inputs_using_this_as_suggestions_source(main_thread, data_list);
}

/// The children changed steps of datalist elements.
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    data_list: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
) {
    notify_inputs_using_this_as_suggestions_source(main_thread, data_list);
}

/// The removing steps of datalist elements.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    data_list: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    // NB: An input whose suggestions source element was this datalist, in a tree it has left, shows the suggestions of
    //     whatever element its list attribute now names.
    hooks::data_list_step(
        main_thread,
        data_list,
        DataListStep::QueueInputNotificationInTree,
        old_root,
    );
}

/// The attribute change steps of datalist elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    data_list: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    // NB: An input whose suggestions source element was this datalist, under an id it no longer has, shows the
    //     suggestions of whatever element its list attribute now names.
    if value_changed && matches!(name.local_name().units(), Utf16StringUnits::Ascii(b"id")) {
        hooks::data_list_step(
            main_thread,
            data_list,
            DataListStep::QueueInputNotificationInTree,
            data_list.root(),
        );
    }
}

/// Runs the task that tells input elements that their suggestions source element changed, for C++. Without `root`, the
/// task was queued for `data_list`: it clears the flag that says so, and tells each input element in the root of
/// `data_list` whose list attribute is its id. With `root`, it tells each input element in `root` that has a list
/// attribute.
///
/// # Safety
///
/// The nodes must be live, the first a datalist element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_data_list_input_notification_ran(data_list: &NodeCell, root: RawNullableNodeRef) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, data_list) = unsafe { main_thread_and_node(data_list) };
    let root: Option<NodeRef> = root.into();
    let id_holder = match root {
        Some(_) => None,
        None => {
            set_input_notification_queued(data_list, false);
            Some(data_list.element_core().expect("a datalist element is an element"))
        }
    };
    let root = root.unwrap_or_else(|| data_list.root());
    let mut current = Some(root);
    while let Some(node) = current {
        current = node.next_in_subtree(root);
        if node.class_id() != NodeClassId::HTMLInputElement {
            continue;
        }
        let list = attribute(as_element(&main_thread, node), ak::fly_string_raw!("list"));
        let matches = match (id_holder, list) {
            (Some(core), Some(list)) => core.id().is_some_and(|id| units_equal(id.units(), list.units())),
            (None, list) => list.is_some(),
            (Some(_), None) => false,
        };
        if matches {
            input_shadow_tree::suggestions_source_element_did_change(&mut main_thread, node);
        }
    }
}
