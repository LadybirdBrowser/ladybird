/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The options collection of a select element, and the members of the select element that act like its own,
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmloptionscollection
//!
//! The collection is a DOM::HTML::HTMLOptionsCollection that C++ allocates, whose filter, the SelectOptions filter of
//! dom/collection.rs, Rust matches. The select element keeps it among its collections, so the steps here work on the
//! collection by its select element.

use core::ptr::NonNull;

use crate::dom::collection;
use crate::dom::collection::CollectionCell;
use crate::dom::collection::CollectionFilter;
use crate::dom::collection::cached_collection;
use crate::dom::hooks;
use crate::dom::hooks::CreatedElementName;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::remove::remove;
use crate::dom::replace::replace;
use crate::html::select;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The exception that a member of HTMLOptionsCollection or HTMLSelectElement throws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionsException {
    /// A "HierarchyRequestError" DOMException with the message.
    HierarchyRequestError(&'static str),
    /// A "NotFoundError" DOMException with the message.
    NotFoundError(&'static str),
    /// The exception that inserting or replacing a node throws for the answer.
    PreInsert(PreInsertValidity),
}

/// The before argument of add().
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddBefore {
    Null,
    Element(NodeRef),
    Index(i32),
}

/// The options collection of `select`, which `select` keeps.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-options
pub(crate) fn options(main_thread: &mut MainThread<'_>, select: NodeRef) -> NonNull<CollectionCell> {
    // The options IDL attribute must return an HTMLOptionsCollection rooted at the select node, whose filter matches
    // the elements in the list of options.
    cached_collection(main_thread, select, CollectionFilter::SelectOptions)
}

/// The number of nodes represented by the options collection of `select`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
pub(crate) fn length(main_thread: &mut MainThread<'_>, select: NodeRef) -> u32 {
    let options = options(main_thread, select);
    // SAFETY: The select element keeps its options collection alive.
    collection::length(main_thread, unsafe { options.as_ref() })
}

/// The node at `index` in the options collection of `select`, if any.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
pub(crate) fn item(main_thread: &mut MainThread<'_>, select: NodeRef, index: u32) -> Option<NodeRef> {
    let options = options(main_thread, select);
    // SAFETY: The select element keeps its options collection alive.
    collection::item(main_thread, unsafe { options.as_ref() }, index)
}

/// The first node in the options collection of `select` whose id or name is `key`.
/// https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
pub(crate) fn named_item(main_thread: &mut MainThread<'_>, select: NodeRef, key: &ak::Utf16String) -> Option<NodeRef> {
    let options = options(main_thread, select);
    // SAFETY: The select element keeps its options collection alive.
    hooks::collection_named_item(main_thread, unsafe { options.as_ref() }, key)
}

/// A new option element with no attributes and no child nodes, whose node document is that of `select`.
fn create_an_option_element(main_thread: &mut MainThread<'_>, select: NodeRef) -> NodeRef {
    hooks::create_html_element(main_thread, select.document(), CreatedElementName::Option)
}

/// Appends `node` to `parent`.
/// https://dom.spec.whatwg.org/#concept-node-append
fn append(main_thread: &mut MainThread<'_>, node: NodeRef, parent: NodeRef) -> Result<(), OptionsException> {
    // To append a node to a parent, pre-insert node into parent before null.
    match pre_insert(main_thread, node, parent, None, &[node]) {
        PreInsertValidity::Valid => Ok(()),
        validity => Err(OptionsException::PreInsert(validity)),
    }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
pub(crate) fn set_length(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    value: u32,
) -> Result<(), OptionsException> {
    // 1. Let current be the number of nodes represented by the collection.
    let current = length(main_thread, select);

    // 2. If the given value is greater than current, then:
    if value > current {
        // 1. If the given value is greater than 100,000, then return.
        if value > 100_000 {
            return Ok(());
        }

        // 2. Let n be value − current.
        let n = value - current;

        // 3. Append new option elements to the select element on which this is rooted given n.
        append_new_option_elements(main_thread, select, n)?;
    }

    // 3. If the given value is less than current, then:
    if value < current {
        // 1. Let n be current − value.
        let n = current - value;

        // 2. Remove the last n nodes in the collection from their parent nodes.
        for _ in 0..n {
            let last = length(main_thread, select)
                .checked_sub(1)
                .and_then(|index| item(main_thread, select, index));
            if let Some(last) = last {
                remove_from_parent(main_thread, last);
            }
        }
    }

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#append-new-option-elements
fn append_new_option_elements(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    count: u32,
) -> Result<(), OptionsException> {
    // 1. Let fragment be the result of creating a document fragment given select's node document.
    // 2. Append count new option elements to fragment.
    // 3. Append fragment to select.
    // NB: Each new option element is appended to select on its own, rather than in a fragment, as before.
    for _ in 0..count {
        let option = create_an_option_element(main_thread, select);
        append(main_thread, option, select)?;
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-childnode-remove
fn remove_from_parent(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // 1. If this's parent is null, then return.
    if node.parent().is_none() {
        return;
    }

    // 2. Remove this.
    remove(main_thread, node, false);
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
pub(crate) fn set_value_of_indexed_property(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    index: u32,
    option: Option<NodeRef>,
) -> Result<(), OptionsException> {
    // INTEROP: The spec does not seem to require this, but it is consistent with the handling of length, and with
    //          other browsers.
    if index >= 100_000 {
        return Ok(());
    }

    // 1. If value is null, then remove an option from collection given index and return.
    let Some(option) = option else {
        remove_an_option(main_thread, select, index as i32);
        return Ok(());
    };

    // 2. Let length be the number of nodes represented by collection.
    let length = length(main_thread, select);

    // 3. Let delta be index − length.
    let delta = i64::from(index) - i64::from(length);

    // 4. If delta is greater than 0, then append new option elements to the select element on which collection is
    //    rooted given delta.
    if delta > 0 {
        append_new_option_elements(main_thread, select, delta as u32)?;
    }

    // 5. If delta is greater than or equal to 0, then append value to the select element on which collection is
    //    rooted. Otherwise, replace the indexth element in collection by value.
    if delta >= 0 {
        return append(main_thread, option, select);
    }
    let child = item(main_thread, select, index).expect("the index is less than the length");
    let parent = child.parent().expect("a node in the collection has a parent");
    match replace(main_thread, child, option, parent, &[option]) {
        PreInsertValidity::Valid => Ok(()),
        validity => Err(OptionsException::PreInsert(validity)),
    }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-add
pub(crate) fn add(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    element: NodeRef,
    before: AddBefore,
) -> Result<(), OptionsException> {
    let before_element = match before {
        AddBefore::Element(before_element) => Some(before_element),
        AddBefore::Null | AddBefore::Index(_) => None,
    };

    // 1. If element is an ancestor of the select element on which this is rooted, then throw a
    //    "HierarchyRequestError" DOMException.
    if element.read(main_thread).is_ancestor_of(select.read(main_thread)) {
        return Err(OptionsException::HierarchyRequestError(
            "The provided element is an ancestor of the root select element.",
        ));
    }

    // 2. If before is an element, but that element isn't a descendant of the select element on which this is rooted,
    //    then throw a "NotFoundError" DOMException.
    if let Some(before_element) = before_element
        && !select
            .read(main_thread)
            .is_ancestor_of(before_element.read(main_thread))
    {
        return Err(OptionsException::NotFoundError(
            "The 'before' element is not a descendant of the root select element.",
        ));
    }

    // 3. If element and before are the same element, then return.
    if before_element == Some(element) {
        return Ok(());
    }

    // 4. Let reference be null.
    // 5. If before is a node, then set reference to before. Otherwise, if before is an integer and there is a beforeth
    //    node in this, then set reference to that node.
    let reference = match before {
        AddBefore::Element(before_element) => Some(before_element),
        AddBefore::Index(index) => u32::try_from(index)
            .ok()
            .and_then(|index| item(main_thread, select, index)),
        AddBefore::Null => None,
    };

    // 6. Let parent be reference's parent node if reference is not null; otherwise the select element on which this is
    //    rooted.
    let parent = match reference {
        Some(reference) => reference
            .parent()
            .expect("a descendant of the select element has a parent"),
        None => select,
    };

    // 7. Pre-insert element into parent node before reference.
    match pre_insert(main_thread, element, parent, reference, &[element]) {
        PreInsertValidity::Valid => Ok(()),
        validity => Err(OptionsException::PreInsert(validity)),
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-add
pub(crate) fn select_add(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    element: NodeRef,
    before: AddBefore,
) -> Result<(), OptionsException> {
    // Similarly, the add(element, before) method must act like its namesake method on that same options collection.
    add(main_thread, select, element, before)?;

    // AD-HOC: Runs the selectedness setting algorithm, which the spec does not.
    select::update_selectedness(main_thread, select);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmloptionscollection-remove-an-option
pub(crate) fn remove_an_option(main_thread: &mut MainThread<'_>, select: NodeRef, index: i32) {
    // 1. If the number of nodes represented by collection is 0, then return.
    let length = length(main_thread, select);
    if length == 0 {
        return;
    }

    // 2. If index is not a number greater than or equal to 0 and less than the number of nodes represented by
    //    collection, then return.
    let Ok(index) = u32::try_from(index) else {
        return;
    };
    if index >= length {
        return;
    }

    // 3. Let element be the indexth element in collection.
    let element = item(main_thread, select, index).expect("the index is less than the length");

    // 4. Remove element from its parent node.
    remove_from_parent(main_thread, element);
}

/// Sets the value of the indexed property `index` of the options collection of `select`, or of `select` itself, to
/// `option`, for the C++ bindings, and answers which DOMException to throw, if they throw one.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element:set-the-value-of-a-new-indexed-property
///
/// # Safety
///
/// The nodes must be live, `select` a select element and `option` an element, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_options_set_value_of_indexed_property(
    select: &NodeCell,
    index: u32,
    option: Option<&NodeCell>,
) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (select, option) = unsafe {
        (
            NodeRef::from_cell(select, &main_thread),
            option.map(|option| NodeRef::from_cell(option, &main_thread)),
        )
    };
    match set_value_of_indexed_property(&mut main_thread, select, index, option) {
        Ok(()) => PreInsertValidity::Valid,
        Err(OptionsException::PreInsert(validity)) => validity,
        Err(OptionsException::HierarchyRequestError(_) | OptionsException::NotFoundError(_)) => {
            unreachable!("the setter throws only what inserting a node throws")
        }
    }
}

/// The node at `index` in the options collection of `select`, or null, for the C++ bindings of its indexed properties.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_item(select: &NodeCell, index: u32) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    item(&mut main_thread, select, index).map_or(core::ptr::null(), |option| option.cell() as *const NodeCell)
}
