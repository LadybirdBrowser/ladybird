/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selectedcontent element, https://html.spec.whatwg.org/multipage/form-elements.html#the-selectedcontent-element
//!
//! A selectedcontent element keeps its disabled state as a bit of the class state of its core, see
//! dom/element_core.rs. The algorithms that update the selectedcontent elements of a select element are here too.

use crate::dom::clone::Cloning;
use crate::dom::clone::clone_a_node;
use crate::dom::element_core::SELECTEDCONTENT_DISABLED;
use crate::dom::hooks::HookException;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_ref::NodeRef;
use crate::dom::replace::replace_all_collecting;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::html::option;
use crate::html::presentational_hints::has_attribute;
use crate::html::select;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://html.spec.whatwg.org/multipage/form-elements.html#selectedcontent-disabled
#[inline(always)]
fn is_disabled(selectedcontent: NodeRef) -> bool {
    let core = selectedcontent
        .element_core()
        .expect("a selectedcontent element is an element");
    core.class_state() & SELECTEDCONTENT_DISABLED != 0
}

#[inline(always)]
fn set_disabled(selectedcontent: NodeRef, disabled: bool) {
    let core = selectedcontent
        .element_core()
        .expect("a selectedcontent element is an element");
    let state = core.class_state();
    core.set_class_state(match disabled {
        true => state | SELECTEDCONTENT_DISABLED,
        false => state & !SELECTEDCONTENT_DISABLED,
    });
}

fn has_multiple(main_thread: &MainThread<'_>, select: NodeRef) -> bool {
    let element = select
        .read(main_thread)
        .as_element()
        .expect("a select element is an element");
    has_attribute(element, "multiple")
}

/// The post-connection steps of selectedcontent elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-selectedcontent-element:html-element-post-connection-steps
pub(crate) fn post_connection_steps(main_thread: &mut MainThread<'_>, selectedcontent: NodeRef) {
    // The selectedcontent HTML element post-connection steps, given selectedcontent, are:

    // 1. Let nearestSelectAncestor be null.
    let mut nearest_select_ancestor = None;

    // 2. Let ancestor be selectedcontent's parent.
    // NB: This step is not necessary; the variable is never referenced.
    //     See https://github.com/whatwg/html/issues/11963.

    // 3. Set selectedcontent's disabled state to false.
    set_disabled(selectedcontent, false);

    // 4. For each ancestor of selectedcontent's ancestors, in reverse tree order:
    let mut ancestor = selectedcontent.parent();
    while let Some(current) = ancestor {
        match current.class_id() {
            // 1. If ancestor is a select element:
            NodeClassId::HTMLSelectElement => {
                // 1. If nearestSelectAncestor is null, then set nearestSelectAncestor to select.
                if nearest_select_ancestor.is_none() {
                    nearest_select_ancestor = Some(current);
                }
                // 2. Otherwise, set selectedcontent's disabled state to true.
                else {
                    set_disabled(selectedcontent, true);
                }
            }
            // 2. If ancestor is an option element or a selectedcontent element, then set selectedcontent's disabled
            //    state to true.
            NodeClassId::HTMLOptionElement | NodeClassId::HTMLSelectedContentElement => {
                set_disabled(selectedcontent, true);
            }
            _ => {}
        }
        ancestor = current.parent();
    }

    // 5. If nearestSelectAncestor is null or nearestSelectAncestor has the multiple attribute, then return.
    let Some(nearest_select_ancestor) = nearest_select_ancestor else {
        return;
    };
    if has_multiple(main_thread, nearest_select_ancestor) {
        return;
    }

    // 6. Run update a select's selectedcontent given nearestSelectAncestor.
    update_a_selects_selectedcontent(main_thread, nearest_select_ancestor);

    // 7. Run clear a select's non-primary selectedcontent elements given nearestSelectAncestor.
    clear_a_selects_non_primary_selectedcontent_elements(main_thread, nearest_select_ancestor);
}

/// The removing steps of selectedcontent elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-selectedcontent-element:html-element-removing-steps
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    // The selectedcontent HTML element removing steps, given removedNode, isSubtreeRoot, and oldAncestor are:

    // 1. If removedNode's disabled is true, then return.
    if is_disabled(removed_node) {
        return;
    }

    // 2. For each ancestor of removedNode's ancestors, in reverse tree order:
    //    1. If ancestor is a select element, then return.
    if option::first_ancestor_of_class(removed_node, NodeClassId::HTMLSelectElement).is_some() {
        return;
    }

    // 3. For each ancestor of oldAncestor's inclusive ancestors, in reverse tree order:
    //    1. If ancestor is a select element, then run update a select's selectedcontent given ancestor and return.
    let select = match old_ancestor.class_id() {
        NodeClassId::HTMLSelectElement => Some(old_ancestor),
        _ => option::first_ancestor_of_class(old_ancestor, NodeClassId::HTMLSelectElement),
    };
    if let Some(select) = select {
        update_a_selects_selectedcontent(main_thread, select);
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#clear-a-selectedcontent
fn clear_a_selectedcontent(main_thread: &mut MainThread<'_>, selectedcontent: NodeRef) {
    // To clear a selectedcontent given a selectedcontent element selectedcontent:

    // 1. Replace all with null within selectedcontent.
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| replace_all_collecting(main_thread, None, selectedcontent, list)) };
}

/// The first selectedcontent element descendant of `select` in tree order, if any.
fn first_selectedcontent_descendant(select: NodeRef) -> Option<NodeRef> {
    let mut node = select.first_child();
    while let Some(current) = node {
        if current.class_id() == NodeClassId::HTMLSelectedContentElement {
            return Some(current);
        }
        node = current.next_in_subtree(select);
    }
    None
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#select-enabled-selectedcontent
fn a_selects_enabled_selectedcontent(main_thread: &MainThread<'_>, select: NodeRef) -> Option<NodeRef> {
    // To get a select's enabled selectedcontent given a select element select:

    // 1. If select has the multiple attribute, then return null.
    if has_multiple(main_thread, select) {
        return None;
    }

    // 2. Let selectedcontent be the first selectedcontent element descendant of select in tree order if any such
    //    element exists; otherwise return null.
    let selectedcontent = first_selectedcontent_descendant(select)?;

    // 3. If selectedcontent is disabled, then return null.
    if is_disabled(selectedcontent) {
        return None;
    }

    // 4. Return selectedcontent.
    Some(selectedcontent)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#clear-a-select%27s-non-primary-selectedcontent-elements
fn clear_a_selects_non_primary_selectedcontent_elements(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // To clear a select's non-primary selectedcontent elements, given a select element select:

    // 1. Let passedFirstSelectedcontent be false.
    let mut passed_first_selectedcontent = false;

    // 2. For each descendant of select's descendants in tree order that is a selectedcontent element:
    let mut node = select.first_child();
    while let Some(descendant) = node {
        if descendant.class_id() == NodeClassId::HTMLSelectedContentElement {
            // 1. If passedFirstSelectedcontent is false, then set passedFirstSelectedcontent to true.
            if !passed_first_selectedcontent {
                passed_first_selectedcontent = true;
            }
            // 2. Otherwise, run clear a selectedcontent given descendant.
            else {
                clear_a_selectedcontent(main_thread, descendant);
            }
        }
        node = descendant.next_in_subtree(select);
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#update-a-select%27s-selectedcontent
pub(crate) fn update_a_selects_selectedcontent(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // To update a select's selectedcontent given a select element select:

    // 1. Let selectedcontent be the result of get a select's enabled selectedcontent given select.
    // 2. If selectedcontent is null, then return.
    let Some(selectedcontent) = a_selects_enabled_selectedcontent(main_thread, select) else {
        return;
    };

    // 3. Let option be the first option in select's list of options whose selectedness is true, if any such option
    //    exists, otherwise null.
    let mut option = None;
    select::for_each_option(select, |candidate| {
        if option::selectedness(candidate) {
            option = Some(candidate);
            return false;
        }
        true
    });

    match option {
        // 4. If option is null, then run clear a selectedcontent given selectedcontent.
        None => clear_a_selectedcontent(main_thread, selectedcontent),
        // 5. Otherwise, run clone an option into a selectedcontent given option and selectedcontent.
        Some(option) => clone_an_option_into_a_selectedcontent(main_thread, option, selectedcontent),
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#clone-an-option-into-a-selectedcontent
fn clone_an_option_into_a_selectedcontent(main_thread: &mut MainThread<'_>, option: NodeRef, selectedcontent: NodeRef) {
    // To clone an option into a selectedcontent, given an option element option and a selectedcontent element
    // selectedcontent:

    // SAFETY: The list lives for the call.
    unsafe {
        with_rooted_node_list(|list| {
            // 1. Let documentFragment be a new DocumentFragment whose node document is option's node document.
            let document = option.document();
            let document_fragment = create_document_fragment(main_thread, document);
            list.push(document_fragment);

            // 2. For each child of option's children:
            //    1. Let childClone be the result of running clone given child with subtree set to true.
            //    2. Append childClone to documentFragment.
            // NB: Cloning a node with documentFragment as its parent appends the clone to it. Neither can throw:
            //     cloning runs no constructors of custom elements, and a DocumentFragment takes any child of an option.
            let mut exception = HookException::new();
            let mut child = option.first_child();
            while let Some(current) = child {
                let mut cloning = Cloning::new(&mut exception, document);
                let copy = clone_a_node(
                    main_thread,
                    &mut cloning,
                    current,
                    true,
                    Some(document_fragment),
                    false,
                    list,
                );
                assert!(
                    copy.is_ok(),
                    "cloning the children of an option into a DocumentFragment does not throw"
                );
                child = current.next_sibling();
            }

            // 3. Replace all with documentFragment within selectedcontent.
            replace_all_collecting(main_thread, Some(document_fragment), selectedcontent, list);
        });
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:clone-an-option-into-a-selectedcontent
pub(crate) fn maybe_clone_an_option_into_selectedcontent(main_thread: &mut MainThread<'_>, option: NodeRef) {
    // To maybe clone an option into selectedcontent, given an option option:

    // 1. Let select be option's option element nearest ancestor select.
    // NB: The cached nearest ancestor select element is the option element nearest ancestor select of a connected
    //     option, as its insertion steps set it.
    let select = option::cached_nearest_ancestor_select(option);

    // 2. If all of the following conditions are true:
    //      - select is not null;
    //      - option's selectedness is true; and
    //      - select's enabled selectedcontent is not null,
    //    then run clone an option into a selectedcontent given option and select's enabled selectedcontent.
    let Some(select) = select else {
        return;
    };
    if !option::selectedness(option) {
        return;
    }
    if let Some(selectedcontent) = a_selects_enabled_selectedcontent(main_thread, select) {
        clone_an_option_into_a_selectedcontent(main_thread, option, selectedcontent);
    }
}

/// Runs maybe clone an option into selectedcontent given `option`, for the HTML parser, which runs it as it pops the
/// option off the stack of open elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:clone-an-option-into-a-selectedcontent
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_maybe_clone_into_selectedcontent(option: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    maybe_clone_an_option_into_selectedcontent(&mut main_thread, option);
}

/// Runs update a select's selectedcontent given `select`, for C++, which runs it as it sends select update
/// notifications.
/// https://html.spec.whatwg.org/multipage/form-elements.html#update-a-select%27s-selectedcontent
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_update_selectedcontent(select: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    update_a_selects_selectedcontent(&mut main_thread, select);
}
