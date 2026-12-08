/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The checkedness of input elements and their radio button groups,
//! https://html.spec.whatwg.org/multipage/input.html#radio-button-group
//!
//! NB: The radio buttons that have a name and a form owner in their tree, or no form owner and a document or shadow
//!     root as the root of their tree, are registered with the radio button groups of that form, document or shadow
//!     root, its scope. Each group knows its members, its checked member and how many members are required, so that
//!     checking a radio button and answering whether a group is suffering from being missing does not walk the tree.
//!     Radio buttons that have no scope fall back to walking their tree.

use core::cell::OnceCell;
use core::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;

use crate::dom::element::Element;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::hooks;
use crate::dom::hooks::InputStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_core::NodePointer;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::units_equal;
use crate::html::form::name_attribute;
use crate::html::form_owner::form_owner;
use crate::html::input_state::type_state;
use crate::html::presentational_hints::has_attribute;
use crate::html::text_control::INPUT_CHECKED;
use crate::html::text_control::INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR;
use crate::html::text_control::INPUT_DIRTY_CHECKEDNESS;
use crate::html::text_control::INPUT_INDETERMINATE;
use crate::html::text_control::INPUT_INDETERMINATE_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR;
use crate::html::text_control::TEXT_CONTROL_TEXT_NODE_OFFSET;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Where the RadioButtonGroupMembership of an input element starts: as the first member of HTMLInputElement, right
/// after its FormAssociatedTextControlElement base, which ends with the pointer to the text node.
const INPUT_RADIO_BUTTON_GROUP_MEMBERSHIP_OFFSET: usize = TEXT_CONTROL_TEXT_NODE_OFFSET + size_of::<usize>();

/// The radio button group an input element is registered with, which C++ visits.
#[repr(C)]
pub struct RadioButtonGroupMembership {
    /// The form, document or shadow root with whose radio button groups the element is registered, or null.
    pub scope: NodeMember,
    /// The element in the radio button group of the element whose checkedness was true when the legacy-pre-activation
    /// behavior of the element ran, until its legacy-canceled-activation behavior runs or would have run.
    /// https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-pre-activation-behavior
    pub legacy_pre_activation_behavior_checked_element_in_group: NodeMember,
    /// The name of the group the element is registered with, or the empty string.
    pub name: FlyStringField,
}

/// A radio button group of a scope.
struct RadioButtonGroup {
    /// The name of the group, which keeps the raw identity that the scope finds the group by alive.
    #[expect(dead_code, reason = "the field keeps the name alive")]
    name: ak::Utf16FlyString,
    /// The members of the group, which the scope keeps alive and pins.
    members: HashSet<NodePointer>,
    /// The member of the group whose checkedness is true, if any.
    checked_button: Option<NodePointer>,
    /// How many members of the group have a required attribute.
    required_count: usize,
    /// Whether the members of the group are suffering from being missing.
    suffering_from_being_missing: bool,
}

/// The radio button groups of a scope, by the raw identity of their name.
type RadioButtonGroups = RefCell<HashMap<usize, RadioButtonGroup>>;

/// The radio button groups of a form, document or shadow root, from when the first radio button registers with them.
#[derive(Default)]
pub(crate) struct RadioButtonGroupsField(OnceCell<Box<RadioButtonGroups>>);

// SAFETY: Visits the members of the groups by value, which pins them, as the C++ registry did, so that the pointers the
//         groups find them by stay valid. Only the steps here change the groups, never a finalizer or sweep callback.
unsafe impl libgc_api::Trace for RadioButtonGroupsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(groups) = self.0.get() else {
            return;
        };
        for group in groups.borrow().values() {
            for &member in &group.members {
                // SAFETY: The member is live, as the groups keep it alive.
                visitor.visit(unsafe { NodeRef::from_pointer(member) });
            }
        }
    }
}

/// The membership of `input`, an input element.
#[inline(always)]
fn membership<'a>(input: NodeRef) -> &'a RadioButtonGroupMembership {
    assert_eq!(input.class_id(), NodeClassId::HTMLInputElement);
    // SAFETY: HTMLInputElement holds a RadioButtonGroupMembership at INPUT_RADIO_BUTTON_GROUP_MEMBERSHIP_OFFSET, which
    //         HTML/HTMLInputElement.cpp asserts, and it lives for as long as the element does.
    unsafe {
        core::ptr::NonNull::from(input.cell())
            .cast::<u8>()
            .add(INPUT_RADIO_BUTTON_GROUP_MEMBERSHIP_OFFSET)
            .cast::<RadioButtonGroupMembership>()
            .as_ref()
    }
}

/// The scope `input` is registered with, if any.
#[inline(always)]
fn registered_scope(input: NodeRef) -> Option<NodeRef> {
    // SAFETY: The field is in the element, which visits it and so keeps the scope alive.
    unsafe { NodeRef::from_member(&membership(input).scope) }
}

fn groups_of<'a>(scope: NodeRef) -> &'a RadioButtonGroups {
    rare_extras(scope)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.radio_button_groups.0.get())
        .expect("a scope that radio buttons are registered with has radio button groups")
}

fn as_element<'a>(main_thread: &'a MainThread<'_>, input: NodeRef) -> Element<'a> {
    input.read(main_thread).as_element().expect("the node is an element")
}

pub(crate) fn is_checked(input: NodeRef) -> bool {
    text_control_core(&input).has(INPUT_CHECKED)
}

/// The node a group holds.
fn node(pointer: NodePointer) -> NodeRef {
    // SAFETY: The groups keep their members alive.
    unsafe { NodeRef::from_pointer(pointer) }
}

/// Calls `callback` with each input element that is an inclusive descendant of `root`, in tree order, until it returns
/// false, as Node::for_each_in_inclusive_subtree_of_type<HTMLInputElement>() does.
fn for_each_input_in_inclusive_subtree(root: NodeRef, mut callback: impl FnMut(NodeRef) -> bool) {
    let mut node = Some(root);
    while let Some(current) = node {
        if current.class_id() == NodeClassId::HTMLInputElement && !callback(current) {
            return;
        }
        node = current.first_child().or_else(|| {
            let mut ancestor = current;
            while ancestor != root {
                if let Some(sibling) = ancestor.next_sibling() {
                    return Some(sibling);
                }
                ancestor = ancestor.parent()?;
            }
            None
        });
    }
}

/// Appends `input`, an input element, and the other members of its radio button group to `members`, in tree order.
pub(crate) fn push_radio_button_group_members(
    main_thread: &MainThread<'_>,
    input: NodeRef,
    members: &mut RootedNodes<'_>,
) {
    for_each_input_in_inclusive_subtree(input.root(), |element| {
        if element == input || is_in_same_radio_button_group(main_thread, input, element) {
            members.push(element);
        }
        true
    });
}

/// Appends the members of the radio button group of `input`, an input element, to `members`, in no particular order.
/// The group a radio button is registered with lists them, so only an unregistered one walks its tree for them.
pub(crate) fn push_radio_button_group_members_in_any_order(
    main_thread: &MainThread<'_>,
    input: NodeRef,
    members: &mut RootedNodes<'_>,
) {
    let Some(scope) = registered_scope(input) else {
        return push_radio_button_group_members(main_thread, input, members);
    };
    let groups = groups_of(scope).borrow();
    let group = groups
        .get(&membership(input).name.raw_identity())
        .expect("a registered radio button is in its group");
    for &member in &group.members {
        members.push(node(member));
    }
}

/// Whether `a` and `b`, input elements, are in the same radio button group.
/// https://html.spec.whatwg.org/multipage/input.html#radio-button-group
pub(crate) fn is_in_same_radio_button_group(main_thread: &MainThread<'_>, a: NodeRef, b: NodeRef) -> bool {
    // The radio button group that contains an input element a also contains all the other input elements b that
    // fulfill all of the following conditions:
    // - Both a and b are in the same tree.
    if a.root() != b.root() {
        return false;
    }
    // - The input element b's type attribute is in the Radio Button state.
    let type_state_of_b = type_state(b);
    if type_state(a) != type_state_of_b || type_state_of_b != INPUT_TYPE_STATE_RADIO_BUTTON {
        return false;
    }
    // - Either a and b have the same form owner, or they both have no form owner.
    if form_owner(a) != form_owner(b) {
        return false;
    }
    // - They both have a name attribute, their name attributes are not empty, and the value of a's name attribute
    //   equals the value of b's name attribute.
    let (Some(name_of_a), Some(name_of_b)) = (name_attribute(main_thread, a), name_attribute(main_thread, b)) else {
        return false;
    };
    !name_of_a.is_empty() && units_equal(name_of_a.units(), name_of_b.units())
}

/// The scope with whose radio button groups `input` is to be registered, if any.
///
/// NB: A radio button group is scoped to the members' common form owner when they have one, and to the root of the
///     tree that contains them otherwise. Radio buttons in a detached subtree that is neither a shadow tree nor the
///     tree containing their form owner have no scope.
fn scope_of(main_thread: &MainThread<'_>, input: NodeRef) -> Option<NodeRef> {
    if type_state(input) != INPUT_TYPE_STATE_RADIO_BUTTON {
        return None;
    }
    if name_attribute(main_thread, input).is_none_or(|name| name.is_empty()) {
        return None;
    }
    let root = input.root();
    if let Some(form) = form_owner(input) {
        return (form.root() == root).then_some(form);
    }
    (root.is_shadow_root() || root.node_type() == NodeType::DOCUMENT_NODE).then_some(root)
}

/// Registers `input` with the radio button group it is in now, after its type, its name, its form owner or its tree
/// changed.
pub(crate) fn update_radio_button_group_registration(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let scope = scope_of(main_thread, input);
    let membership = membership(input);
    let name = scope.and_then(|_| name_attribute(main_thread, input));
    if scope.map(NodeRef::pointer) == membership.scope.get()
        && name.map_or(membership.name.is_empty(), |name| {
            units_equal(name.units(), membership.name.units())
        })
    {
        return;
    }
    let name = name.map_or_else(ak::Utf16FlyString::default, |name| {
        ak::Utf16FlyString::from_utf16_string(&name.to_utf16_string())
    });

    if let Some(old_scope) = registered_scope(input) {
        remove_button(main_thread, old_scope, input);
    }
    membership.scope.set(scope.map(NodeRef::pointer));
    // SAFETY: The field holds a live string, whose code units nothing borrows.
    drop(unsafe { membership.name.replace(name) });
    if let Some(scope) = scope {
        add_button(main_thread, scope, input);
    }

    hooks::invalidate_style_after_validity_change(main_thread, input);
}

fn add_button(main_thread: &mut MainThread<'_>, scope: NodeRef, input: NodeRef) {
    let name = &membership(input).name;
    assert!(!name.is_empty());
    let groups = ensure_rare_extras(main_thread, scope)
        .ensure_rarer()
        .radio_button_groups
        .0
        .get_or_init(Box::default);
    {
        let mut groups = groups.borrow_mut();
        let group = groups.entry(name.raw_identity()).or_insert_with(|| RadioButtonGroup {
            name: name.to_fly_string(),
            members: HashSet::new(),
            checked_button: None,
            required_count: 0,
            suffering_from_being_missing: false,
        });
        assert!(group.members.insert(input.pointer()));
        if has_attribute(as_element(main_thread, input), "required") {
            group.required_count += 1;
        }
    }
    if is_checked(input) {
        set_checked_button(main_thread, groups, name.raw_identity(), input);
    }
    update_group_suffering_from_being_missing(main_thread, groups, name.raw_identity());
}

fn remove_button(main_thread: &mut MainThread<'_>, scope: NodeRef, input: NodeRef) {
    let name = membership(input).name.raw_identity();
    let groups = groups_of(scope);
    {
        let mut groups = groups.borrow_mut();
        let group = groups
            .get_mut(&name)
            .expect("a registered radio button is in its group");
        assert!(group.members.remove(&input.pointer()));
        if has_attribute(as_element(main_thread, input), "required") {
            assert!(group.required_count > 0);
            group.required_count -= 1;
        }
        if group.checked_button == Some(input.pointer()) {
            group.checked_button = None;
        }
        if group.members.is_empty() {
            groups.remove(&name);
            return;
        }
    }
    update_group_suffering_from_being_missing(main_thread, groups, name);
}

fn checked_state_changed(main_thread: &mut MainThread<'_>, scope: NodeRef, input: NodeRef) {
    let name = membership(input).name.raw_identity();
    let groups = groups_of(scope);
    if is_checked(input) {
        set_checked_button(main_thread, groups, name, input);
    } else {
        let mut groups = groups.borrow_mut();
        let group = groups
            .get_mut(&name)
            .expect("a registered radio button is in its group");
        if group.checked_button == Some(input.pointer()) {
            group.checked_button = None;
        }
    }
    update_group_suffering_from_being_missing(main_thread, groups, name);
}

/// Has the group of `input` count its required members anew, after the required attribute of `input` was added or
/// removed.
fn required_state_changed(main_thread: &mut MainThread<'_>, scope: NodeRef, input: NodeRef) {
    let name = membership(input).name.raw_identity();
    let groups = groups_of(scope);
    {
        let mut groups = groups.borrow_mut();
        let group = groups
            .get_mut(&name)
            .expect("a registered radio button is in its group");
        if has_attribute(as_element(main_thread, input), "required") {
            group.required_count += 1;
        } else {
            assert!(group.required_count > 0);
            group.required_count -= 1;
        }
    }
    update_group_suffering_from_being_missing(main_thread, groups, name);
}

fn set_checked_button(main_thread: &mut MainThread<'_>, groups: &RadioButtonGroups, name: usize, input: NodeRef) {
    let old_checked_button = {
        let mut groups = groups.borrow_mut();
        let group = groups
            .get_mut(&name)
            .expect("a registered radio button is in its group");
        let old_checked_button = group.checked_button;
        if old_checked_button == Some(input.pointer()) {
            return;
        }
        group.checked_button = Some(input.pointer());
        old_checked_button
    };

    if let Some(old_checked_button) = old_checked_button {
        set_checkedness(main_thread, node(old_checked_button), false);
    }
}

fn update_group_suffering_from_being_missing(
    main_thread: &mut MainThread<'_>,
    groups: &RadioButtonGroups,
    name: usize,
) {
    {
        let mut groups = groups.borrow_mut();
        let Some(group) = groups.get_mut(&name) else {
            return;
        };
        let suffering_from_being_missing = group.required_count > 0 && group.checked_button.is_none();
        if suffering_from_being_missing == group.suffering_from_being_missing {
            return;
        }
        group.suffering_from_being_missing = suffering_from_being_missing;
    }

    // Every member answers value-missing validity queries with the state of its group, so a change to the group's
    // state changes which validity pseudo-classes match on all of them.
    let groups = groups.borrow();
    for &member in &groups[&name].members {
        hooks::invalidate_style_after_validity_change(main_thread, node(member));
    }
}

/// Sets the checkedness of `input` to `checked`, and its dirty checkedness flag to true.
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-checked-dirty-flag
pub(crate) fn set_checkedness(main_thread: &mut MainThread<'_>, input: NodeRef, checked: bool) {
    // The dirty checkedness flag must be initially set to false when the element is created, and must be set to true
    // whenever the user interacts with the control in a way that changes the checkedness.
    let core = text_control_core(&input);
    core.set(INPUT_DIRTY_CHECKEDNESS, true);
    if core.has(INPUT_CHECKED) == checked {
        return;
    }
    core.set(INPUT_CHECKED, checked);
    hooks::input_step(main_thread, input, InputStep::CheckednessChanged, checked);

    // https://html.spec.whatwg.org/multipage/input.html#radio-button-state-(type=radio)
    // When any of the following phenomena occur, if the element's checkedness state is true after the occurrence, the
    // checkedness state of all the other elements in the same radio button group must be set to false:
    // - The element's checkedness state is set to true (for whatever reason).
    // NB: The groups uncheck the other members of the group and republish their validity. The tree walks below are a
    //     fallback for radio buttons that have no scope.
    if let Some(scope) = registered_scope(input) {
        checked_state_changed(main_thread, scope, input);
        return;
    }
    if type_state(input) != INPUT_TYPE_STATE_RADIO_BUTTON
        || name_attribute(main_thread, input).is_none_or(|name| name.is_empty())
    {
        return;
    }
    let root = input.root();
    for_each_input_in_inclusive_subtree(root, |element| {
        if element != input && is_in_same_radio_button_group(main_thread, input, element) {
            hooks::invalidate_style_after_validity_change(main_thread, element);
        }
        true
    });
    if checked {
        for_each_input_in_inclusive_subtree(root, |element| {
            if is_checked(element) && element != input && is_in_same_radio_button_group(main_thread, input, element) {
                set_checkedness(main_thread, element, false);
            }
            true
        });
    }
}

/// The element in the radio button group of `input` whose checkedness is true, if any, as the legacy-pre-activation
/// behavior of input elements gets a reference to it.
pub(crate) fn checked_element_in_group(main_thread: &MainThread<'_>, input: NodeRef) -> Option<NodeRef> {
    if let Some(scope) = registered_scope(input) {
        let groups = groups_of(scope).borrow();
        let group = groups
            .get(&membership(input).name.raw_identity())
            .expect("a registered radio button is in its group");
        return group.checked_button.map(node);
    }
    let mut checked_element = None;
    for_each_input_in_inclusive_subtree(input.root(), |element| {
        if is_checked(element) && is_in_same_radio_button_group(main_thread, input, element) {
            checked_element = Some(element);
            return false;
        }
        true
    });
    checked_element
}

/// Whether the radio button group of `input`, an input element in the Radio Button state, is suffering from being
/// missing.
/// https://html.spec.whatwg.org/multipage/input.html#radio-button-state-(type%3Dradio)%3Asuffering-from-being-missing
pub(crate) fn suffering_from_being_missing(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    // If an element in the radio button group is required, and all of the input elements in the radio button group
    // have a checkedness that is false, then the element is suffering from being missing.
    if let Some(scope) = registered_scope(input) {
        let groups = groups_of(scope).borrow();
        return groups
            .get(&membership(input).name.raw_identity())
            .expect("a registered radio button is in its group")
            .suffering_from_being_missing;
    }
    let mut has_checkedness_false_for_all_elements_in_group = true;
    let mut has_required_element_in_group = false;
    for_each_input_in_inclusive_subtree(input.root(), |element| {
        if is_in_same_radio_button_group(main_thread, input, element) {
            if is_checked(element) {
                has_checkedness_false_for_all_elements_in_group = false;
            }
            if has_attribute(as_element(main_thread, element), "required") {
                has_required_element_in_group = true;
            }
        }
        true
    });
    has_checkedness_false_for_all_elements_in_group && has_required_element_in_group
}

/// The steps of the Radio Button state for when a type change is signalled for `input`.
/// https://html.spec.whatwg.org/multipage/input.html#radio-button-state-(type=radio):signal-a-type-change
fn signal_a_type_change(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // When any of the following phenomena occur, if the element's checkedness state is true after the occurrence, the
    // checkedness state of all the other elements in the same radio button group must be set to false:
    // ...
    // - A type change is signalled for the element.
    // NB: Registering the element with its new radio button group has already unchecked the other members of the
    //     group. The tree walk below is a fallback for radio buttons that have no scope.
    if registered_scope(input).is_some() {
        return;
    }
    if type_state(input) == INPUT_TYPE_STATE_RADIO_BUTTON && is_checked(input) {
        for_each_input_in_inclusive_subtree(input.root(), |element| {
            if is_checked(element) && element != input && is_in_same_radio_button_group(main_thread, input, element) {
                set_checkedness(main_thread, element, false);
            }
            true
        });
    }
}

/// Sets the indeterminateness of `input`, an input element, to `indeterminate`.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
pub(crate) fn set_indeterminateness(main_thread: &mut MainThread<'_>, input: NodeRef, indeterminate: bool) {
    let core = text_control_core(&input);
    if core.has(INPUT_INDETERMINATE) == indeterminate {
        return;
    }
    core.set(INPUT_INDETERMINATE, indeterminate);
    hooks::input_step(main_thread, input, InputStep::IndeterminatenessChanged, indeterminate);
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-pre-activation-behavior
fn legacy_pre_activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let core = text_control_core(&input);
    core.set(
        INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR,
        core.has(INPUT_CHECKED),
    );
    core.set(
        INPUT_INDETERMINATE_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR,
        core.has(INPUT_INDETERMINATE),
    );

    // 1. If this element's type attribute is in the Checkbox state, then set this element's checkedness to its
    //    opposite value (i.e. true if it is false, false if it is true) and set this element's indeterminateness to
    //    false.
    if type_state(input) == INPUT_TYPE_STATE_CHECKBOX {
        set_checkedness(main_thread, input, !is_checked(input));
        set_indeterminateness(main_thread, input, false);
    }

    // 2. If this element's type attribute is in the Radio Button state, then get a reference to the element in this
    //    element's radio button group that has its checkedness set to true, if any, and then set this element's
    //    checkedness to true.
    if type_state(input) == INPUT_TYPE_STATE_RADIO_BUTTON {
        // NB: A registered button takes the checked button of its group, even when there is none, and an unregistered
        //     one keeps the element from before where it finds none, as C++ did.
        let element = checked_element_in_group(main_thread, input);
        if element.is_some() || registered_scope(input).is_some() {
            membership(input)
                .legacy_pre_activation_behavior_checked_element_in_group
                .set(element.map(NodeRef::pointer));
        }
        set_checkedness(main_thread, input, true);
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-canceled-activation-behavior
fn legacy_canceled_activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // 1. If the element's type attribute is in the Checkbox state, then set the element's checkedness and the
    //    element's indeterminateness back to the values they had before the legacy-pre-activation behavior was run.
    if type_state(input) == INPUT_TYPE_STATE_CHECKBOX {
        let core = text_control_core(&input);
        let checked = core.has(INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR);
        let indeterminate = core.has(INPUT_INDETERMINATE_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR);
        set_checkedness(main_thread, input, checked);
        set_indeterminateness(main_thread, input, indeterminate);
    }

    // 2. If this element's type attribute is in the Radio Button state, then if the element to which a reference was
    //    obtained in the legacy-pre-activation behavior, if any, is still in what is now this element' s radio button
    //    group, if it still has one, and if so, set that element 's checkedness to true; or else, if there was no such
    //    element, or that element is no longer in this element' s radio button group, or if this element no longer has
    //    a radio button group, set this element's checkedness to false.
    if type_state(input) == INPUT_TYPE_STATE_RADIO_BUTTON {
        let mut did_reselect_previous_element = false;
        let field = &membership(input).legacy_pre_activation_behavior_checked_element_in_group;
        // SAFETY: The field is in the element, which visits it and so keeps the element in it alive.
        if let Some(element_in_group) = unsafe { NodeRef::from_member(field) } {
            if is_in_same_radio_button_group(main_thread, input, element_in_group) {
                set_checkedness(main_thread, element_in_group, true);
                did_reselect_previous_element = true;
            }

            field.set(None);
        }

        if !did_reselect_previous_element {
            set_checkedness(main_thread, input, false);
        }
    }
}

unsafe fn input_entry(input: &NodeCell) -> (MainThread<'static>, NodeRef) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    (main_thread, input)
}

/// Sets the checkedness of `input`, an input element, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_set_checkedness(input: &NodeCell, checked: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    set_checkedness(&mut main_thread, input, checked);
}

/// Registers `input`, an input element, with the radio button group it is in now, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_update_radio_button_group_registration(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    update_radio_button_group_registration(&mut main_thread, input);
}

/// Has the radio button group `input`, an input element that is registered with one, count its required members anew,
/// after the required attribute of `input` was added or removed, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_radio_button_required_state_changed(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    let scope = registered_scope(input).expect("the radio button is registered with a group");
    required_state_changed(&mut main_thread, scope, input);
}

/// Sets the indeterminateness of `input`, an input element, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_set_indeterminateness(input: &NodeCell, indeterminate: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    set_indeterminateness(&mut main_thread, input, indeterminate);
}

/// Runs the legacy-pre-activation behavior of `input`, an input element, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_legacy_pre_activation_behavior(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    legacy_pre_activation_behavior(&mut main_thread, input);
}

/// Runs the legacy-canceled-activation behavior of `input`, an input element, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_legacy_canceled_activation_behavior(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    legacy_canceled_activation_behavior(&mut main_thread, input);
}

/// Forgets the element that the legacy-pre-activation behavior of `input`, an input element, got a reference to, as
/// its legacy-canceled-activation behavior was not run, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_legacy_canceled_activation_behavior_was_not_run(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, input) = unsafe { input_entry(input) };
    forget_legacy_pre_activation_state(input);
}

/// Forgets what the legacy-pre-activation behavior of `input`, an input element, saved.
pub(crate) fn forget_legacy_pre_activation_state(input: NodeRef) {
    membership(input)
        .legacy_pre_activation_behavior_checked_element_in_group
        .set(None);
}

/// Runs the steps of the Radio Button state for when a type change is signalled for `input`, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_signal_a_type_change(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { input_entry(input) };
    signal_a_type_change(&mut main_thread, input);
}
