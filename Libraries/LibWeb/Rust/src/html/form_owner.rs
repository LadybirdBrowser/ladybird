/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The form owners of form-associated elements, and the associated elements of forms.
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner
//!
//! Both live in the extras of the nodes' rare data, see dom/rare_extras.rs, since most form-associated classes keep
//! their own state in C++, and a form-associated custom element is a plain HTML element:
//!
//! - A form-associated element keeps a [`FormAssociation`]: its form owner, held weakly, and its flags. The collector
//!   clears the weak reference of a form that dies, which leaves the element with no form owner rather than a freed
//!   pointer.
//! - A form element keeps a [`FormLists`]: the elements whose form owner it is and that are in its tree, in tree order,
//!   held strongly, and its default button, the first submit button among them.
//!
//! NB: Other engines keep the same shape: a weak pointer to the form owner in the element's rare data, and an ordered
//!     vector of the listed elements on the form.

use core::cell::Cell;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use hashbrown::HashSet;
use libgc_api::Trace;
use libgc_api::WeakImpl;
use smallvec::SmallVec;

use crate::dom::element_core::ELEMENT_IS_FORM_ASSOCIATED_CUSTOM;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_FORM_ASSOCIATED;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_LISTED;
use crate::dom::element_kind_facts::ladybird_html_element_categories;
use crate::dom::hooks;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNullableNodeRef;
use crate::dom::queries::is_before;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::slots::NodeListField;
use crate::dom::strings::units_hash;
use crate::html::form_controls::is_submit_button;
use crate::html::form_controls::update_face_disabled_state;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#parser-inserted-flag
const FORM_ASSOCIATION_PARSER_INSERTED: u8 = 1 << 0;
/// Whether the element is in the associated elements of its form owner, which it is where it was in the form's tree as
/// it was associated with the form.
const FORM_ASSOCIATION_IN_ASSOCIATED_ELEMENTS_LIST: u8 = 1 << 1;
/// Whether the element, a form-associated custom element, was disabled as its formDisabledCallback was last enqueued, see
/// form_controls.rs.
const FORM_ASSOCIATION_FACE_DISABLED_STATE: u8 = 1 << 2;

/// The state of a form-associated element that its form owner decides.
#[derive(Default)]
pub(crate) struct FormAssociation {
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner
    form_owner: Cell<Option<WeakImpl>>,
    /// The FORM_ASSOCIATION_* flags.
    flags: Cell<u8>,
}

impl FormAssociation {
    /// The form owner, or none where the element has none or its form died.
    #[inline(always)]
    fn form_owner(&self) -> Option<NodeRef> {
        // SAFETY: Only this module writes the field, never while it is read, and on the main thread.
        let weak = unsafe { &*self.form_owner.as_ptr() };
        // SAFETY: The cell of a live weak reference is a live form element.
        weak.as_ref()?
            .cell()
            .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast()) })
    }

    fn set_form_owner(&self, _main_thread: &mut MainThread<'_>, form: Option<NodeRef>) {
        // SAFETY: The form is a live cell, and the caller is on the main thread, which owns the heap.
        let weak = form.map(|form| unsafe { WeakImpl::for_cell(NonNull::from(form.cell()).cast()) });
        drop(self.form_owner.replace(weak));
    }

    #[inline(always)]
    fn has_flag(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    fn set_flag(&self, flag: u8, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }
}

/// The lists of a form element, or of a document.
struct FormLists {
    /// The form-associated elements whose form owner is the form and that are in its tree, in tree order.
    associated_elements: NodeListField,
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#default-button
    default_button: NodeMember,
    /// The listed form-associated elements whose form attribute was last set while the document was their node
    /// document, and that have it, whose form owners the IDs of the document's elements decide.
    elements_with_form_attribute: NodeListField,
}

impl Drop for FormLists {
    fn drop(&mut self) {
        self.associated_elements.free();
        self.elements_with_form_attribute.free();
    }
}

/// A field of the extras of a node that points at its FormLists, which only a form element or a document allocates.
pub(crate) struct FormListsField(Cell<*mut FormLists>);

impl Default for FormListsField {
    fn default() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }
}

impl Drop for FormListsField {
    fn drop(&mut self) {
        let lists = self.0.replace(core::ptr::null_mut());
        if !lists.is_null() {
            // SAFETY: The lists were allocated as a Box, and nothing reads them anymore.
            drop(unsafe { Box::from_raw(lists) });
        }
    }
}

// SAFETY: Visits the elements of the lists in place, in memory that the node owns, which only the DOM algorithms grow,
//         write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for FormListsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: See above.
        let Some(lists) = (unsafe { self.0.get().as_ref() }) else {
            return;
        };
        lists.associated_elements.trace(visitor);
        lists.elements_with_form_attribute.trace(visitor);
        // SAFETY: See above.
        unsafe { visitor.visit_owned_slots(&lists.default_button) };
    }
}

impl FormListsField {
    #[inline(always)]
    fn get<'a>(&self) -> Option<&'a FormLists> {
        // SAFETY: Only this module allocates and frees the lists, which live as long as the extras.
        unsafe { self.0.get().as_ref() }
    }

    fn ensure<'a>(&self) -> &'a FormLists {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::new(FormLists {
                associated_elements: NodeListField::new(),
                default_button: NodeMember::null(),
                elements_with_form_attribute: NodeListField::new(),
            })));
        }
        self.get().expect("the lists were allocated")
    }
}

/// Whether `element` is a form-associated element.
/// https://html.spec.whatwg.org/multipage/forms.html#form-associated-element
#[inline(always)]
pub(crate) fn is_form_associated_element(element: NodeRef) -> bool {
    if ladybird_html_element_categories[element.class_id().index()] & HTML_ELEMENT_IS_FORM_ASSOCIATED != 0 {
        return true;
    }
    element.class_id().is_a(NodeClassId::HTMLElement)
        && element
            .element_core()
            .is_some_and(|core| core.flags() & ELEMENT_IS_FORM_ASSOCIATED_CUSTOM != 0)
}

#[inline(always)]
fn association<'a>(element: NodeRef) -> Option<&'a FormAssociation> {
    rare_extras(element).map(|extras| &extras.form_association)
}

/// The form owner of `element`, a form-associated element.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner
#[inline(always)]
pub(crate) fn form_owner(element: NodeRef) -> Option<NodeRef> {
    association(element)?.form_owner()
}

#[inline(always)]
fn form_lists<'a>(form: NodeRef) -> Option<&'a FormLists> {
    rare_extras(form)?.form_lists.get()
}

/// The form-associated elements whose form owner is `form` and that are in its tree, in tree order, if it has any.
pub(crate) fn associated_elements<'a>(form: NodeRef) -> Option<&'a NodeListField> {
    form_lists(form).map(|lists| &lists.associated_elements)
}

/// The default button of `form`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#default-button
pub(crate) fn default_button(form: NodeRef) -> Option<NodeRef> {
    // SAFETY: The form keeps its default button alive.
    form_lists(form).and_then(|lists| unsafe { NodeRef::from_member(&lists.default_button) })
}

/// The index in `list` at which `element` goes, after the elements in it that precede it.
fn tree_order_insertion_index(list: &NodeListField, element: NodeRef) -> usize {
    let (mut low, mut high) = (0, list.len());
    while low < high {
        let middle = low + (high - low) / 2;
        if is_before(element, list.get(middle)) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// Makes the first submit button from `start_index` on in the associated elements of `lists` the default button.
fn recompute_default_button(main_thread: &mut MainThread<'_>, lists: &FormLists, start_index: usize) {
    lists.default_button.set(None);
    for index in start_index..lists.associated_elements.len() {
        let element = lists.associated_elements.get(index);
        if is_submit_button(main_thread, element) {
            lists.default_button.set(Some(element.pointer()));
            break;
        }
    }
}

/// Adds `element`, whose form owner is `form` and which is in its tree, to the associated elements of `form`.
fn add_associated_element(main_thread: &mut MainThread<'_>, form: NodeRef, element: NodeRef) {
    debug_assert!(element.root() == form.root());
    let lists = ensure_rare_extras(main_thread, form).form_lists.ensure();
    let list = &lists.associated_elements;
    let index = tree_order_insertion_index(list, element);
    let was_appended = index == list.len();
    list.insert(index, element);

    // OPTIMIZATION: An element that follows every other one cannot precede the default button, so the common case of
    //               building a form front to back never compares tree positions here.
    if is_submit_button(main_thread, element) {
        // SAFETY: The form keeps its default button alive.
        let current = unsafe { NodeRef::from_member(&lists.default_button) };
        if current.is_none_or(|current| !was_appended && is_before(element, current)) {
            lists.default_button.set(Some(element.pointer()));
        }
    }
}

/// Removes `element` from the associated elements of `form`, if it is among them.
fn remove_associated_element(main_thread: &mut MainThread<'_>, form: NodeRef, element: NodeRef) {
    let Some(lists) = form_lists(form) else {
        return;
    };
    let Some(index) = lists.associated_elements.position(element) else {
        return;
    };
    lists.associated_elements.remove(index);
    if lists.default_button.get() == Some(element.pointer()) {
        recompute_default_button(main_thread, lists, index);
    }
}

/// Sets the form owner of `element` to `form`, and keeps the associated elements of the old and the new form owner, and
/// their default buttons, up to date. Answers whether the form owner changed.
fn set_form_owner(main_thread: &mut MainThread<'_>, element: NodeRef, form: Option<NodeRef>) -> bool {
    let old_form = form_owner(element);
    if let Some(old_form) = old_form {
        remove_associated_element(main_thread, old_form, element);
    }
    let in_associated_elements_list = form.is_some_and(|form| element.root() == form.root());
    let association = match (form, association(element)) {
        (None, None) => return old_form.is_some(),
        (None, Some(association)) => association,
        (Some(_), _) => &ensure_rare_extras(main_thread, element).form_association,
    };
    association.set_form_owner(main_thread, form);
    if let Some(form) = form.filter(|_| in_associated_elements_list) {
        add_associated_element(main_thread, form, element);
    }
    association.set_flag(
        FORM_ASSOCIATION_IN_ASSOCIATED_ELEMENTS_LIST,
        in_associated_elements_list,
    );
    old_form != form
}

/// The form-associated elements in the inclusive subtree of `root` that are in the associated elements of their form
/// owners, by form owner, in tree order.
fn associated_elements_by_form(root: NodeRef) -> SmallVec<[(NodeRef, Vec<NodeRef>); 1]> {
    let mut by_form: SmallVec<[(NodeRef, Vec<NodeRef>); 1]> = SmallVec::new();
    let mut current = Some(root);
    while let Some(node) = current {
        current = node.next_in_subtree(root);
        if !node.class_id().is_a(NodeClassId::HTMLElement) || !is_form_associated_element(node) {
            continue;
        }
        let Some(association) = association(node) else {
            continue;
        };
        if !association.has_flag(FORM_ASSOCIATION_IN_ASSOCIATED_ELEMENTS_LIST) {
            continue;
        }
        let Some(form) = association.form_owner() else {
            continue;
        };
        match by_form.iter_mut().find(|(entry_form, _)| *entry_form == form) {
            Some((_, elements)) => elements.push(node),
            None => by_form.push((form, vec![node])),
        }
    }
    by_form
}

/// Moves the elements of `moved_elements`, which a move took to another place of the form's tree, to their new place
/// in the associated elements of `form`.
fn reposition_moved_associated_elements(main_thread: &mut MainThread<'_>, form: NodeRef, moved_elements: &[NodeRef]) {
    let Some(lists) = form_lists(form) else {
        return;
    };
    let list = &lists.associated_elements;
    if moved_elements.len() == list.len() {
        return;
    }
    let moved_element_set: HashSet<*const NodeCell> = moved_elements
        .iter()
        .map(|element| element.cell() as *const NodeCell)
        .collect();
    let mut index = 0;
    while index < list.len() {
        if moved_element_set.contains(&(list.get(index).cell() as *const NodeCell)) {
            list.remove(index);
        } else {
            index += 1;
        }
    }
    let index = tree_order_insertion_index(list, moved_elements[0]);
    for (offset, element) in moved_elements.iter().enumerate() {
        list.insert(index + offset, *element);
    }
    recompute_default_button(main_thread, lists, 0);
}

/// Tells the form owner of `element` that whether `element` is a submit button may have changed.
pub(crate) fn submit_button_state_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some(association) = association(element) else {
        return;
    };
    if !association.has_flag(FORM_ASSOCIATION_IN_ASSOCIATED_ELEMENTS_LIST) {
        return;
    }
    let Some(form) = association.form_owner() else {
        return;
    };
    let Some(lists) = form_lists(form) else {
        return;
    };
    // SAFETY: The form keeps its default button alive.
    let current = unsafe { NodeRef::from_member(&lists.default_button) };
    if is_submit_button(main_thread, element) {
        if current.is_none_or(|current| is_before(element, current)) {
            lists.default_button.set(Some(element.pointer()));
        }
    } else if current == Some(element) {
        recompute_default_button(main_thread, lists, 0);
    }
}

/// Whether `element`, a form-associated element, is listed.
/// https://html.spec.whatwg.org/multipage/forms.html#category-listed
#[inline(always)]
pub(crate) fn is_listed(element: NodeRef) -> bool {
    ladybird_html_element_categories[element.class_id().index()] & HTML_ELEMENT_IS_LISTED != 0
        || is_form_associated_custom_element(element)
}

/// Whether `element` is a form-associated custom element.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element
#[inline(always)]
pub(crate) fn is_form_associated_custom_element(element: NodeRef) -> bool {
    element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_IS_FORM_ASSOCIATED_CUSTOM != 0)
}

/// Whether `element`, a form-associated custom element, was disabled as its formDisabledCallback was last enqueued.
pub(crate) fn face_disabled_state(element: NodeRef) -> bool {
    association(element).is_some_and(|association| association.has_flag(FORM_ASSOCIATION_FACE_DISABLED_STATE))
}

/// Records whether `element`, a form-associated custom element, was disabled as its formDisabledCallback was enqueued.
pub(crate) fn set_face_disabled_state(main_thread: &mut MainThread<'_>, element: NodeRef, value: bool) {
    let association = match value {
        true => &ensure_rare_extras(main_thread, element).form_association,
        false => match association(element) {
            Some(association) => association,
            None => return,
        },
    };
    association.set_flag(FORM_ASSOCIATION_FACE_DISABLED_STATE, value);
}

/// Whether `element` has a form content attribute.
fn has_form_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    element
        .read(main_thread)
        .as_element()
        .is_some_and(|element| has_attribute(element, "form"))
}

/// The parent of a subtree whose insertion steps are running, and the nearest inclusive ancestor of it that is a form
/// element, if it has one.
#[derive(Clone, Copy)]
struct SubtreeInsertion {
    parent: NodeRef,
    nearest_inclusive_form_ancestor_of_parent: Option<NodeRef>,
}

/// The nearest ancestor form element of `element`, if it has one.
fn nearest_form_ancestor(element: NodeRef, subtree_insertion: Option<SubtreeInsertion>) -> Option<NodeRef> {
    let mut ancestor = element.parent();
    while let Some(node) = ancestor {
        // OPTIMIZATION: The ancestors of an element in an inserted subtree end with the inclusive ancestors of the
        //               subtree's parent, whose nearest form element is worked out once for the whole subtree.
        if let Some(subtree_insertion) = subtree_insertion
            && node == subtree_insertion.parent
        {
            return subtree_insertion.nearest_inclusive_form_ancestor_of_parent;
        }
        if node.class_id().is_a(NodeClassId::HTMLFormElement) {
            return Some(node);
        }
        ancestor = node.parent();
    }
    None
}

/// The value of the form content attribute of `element`, if it has one.
fn form_attribute_value<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<Utf16StringUnits<'a>> {
    let element = element.read(main_thread).as_element()?;
    // OPTIMIZATION: The subtree name filter of the element holds the bit of the local name of each of its attributes,
    //               as DOM::Element's name_filter_bit() works it out, which rules out a form attribute on most elements
    //               without a walk of the attribute list.
    let form_name_filter_bit = 1u64 << (units_hash(&Utf16StringUnits::Ascii(b"form")) % 64);
    if element.subtree_name_filter() & form_name_filter_bit == 0 {
        return None;
    }
    Some(attribute(element, "form")?.units())
}

/// Associates `element` with `form`, or with no form, and tells C++ where that changed its form owner.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-association
fn associate(main_thread: &mut MainThread<'_>, element: NodeRef, form: Option<NodeRef>) {
    let old_form = form_owner(element);
    if set_form_owner(main_thread, element, form) {
        // If an element listed in a form element's past names map changes form owner, then its entries must be removed
        // from that map.
        if let Some(old_form) = old_form {
            crate::html::form::remove_past_names_of_associated_element(old_form, element);
        }
        hooks::form_owner_changed(main_thread, element, old_form);
    }
}

fn set_parser_inserted_flag(main_thread: &mut MainThread<'_>, element: NodeRef, value: bool) {
    let association = match value {
        true => &ensure_rare_extras(main_thread, element).form_association,
        false => match association(element) {
            Some(association) => association,
            None => return,
        },
    };
    association.set_flag(FORM_ASSOCIATION_PARSER_INSERTED, value);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#reset-the-form-owner
pub(crate) fn reset_form_owner(main_thread: &mut MainThread<'_>, element: NodeRef) {
    reset_form_owner_during(main_thread, element, None);
}

/// Resets the form owner of `element`, while the insertion steps of `subtree_insertion` run if it is given.
fn reset_form_owner_during(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    subtree_insertion: Option<SubtreeInsertion>,
) {
    // To reset the form owner of a form-associated element element:

    // 1. Unset element's parser inserted flag.
    set_parser_inserted_flag(main_thread, element, false);

    // 2. Let newForm be null.
    // NB: Each of the branches below sets it, to null where it finds no form element.
    let new_form: Option<NodeRef>;

    // 3. If element is listed, has a form content attribute, and is connected:
    let form_attribute_value = match is_listed(element) && element.is_connected() {
        true => form_attribute_value(main_thread, element),
        false => None,
    };
    if let Some(value) = form_attribute_value {
        // 1. If the first element in element's tree, in tree order, to have an ID that is identical to element's form
        //    content attribute's value, is a form element, then set newForm to that form element.
        new_form = get_an_element_by_id(element.root(), value)
            .filter(|candidate| candidate.class_id().is_a(NodeClassId::HTMLFormElement));
    }
    // 4. Otherwise, if element has an ancestor form element, then set newForm to the nearest such ancestor form element.
    else {
        new_form = nearest_form_ancestor(element, subtree_insertion);
    }

    // 5. If element's form owner is newForm, then return.
    let old_form = form_owner(element);
    if old_form == new_form {
        // NB: The element may have become or stopped being the first submit button of its form.
        if let Some(form) = old_form
            && is_submit_button(main_thread, element)
        {
            crate::html::form::default_button_state_maybe_changed(main_thread, form, None, false);
        }
        return;
    }

    // 6. Set element's form owner to newForm.
    associate(main_thread, element, new_form);

    // AD-HOC: The spec states:
    //         - When the user agent resets the form owner of a form-associated custom element and doing so changes the
    //           form owner, its formAssociatedCallback is called, given the new form owner (or null if no owner) as an
    //           argument.
    //         However, this is not specified as algorithmic steps, so we have to do this ourselves.
    //         Spec issue: https://github.com/whatwg/html/issues/12169
    if is_form_associated_custom_element(element) {
        hooks::enqueue_form_associated_callback_reaction(main_thread, element, new_form);
    }

    // NB: The element may have been the default button of its old form, and may be that of its new one.
    if is_submit_button(main_thread, element) {
        for form in [old_form, new_form].into_iter().flatten() {
            crate::html::form::default_button_state_maybe_changed(main_thread, form, None, false);
        }
    }
}

/// Whether `element` has a form owner that is not in its tree.
fn form_owner_is_in_another_tree(element: NodeRef) -> bool {
    form_owner(element).is_some_and(|form| form.root() != element.root())
}

/// The insertion steps for form-associated elements.
/// https://html.spec.whatwg.org/multipage/infrastructure.html#html-insertion-steps
fn insertion_steps(main_thread: &mut MainThread<'_>, element: NodeRef, subtree_insertion: Option<SubtreeInsertion>) {
    if let Some(association) = association(element)
        && association.has_flag(FORM_ASSOCIATION_PARSER_INSERTED)
    {
        // NB: The parser associated the element with its form before it was in the form's tree, so it joins the
        //     form's associated elements now.
        if let Some(form) = association.form_owner() {
            if !association.has_flag(FORM_ASSOCIATION_IN_ASSOCIATED_ELEMENTS_LIST) {
                add_associated_element(main_thread, form, element);
                association.set_flag(FORM_ASSOCIATION_IN_ASSOCIATED_ELEMENTS_LIST, true);
            }
            if is_submit_button(main_thread, element) {
                crate::html::form::default_button_state_maybe_changed(main_thread, form, None, false);
            }
        }
        return;
    }

    // If the form-associated element's parser inserted flag is not set, then reset the form owner of the
    // form-associated element.
    reset_form_owner_during(main_thread, element, subtree_insertion);
}

/// The removing steps for form-associated elements.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:nodes-are-removed
fn removing_steps(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. If the form-associated element has a form owner and the form-associated element and its form owner are no
    //    longer in the same tree, then reset the form owner of the form-associated element.
    if form_owner_is_in_another_tree(element) {
        reset_form_owner(main_thread, element);
    }
}

/// The moving steps for form-associated elements.
fn moving_steps(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if form_owner_is_in_another_tree(element) {
        reset_form_owner(main_thread, element);
    } else if let Some(form) = form_owner(element)
        && is_submit_button(main_thread, element)
    {
        crate::html::form::default_button_state_maybe_changed(main_thread, form, None, false);
    }
}

/// The elements of the document `document` with a form attribute, if it keeps any.
fn elements_with_form_attribute<'a>(document: NodeRef) -> Option<&'a NodeListField> {
    form_lists(document).map(|lists| &lists.elements_with_form_attribute)
}

/// Resets the form owner of every element with a form attribute of `document` that `filter` accepts.
fn reset_form_owners_of_elements_with_form_attribute(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    filter: impl Fn(NodeRef) -> bool,
) {
    // NB: Resetting a form owner leaves the list as it is, but the list is read again for each element anyway.
    let mut index = 0;
    while let Some(list) = elements_with_form_attribute(document)
        && index < list.len()
    {
        let element = list.get(index);
        index += 1;
        if filter(element) {
            reset_form_owner(main_thread, element);
        }
    }
}

/// The form owner of `element`, a form-associated element, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_owner(element: &NodeCell) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    form_owner(element).map_or(core::ptr::null(), |form| form.cell() as *const NodeCell)
}

/// The associated elements of `form`, as `count` GC::Member<Node>s, for C++, which reads them while it changes no
/// form owner.
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_associated_elements(form: &NodeCell, count: &mut usize) -> *const NodeMember {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { NodeRef::from_cell(form, &main_thread) };
    match form_lists(form) {
        Some(lists) => {
            *count = lists.associated_elements.len();
            lists.associated_elements.as_ptr()
        }
        None => {
            *count = 0;
            core::ptr::null()
        }
    }
}

/// The default button of `form`, for C++.
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_default_button(form: &NodeCell) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { NodeRef::from_cell(form, &main_thread) };
    default_button(form).map_or(core::ptr::null(), |button| button.cell() as *const NodeCell)
}

/// Moves the form-associated elements in the inclusive subtree of `root`, which a move took to another place, to their
/// new places in the associated elements of their forms, for C++.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_reposition_associated_elements_after_move(root: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let root = unsafe { NodeRef::from_cell(root, &main_thread) };
    for (form, moved_elements) in associated_elements_by_form(root) {
        reposition_moved_associated_elements(&mut main_thread, form, &moved_elements);
    }
}

/// Tells the form owner of `element` that whether `element` is a submit button may have changed, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_submit_button_state_changed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    submit_button_state_changed(&mut main_thread, element);
}

/// Runs the insertion steps of `element`, a form-associated element, for C++, then has it follow its disabled state.
/// `subtree_insertion_parent` is the parent of the subtree whose insertion steps are running, if C++ knows of one, and
/// `nearest_inclusive_form_ancestor_of_parent` the nearest inclusive ancestor of that parent that is a form element.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_associated_element_was_inserted(
    element: &NodeCell,
    subtree_insertion_parent: RawNullableNodeRef,
    nearest_inclusive_form_ancestor_of_parent: RawNullableNodeRef,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let subtree_insertion = Option::<NodeRef>::from(subtree_insertion_parent).map(|parent| SubtreeInsertion {
        parent,
        nearest_inclusive_form_ancestor_of_parent: nearest_inclusive_form_ancestor_of_parent.into(),
    });
    insertion_steps(&mut main_thread, element, subtree_insertion);
    update_face_disabled_state(&mut main_thread, element);
}

/// Runs the removing steps of `element`, a form-associated element, for C++, then has it follow its disabled state.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_associated_element_was_removed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    removing_steps(&mut main_thread, element);
    update_face_disabled_state(&mut main_thread, element);
}

/// Runs the moving steps of `element`, a form-associated element, for C++, then has it follow its disabled state.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_associated_element_was_moved(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    moving_steps(&mut main_thread, element);
    update_face_disabled_state(&mut main_thread, element);
}

/// Runs the steps for the form content attribute of `element`, a form-associated element, which was set, changed or
/// removed, and which had a value before where `had_value` is set.
pub(crate) fn form_attribute_changed(main_thread: &mut MainThread<'_>, element: NodeRef, had_value: bool) {
    // NB: The node document keeps the elements with a form attribute, whose form owners the IDs of its elements decide.
    let document = element.document();
    if has_form_attribute(main_thread, element) {
        let list = &ensure_rare_extras(main_thread, document)
            .form_lists
            .ensure()
            .elements_with_form_attribute;
        // NB: An element whose attribute changed value is in the list already, unless it was adopted from another
        //     document since it got the attribute.
        if !had_value || list.position(element).is_none() {
            list.push(element);
        }
    } else if let Some(list) = elements_with_form_attribute(document) {
        while let Some(index) = list.position(element) {
            list.remove(index);
        }
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:category-listed-3
    // When a listed form-associated element's form attribute is set, changed, or removed, then the user agent must
    // reset the form owner of that element.
    reset_form_owner(main_thread, element);
}

/// Resets the form owner of `element`, a form-associated custom element that was just upgraded, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_reset_form_owner_after_upgrade(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // NB: The element was not form-associated yet when its form attribute was set, so it is not among the elements
    //     with a form attribute, whose form owners change with the IDs of the document's elements. This keeps it there
    //     as it resets its form owner.
    form_attribute_changed(&mut main_thread, element, true);
}

/// Resets the form owners of the elements with a form attribute of `document`, whose elements' IDs changed, for C++.
///
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:category-listed-4
/// When a listed form-associated element has a form attribute and the ID of any of the elements in the tree changes,
/// then the user agent must reset the form owner of that form-associated element.
///
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:category-listed-5
/// When a listed form-associated element has a form attribute and an element with an ID is inserted into or removed
/// from the Document, then the user agent must reset the form owner of that form-associated element.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_reset_form_owners_of_elements_with_form_attribute(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    reset_form_owners_of_elements_with_form_attribute(&mut main_thread, document, |_| true);
}

/// Resets the form owners of the elements with a form attribute of `document` after `subtree` moved: all of them where
/// `moved_ids` is set, and otherwise those in `subtree` where its root changed, for C++.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_reset_form_owners_after_subtree_move(
    document: &NodeCell,
    subtree: &NodeCell,
    root_changed: bool,
    moved_ids: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    // SAFETY: See above.
    let subtree = unsafe { NodeRef::from_cell(subtree, &main_thread) };
    // NB: An ID-less control can gain a form owner when it enters a different tree scope. Descendants in a nested
    //     shadow tree keep their scope, so only ordinary descendants need this additional reset.
    reset_form_owners_of_elements_with_form_attribute(&mut main_thread, document, |element| {
        moved_ids || (root_changed && is_inclusive_ancestor(subtree, element))
    });
}

/// Whether `ancestor` is an inclusive ancestor of `node`.
fn is_inclusive_ancestor(ancestor: NodeRef, node: NodeRef) -> bool {
    let mut current = Some(node);
    while let Some(inclusive_ancestor) = current {
        if inclusive_ancestor == ancestor {
            return true;
        }
        current = inclusive_ancestor.parent();
    }
    false
}

/// Associates `element`, which the HTML parser creates, with `form`, the element pointed to by the form element
/// pointer, and sets its parser inserted flag, for C++.
/// https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_associate_with_parser_form(element: &NodeCell, form: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: See above.
    let form = unsafe { NodeRef::from_cell(form, &main_thread) };
    associate(&mut main_thread, element, Some(form));
    set_parser_inserted_flag(&mut main_thread, element, true);
}
