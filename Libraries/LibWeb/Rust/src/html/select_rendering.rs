/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rendering of the select element: the internal shadow tree of its drop-down box or its list box, the drop-down
//! box that the page shows, and the keys and the pointer presses that choose its options.
//! https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
//!
//! A drop-down box shows the label of its selected option in a button, next to a chevron icon, over a label sizer that
//! holds the label of every option, which gives the select enough inline size for its widest option. A list box shows
//! its options in place, through a slot that is assigned its option, optgroup and hr children manually, and gives
//! each option a shadow tree of its own that shows its label.

use crate::dom::dispatch::{CHANGE, EVENT_INIT_BUBBLES, EVENT_INIT_COMPOSED, INPUT, fire_an_event};
use ak::Utf16StringUnits;
use std::collections::HashMap;

use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::event::EventRef;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::hooks::SelectPickerItem;
use crate::dom::hooks::SelectPickerItemKind;
use crate::dom::hooks::SelectStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_interface::replace_all_data;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::remove::remove;
use crate::dom::remove::remove_all_children;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::slots;
use crate::dom::strings::BorrowedString;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::html_element::set_attribute_value;
use crate::html::option;
use crate::html::presentational_hints::has_attribute;
use crate::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, scroll_element_into_view};
use crate::html::select;
use crate::html::select::NO_LIST_BOX_INDEX;
use crate::html::select::SELECT_CHEVRON_ICON_HIDDEN;
use crate::html::select::SELECT_IS_OPEN;
use crate::html::select::SELECT_LIST_BOX_UPDATE_QUEUED;
use crate::html::select::SELECT_PICKER_UPDATE_QUEUED;
use crate::html::select::SELECT_USER_VALIDITY;
use crate::html::select::select_core;
use crate::stage::MainThread;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use libwebcommon_rust::infra::strings::strip_and_collapse_ascii_whitespace;

crate::stage::main_thread_ffi_entries!(without_host);

/// The block size of a row of a list box, in em.
const LIST_BOX_ROW_HEIGHT_IN_EM: f64 = 1.2;

/// The element that `member`, a member of the payload of a select element, names, if any.
fn element_of(member: &NodeMember) -> Option<NodeRef> {
    // SAFETY: A select element keeps the elements of its shadow tree alive, as it traces its payload.
    unsafe { NodeRef::from_member(member) }
}

fn set_member(member: &NodeMember, node: Option<NodeRef>) {
    member.set(node.map(NodeRef::pointer));
}

fn has_attribute_named(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    element
        .read(main_thread)
        .as_element()
        .is_some_and(|element| has_attribute(element, name))
}

fn is_mutable(main_thread: &mut MainThread<'_>, select: NodeRef) -> bool {
    // https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element:concept-fe-mutable
    // A select element that is not disabled is mutable.
    !is_disabled_form_control(main_thread, select)
}

/// Appends `child`, a node no tree holds, to `parent`, a node of an internal shadow tree.
pub(crate) fn append(main_thread: &mut MainThread<'_>, parent: NodeRef, child: NodeRef) {
    let validity = pre_insert(main_thread, child, parent, None, &[child]);
    debug_assert!(validity == PreInsertValidity::Valid, "the shadow tree takes the node");
}

/// A new element of the node document of `select`, which creating names `name`.
fn create_element(main_thread: &mut MainThread<'_>, select: NodeRef, name: CreatedElementName) -> NodeRef {
    element_factory::create_html_element(main_thread, select.document(), name)
}

/// A new div element whose style attribute is `style`, appended to `parent`.
/// The inline space a drop-down box reserves for its chevron icon beside its label, in CSS pixels.
pub(crate) const CHEVRON_ICON_INLINE_SPACE: i32 = 20;

fn append_div(main_thread: &mut MainThread<'_>, select: NodeRef, parent: NodeRef, style: &str) -> NodeRef {
    let div = create_element(main_thread, select, CreatedElementName::Div);
    set_attribute_value(
        main_thread,
        div,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(style),
    );
    append(main_thread, parent, div);
    div
}

/// The label of `option`, stripped and with its ASCII whitespace collapsed, as the rows and the items of the
/// drop-down box show it.
fn collapsed_label(main_thread: &MainThread<'_>, option: NodeRef) -> ak::Utf16String {
    let label = option::display_label(main_thread, option);
    // OPTIMIZATION: A label without ASCII whitespace has nothing to strip or collapse, and the units of the others are
    //               collapsed as they are stored.
    match label.as_units() {
        Utf16StringUnits::Ascii(units) if units.iter().any(|&unit| is_ascii_whitespace(unit)) => {
            ak::Utf16String::from_ascii(&strip_and_collapse_ascii_whitespace(units))
        }
        Utf16StringUnits::Latin1(units) if units.iter().any(|&unit| is_ascii_whitespace(unit)) => {
            ak::Utf16String::from_latin1(&strip_and_collapse_ascii_whitespace(units))
        }
        Utf16StringUnits::Utf16(units) if units.iter().any(|&unit| is_ascii_whitespace(unit)) => {
            ak::Utf16String::from_utf16(&strip_and_collapse_ascii_whitespace(units))
        }
        _ => label,
    }
}

/// The insertion steps of select elements.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, select: NodeRef) {
    create_shadow_tree_if_needed(main_thread, select);
}

fn create_shadow_tree_if_needed(main_thread: &mut MainThread<'_>, select: NodeRef) {
    if select.shadow_root().is_some() {
        return;
    }

    // NB: The slot of a list box is assigned manually. A drop-down box has no slot.
    hooks::create_user_agent_shadow_root(main_thread, select, true);
    populate_shadow_tree(main_thread, select);
}

fn populate_shadow_tree(main_thread: &mut MainThread<'_>, select: NodeRef) {
    let shadow_root = select
        .shadow_root()
        .expect("a select element populates the shadow tree it has");
    debug_assert!(shadow_root.first_child().is_none());

    if select::renders_as_list_box(main_thread, select) {
        create_list_box_shadow_tree(main_thread, select, shadow_root);
        return;
    }

    let core = select_core(&select);
    let border = append_div(
        main_thread,
        select,
        shadow_root,
        "display: flex; align-items: center; height: 100%; position: relative;",
    );

    let inner_text = append_div(
        main_thread,
        select,
        border,
        &format!(
            "flex: 1; min-width: 0; overflow: clip; text-overflow: inherit; margin-inline-end: \
             {CHEVRON_ICON_INLINE_SPACE}px;"
        ),
    );
    set_member(&core.inner_text_element, Some(inner_text));

    let selected_label = append_div(
        main_thread,
        select,
        inner_text,
        "overflow: clip; text-overflow: inherit;",
    );
    set_member(&core.selected_label_element, Some(selected_label));

    // NB: The label sizer holds the label of every option in its own block row, without taking up any block size or
    //     being painted. It gives the select enough inline size for its widest option, so choosing another option
    //     does not resize it. It floats so that its rows never give the select a baseline, even when no option is
    //     selected.
    let label_sizer = append_div(
        main_thread,
        select,
        inner_text,
        "float: inline-start; block-size: 0; overflow: clip; visibility: hidden;",
    );
    set_member(&core.label_sizer_element, Some(label_sizer));
    // NB: Updating the text of a label sizer row allocates, which can move the options, so the list is rooted.
    with_rooted_nodes(main_thread, |main_thread, options| {
        for option in select::list_of_options(select) {
            options.push(option);
        }
        for index in 0..options.len() {
            update_option_label_sizer_text(main_thread, options.get(index));
        }
    });

    // NB: The chevron icon is positioned out of flow so that the label is the wrapper's only flex item, keeping the
    //     baseline of the select derived from the label text. The label's margin-inline-end reserves its space.
    let chevron_icon = create_element(main_thread, select, CreatedElementName::Div);
    set_attribute_value(
        main_thread,
        chevron_icon,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(
            "display: block; position: absolute; inset-inline-end: 0; top: calc(50% - 8px); width: 16px; height: 16px;",
        ),
    );
    set_member(&core.chevron_icon_element, Some(chevron_icon));

    let chevron_svg = create_element(main_thread, select, CreatedElementName::Svg);
    set_attribute_value(
        main_thread,
        chevron_svg,
        ak::fly_string_raw!("xmlns"),
        ak::Utf16String::from_utf8("http://www.w3.org/2000/svg"),
    );
    set_attribute_value(
        main_thread,
        chevron_svg,
        ak::fly_string_raw!("viewBox"),
        ak::Utf16String::from_utf8("0 0 24 24"),
    );
    append(main_thread, chevron_icon, chevron_svg);

    let chevron_path = create_element(main_thread, select, CreatedElementName::SvgPath);
    set_attribute_value(
        main_thread,
        chevron_path,
        ak::fly_string_raw!("fill"),
        ak::Utf16String::from_utf8("currentcolor"),
    );
    set_attribute_value(
        main_thread,
        chevron_path,
        ak::fly_string_raw!("d"),
        ak::Utf16String::from_utf8("M7.41,8.58L12,13.17L16.59,8.58L18,10L12,16L6,10L7.41,8.58Z"),
    );
    append(main_thread, chevron_svg, chevron_path);

    append(main_thread, border, chevron_icon);

    clone_selected_option_into_select_button(main_thread, select);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#clone-selected-option-into-select-button
pub(crate) fn clone_selected_option_into_select_button(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // To clone selected option into select button, given a select element select:

    let Some(selected_label) = element_of(&select_core(&select).selected_label_element) else {
        return;
    };

    // 1. Let option be the first element of select's option list whose selectedness is set to true, if such an element
    //    exists; otherwise null.
    let option = select::first_selected_option(select);

    // 2. Let text be the empty string.
    // 3. If option is not null, then set text to option's label.
    let mut text = option.map_or_else(ak::Utf16String::default, |option| {
        option::display_label(main_thread, option)
    });

    // 4. Set select's select fallback button text to text.
    // NB: An empty label still takes up a line, as other engines show it, so the select keeps its block size and
    //     baseline. A zero width space gives it that line.
    if text.is_empty() {
        text = ak::Utf16String::from_utf16(&[0x200B]);
    }
    let text_string = BorrowedString::of(&text);
    with_rooted_nodes(main_thread, |main_thread, list| {
        string_replace_all(main_thread, selected_label, text_string, list);
    });
}

/// Has the button of `select` show its chevron icon, or hide it where the appearance of `select` is now none.
fn appearance_changed(main_thread: &mut MainThread<'_>, select: NodeRef, appearance_is_none: bool) {
    let core = select_core(&select);
    let (Some(chevron_icon), Some(inner_text)) = (
        element_of(&core.chevron_icon_element),
        element_of(&core.inner_text_element),
    ) else {
        return;
    };

    // NB: This runs while the style engine's records are applied, and rewriting the shadow tree's declarations then
    //     makes the records of its elements stale. So they are only written when appearance flips.
    if appearance_is_none == select::has_flag(select, SELECT_CHEVRON_ICON_HIDDEN) {
        return;
    }
    select::set_flag(select, SELECT_CHEVRON_ICON_HIDDEN, appearance_is_none);
    let (display, margin) = if appearance_is_none {
        ("none", "0".to_owned())
    } else {
        ("block", format!("{CHEVRON_ICON_INLINE_SPACE}px"))
    };
    set_attribute_value(
        main_thread,
        chevron_icon,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(&format!(
            "display: {display}; position: absolute; inset-inline-end: 0; top: calc(50% - 8px); width: 16px; \
             height: 16px;"
        )),
    );
    set_attribute_value(
        main_thread,
        inner_text,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(&format!(
            "flex: 1; min-width: 0; overflow: clip; text-overflow: inherit; margin-inline-end: {margin};"
        )),
    );
}

/// Has the shadow tree of `select` show the list box or the drop-down box that it now renders as, or, where its size
/// attribute changed, the number of rows its list box now shows.
pub(crate) fn size_or_multiple_attribute_changed(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    size_changed: bool,
) {
    let Some(shadow_root) = select.shadow_root() else {
        return;
    };
    let core = select_core(&select);
    let list_box = element_of(&core.list_box_element);
    if select::renders_as_list_box(main_thread, select) == list_box.is_some() {
        if size_changed && list_box.is_some() {
            update_list_box(main_thread, select);
        }
        return;
    }

    // The removed slot and the options manually assigned to it would otherwise keep each other alive.
    if let Some(slot) = element_of(&core.list_box_slot) {
        slots::assign(main_thread, slot, &[]);
    }
    // NB: Layout reads whether the select renders as a drop-down box from its construction facts.
    crate::css::style::element_facts::record_element_facts(
        main_thread,
        select,
        crate::css::style::element_facts::ELEMENT_FACTS_CONSTRUCTION,
    );
    hooks::select_step(main_thread, select, SelectStep::RebuildBox, None);
    remove_all_children(main_thread, shadow_root, false);
    for member in [
        &core.inner_text_element,
        &core.selected_label_element,
        &core.label_sizer_element,
        &core.chevron_icon_element,
        &core.list_box_element,
        &core.list_box_slot,
    ] {
        set_member(member, None);
    }
    select::set_flag(select, SELECT_CHEVRON_ICON_HIDDEN, false);
    // NB: Removing the shadow root of an option allocates, which can move the options, so the list is rooted.
    with_rooted_nodes(main_thread, |main_thread, options| {
        for option in select::list_of_options(select) {
            options.push(option);
        }
        for index in 0..options.len() {
            let option = options.get(index);
            if option.shadow_root().is_some() {
                hooks::select_step(main_thread, select, SelectStep::RemoveShadowRootOfOption, Some(option));
            }
            option::option_core(&option).label_sizer_text.set(None);
        }
    });
    core.list_box_options.clear();
    core.list_box_anchor_index.set(NO_LIST_BOX_INDEX);
    core.list_box_focus_index.set(NO_LIST_BOX_INDEX);
    populate_shadow_tree(main_thread, select);
}

/// Has the rendering of the select elements of `option` show its label, which may have changed.
pub(crate) fn update_option_selection_label(main_thread: &mut MainThread<'_>, option: NodeRef) {
    if let Some(select) = option::cached_nearest_ancestor_select(option) {
        options_did_change(main_thread, select);
    }
    if option::selectedness(option)
        && let Some(select) = option::first_ancestor_of_class(option, NodeClassId::HTMLSelectElement)
    {
        clone_selected_option_into_select_button(main_thread, select);
    }
    update_option_label_sizer_text(main_thread, option);
}

/// Moves the rows of `option` in the rendering of its old select element to that of its new cached nearest ancestor
/// select element.
pub(crate) fn option_select_changed(main_thread: &mut MainThread<'_>, option: NodeRef) {
    let new_select = option::cached_nearest_ancestor_select(option);
    if option.shadow_root().is_some()
        && !new_select.is_some_and(|select| select::renders_as_list_box(main_thread, select))
    {
        let select = new_select.unwrap_or(option);
        hooks::select_step(main_thread, select, SelectStep::RemoveShadowRootOfOption, Some(option));
    }
    update_option_label_sizer_text(main_thread, option);
}

/// Has the row of `option` in the list box of its select element show its label.
fn update_option_list_box_label(main_thread: &mut MainThread<'_>, option: NodeRef) {
    let text = collapsed_label(main_thread, option);
    if let Some(root) = option.shadow_root() {
        let label_text = root.first_child().expect("the shadow tree of a row holds its label");
        if label_text.read(main_thread).data().to_utf16_string() != text {
            replace_all_data(main_thread, label_text, BorrowedString::of(&text));
        }
        return;
    }

    let root = hooks::create_user_agent_shadow_root(main_thread, option, false);
    let label_text = create_text(main_thread, option, text);
    append(main_thread, root, label_text);
}

/// Has the label sizer of the select element of `option` hold a row with its label, where it has a label and its
/// select element has a label sizer, and no row otherwise.
fn update_option_label_sizer_text(main_thread: &mut MainThread<'_>, option: NodeRef) {
    let label_sizer = option::cached_nearest_ancestor_select(option)
        .and_then(|select| element_of(&select_core(&select).label_sizer_element));

    let label_sizer_text_member = &option::option_core(&option).label_sizer_text;
    let mut label_sizer_text = element_of(label_sizer_text_member);
    if let Some(text) = label_sizer_text {
        let row = text.parent();
        if label_sizer.is_none() || row.is_none_or(|row| row.parent() != label_sizer) {
            if let Some(row) = row {
                remove(main_thread, row, false);
            }
            label_sizer_text_member.set(None);
            label_sizer_text = None;
        }
    }
    let Some(label_sizer) = label_sizer else {
        return;
    };

    let text = option::display_label(main_thread, option);
    if text.is_empty() {
        if let Some(label_sizer_text) = label_sizer_text {
            if let Some(row) = label_sizer_text.parent() {
                remove(main_thread, row, false);
            }
            label_sizer_text_member.set(None);
        }
        return;
    }

    // NB: Nonempty labels have a block row, with the same inherited white-space as the selected label.
    if let Some(label_sizer_text) = label_sizer_text {
        if label_sizer_text.read(main_thread).data().to_utf16_string() != text {
            let text_string = BorrowedString::of(&text);
            replace_all_data(main_thread, label_sizer_text, text_string);
        }
        return;
    }
    let row = element_factory::create_html_element(main_thread, option.document(), CreatedElementName::Div);
    let new_text = create_text(main_thread, option, text);
    label_sizer_text_member.set(Some(new_text.pointer()));
    append(main_thread, row, new_text);
    append(main_thread, label_sizer, row);
}

fn create_list_box_shadow_tree(main_thread: &mut MainThread<'_>, select: NodeRef, shadow_root: NodeRef) {
    let core = select_core(&select);
    let list_box = create_element(main_thread, select, CreatedElementName::Div);
    append(main_thread, shadow_root, list_box);
    set_member(&core.list_box_element, Some(list_box));
    let slot = create_element(main_thread, select, CreatedElementName::Slot);
    append(main_thread, list_box, slot);
    set_member(&core.list_box_slot, Some(slot));

    hooks::select_step(
        main_thread,
        select,
        SelectStep::ListenForListBoxMousedown,
        Some(list_box),
    );

    update_list_box(main_thread, select);
}

/// Has the open drop-down box of `select` show its options again, and its list box build its rows again, before the
/// next task, where it has either.
pub(crate) fn options_did_change(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // An open picker shows the options as they are once the changes made before the next task are done.
    if select::has_flag(select, SELECT_IS_OPEN)
        && !select::renders_as_list_box(main_thread, select)
        && !select::has_flag(select, SELECT_PICKER_UPDATE_QUEUED)
    {
        select::set_flag(select, SELECT_PICKER_UPDATE_QUEUED, true);
        hooks::select_step(main_thread, select, SelectStep::QueuePickerUpdate, None);
    }

    // NB: The rows are built again once for any number of changes made to the options before the next task, so that
    //     inserting the options of a long list one by one does not build its rows over and over.
    if element_of(&select_core(&select).list_box_element).is_none()
        || select::has_flag(select, SELECT_LIST_BOX_UPDATE_QUEUED)
    {
        return;
    }
    select::set_flag(select, SELECT_LIST_BOX_UPDATE_QUEUED, true);
    hooks::select_step(main_thread, select, SelectStep::QueueListBoxUpdate, None);
}

fn index_of(index: u32) -> Option<usize> {
    (index != NO_LIST_BOX_INDEX).then_some(index as usize)
}

fn list_box_index(index: Option<usize>) -> u32 {
    index
        .and_then(|index| u32::try_from(index).ok())
        .unwrap_or(NO_LIST_BOX_INDEX)
}

/// Builds the rows of the list box of `select` again.
fn update_list_box(main_thread: &mut MainThread<'_>, select: NodeRef) {
    let core = select_core(&select);
    let list_box = element_of(&core.list_box_element).expect("the select element has a list box");

    let rows = select::display_size(main_thread, select).max(1);
    set_attribute_value(
        main_thread,
        list_box,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(&format!(
            "block-size: {}em; overflow-x: hidden; overflow-y: auto;",
            f64::from(rows) * LIST_BOX_ROW_HEIGHT_IN_EM
        )),
    );

    // NB: The rows are built again whenever the options change, so the anchor and focus of a range selection are kept
    //     on the options they were on, as long as those still have a row.
    let option_at = |index: u32| {
        index_of(index)
            .filter(|&index| index < core.list_box_options.len())
            .map(|index| core.list_box_options.get(index))
    };
    let anchor_option = option_at(core.list_box_anchor_index.get());
    let focus_option = option_at(core.list_box_focus_index.get());

    core.list_box_options.clear();
    core.list_box_anchor_index.set(NO_LIST_BOX_INDEX);
    core.list_box_focus_index.set(NO_LIST_BOX_INDEX);
    with_rooted_nodes(main_thread, |main_thread, assigned| {
        // NB: The list keeps the anchor and the focus alive while the rows are built.
        for option in [anchor_option, focus_option].into_iter().flatten() {
            assigned.push(option);
        }
        let kept = assigned.len();
        for child in select.children() {
            match child.class_id() {
                NodeClassId::HTMLOptionElement => {
                    assigned.push(child);
                    core.list_box_options.push(child);
                }
                NodeClassId::HTMLHRElement => assigned.push(child),
                NodeClassId::HTMLOptGroupElement => {
                    assigned.push(child);
                    let mut node = child.first_child();
                    while let Some(current) = node {
                        if current.class_id() == NodeClassId::HTMLOptionElement {
                            if option::cached_nearest_ancestor_select(current) == Some(select) {
                                core.list_box_options.push(current);
                            }
                            node = option::next_in_subtree_skipping_children(current, child);
                        } else {
                            node = current.next_in_subtree(child);
                        }
                    }
                }
                _ => {}
            }
        }
        for index in 0..core.list_box_options.len() {
            update_option_list_box_label(main_thread, core.list_box_options.get(index));
        }
        let slot = element_of(&core.list_box_slot).expect("a list box holds its slot");
        slots::assign(main_thread, slot, &assigned.as_slice()[kept..]);
    });

    let position_of = |option: Option<NodeRef>| option.and_then(|option| core.list_box_options.position(option));
    core.list_box_anchor_index
        .set(list_box_index(position_of(anchor_option)));
    core.list_box_focus_index.set(list_box_index(position_of(focus_option)));
}

/// Whether getClientRects() answers any rect for `element`.
fn has_client_rects(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    !crate::dom::cssom_view::client_rects_of(main_thread, element).is_empty()
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#send-select-update-notifications
fn send_select_update_notifications(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // To send select update notifications for a select element element, queue an element task on the user interaction
    // task source given element to run these steps:
    // https://github.com/whatwg/html/issues/1080
    // INTEROP: Other engines perform these steps synchronously after changing the selection.

    // 1. Set the select element's user validity to true.
    // AD-HOC: Setting the user validity changes which of the :user-valid and :user-invalid pseudo-classes match.
    select::set_flag(select, SELECT_USER_VALIDITY, true);
    hooks::invalidate_style_after_validity_change(main_thread, select);

    // 2. Run update a select's selectedcontent given element.
    crate::html::selected_content::update_a_selects_selectedcontent(main_thread, select);

    // 4. Fire an event named input at element, with the bubbles and composed attributes initialized to true.
    fire_an_event(main_thread, select, INPUT, EVENT_INIT_BUBBLES | EVENT_INIT_COMPOSED);

    // 5. Fire an event named change at element, with the bubbles attribute initialized to true.
    fire_an_event(main_thread, select, CHANGE, EVENT_INIT_BUBBLES);
}

/// Sets whether the drop-down box of `select` is open to `open`.
fn set_is_open(main_thread: &mut MainThread<'_>, select: NodeRef, open: bool) {
    if open == select::has_flag(select, SELECT_IS_OPEN) {
        return;
    }
    hooks::select_step(main_thread, select, SelectStep::ForgetTypeAhead, None);
    select::set_flag(select, SELECT_IS_OPEN, open);
    record_element_state_changed(select, FfiStateFact::Open, open);
}

/// https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
fn show_the_picker_if_applicable(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // To show the picker, if applicable for a select element element:

    // 1. If element's relevant global object does not have transient activation, then return.
    if !hooks::select_step(main_thread, select, SelectStep::HasTransientActivation, None) {
        return;
    }

    // 2. If element is not mutable, then return.
    if !is_mutable(main_thread, select) {
        return;
    }

    // 3. Consume user activation given element's relevant global object.
    hooks::select_step(main_thread, select, SelectStep::ConsumeUserActivation, None);

    // 4. If element does not support a picker, then return.
    // NB: Select elements always support a picker.

    // 5. If element is an input element and element's type attribute is in the File Upload state, then run these steps
    //    in parallel:
    // NB: Not applicable to select elements.

    // 6. Otherwise, the user agent should show the relevant user interface for selecting a value for element, in the
    //    way it normally would when the user interacts with the control.
    //    When showing such a user interface, it must respect the requirements stated in the relevant parts of the
    //    specification for how element behaves given its type attribute state. (For example, various sections describe
    //    restrictions on the resulting value string.)
    //    This step can have side effects, such as closing other pickers that were previously shown by this algorithm.
    //    (If this closes a file selection picker, then per the above that will lead to firing either input and change
    //    events, or a cancel event.)

    // NB: An open picker keeps the IDs of the items it shows, so a choice among them still picks the same option.
    if !select::has_flag(select, SELECT_IS_OPEN) {
        select_core(&select).picker_options.clear();
    }
    // NB: The page refuses the request while another picker or dialog is showing, and then the select stays closed.
    if request_the_picker(main_thread, select) {
        set_is_open(main_thread, select, true);
    } else {
        select_core(&select).picker_options.clear();
    }
}

/// Sends the items of the drop-down box of `select` to the page. Each option item's id is one past the index of its
/// option in the picker options, which keep an option for as long as the picker stays open, so a choice made among
/// items sent before the options changed picks the same option. Answers whether the page took the request.
fn request_the_picker(main_thread: &mut MainThread<'_>, select: NodeRef) -> bool {
    let core = select_core(&select);
    let mut index_of_option: HashMap<NodeRef, usize> = (0..core.picker_options.len())
        .map(|index| (core.picker_options.get(index), index))
        .collect();
    let mut items = Vec::new();
    let mut push_option = |main_thread: &MainThread<'_>, items: &mut Vec<SelectPickerItem>, option: NodeRef| {
        let index = *index_of_option.entry(option).or_insert_with(|| {
            core.picker_options.push(option);
            core.picker_options.len() - 1
        });
        items.push(SelectPickerItem {
            kind: SelectPickerItemKind::Option,
            selected: option::selectedness(option),
            disabled: option::is_disabled(main_thread, option),
            id: u32::try_from(index + 1).unwrap_or(u32::MAX),
            label: collapsed_label(main_thread, option).into_raw(),
            value: option::value(main_thread, option).into_raw(),
        });
    };
    let empty_item = |kind: SelectPickerItemKind, label: ak::Utf16String| SelectPickerItem {
        kind,
        selected: false,
        disabled: false,
        id: 0,
        label: label.into_raw(),
        value: ak::Utf16String::default().into_raw(),
    };
    for child in select.children() {
        let hidden = has_attribute_named(main_thread, child, ak::fly_string_raw!("hidden"));
        match child.class_id() {
            NodeClassId::HTMLOptGroupElement if !hidden => {
                let label = child
                    .read(main_thread)
                    .as_element()
                    .and_then(|element| {
                        crate::html::presentational_hints::attribute(element, ak::fly_string_raw!("label"))
                    })
                    .map(|label| label.to_utf16_string())
                    .unwrap_or_default();
                items.push(empty_item(SelectPickerItemKind::GroupStart, label));
                for grandchild in child.children() {
                    if grandchild.class_id() == NodeClassId::HTMLOptionElement
                        && !has_attribute_named(main_thread, grandchild, ak::fly_string_raw!("hidden"))
                    {
                        push_option(main_thread, &mut items, grandchild);
                    }
                }
                items.push(empty_item(SelectPickerItemKind::GroupEnd, ak::Utf16String::default()));
            }
            NodeClassId::HTMLOptionElement if !hidden => push_option(main_thread, &mut items, child),
            NodeClassId::HTMLHRElement if !hidden => {
                items.push(empty_item(SelectPickerItemKind::Separator, ak::Utf16String::default()));
            }
            _ => {}
        }
    }

    hooks::request_select_dropdown(main_thread, select, &items)
}

/// Closes the drop-down box of `select`, where it's open, without a choice.
fn close_the_picker(main_thread: &mut MainThread<'_>, select: NodeRef) {
    if !select::has_flag(select, SELECT_IS_OPEN) {
        return;
    }
    set_is_open(main_thread, select, false);
    select_core(&select).picker_options.clear();
    hooks::select_step(main_thread, select, SelectStep::ClosePicker, None);
}

/// The removing steps of select elements.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    _: IsSubtreeRoot,
    _: NodeRef,
    _: NodeRef,
) {
    // A select that leaves its document can't take a choice, so its picker closes without one.
    if !select.is_connected() {
        close_the_picker(main_thread, select);
    }
}

/// The DOMException that showPicker() throws, by its name, with its message.
pub struct ShowPickerException {
    pub name: &'static str,
    pub message: &'static str,
}

fn meets_focusable_area_rendering_requirements(main_thread: &mut MainThread<'_>, select: NodeRef) -> bool {
    hooks::select_step(
        main_thread,
        select,
        SelectStep::MeetsFocusableAreaRenderingRequirements,
        None,
    )
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
pub(crate) fn show_picker(main_thread: &mut MainThread<'_>, select: NodeRef) -> Result<(), ShowPickerException> {
    // The showPicker() method steps are:

    // 1. If this is not mutable, then throw an "InvalidStateError" DOMException.
    if !is_mutable(main_thread, select) {
        return Err(ShowPickerException {
            name: "InvalidStateError",
            message: "Element is not mutable",
        });
    }

    // 2. If this's relevant settings object's origin is not same origin with this's relevant settings object's
    //    top-level origin, and this is a select element, then throw a "SecurityError" DOMException.
    if !hooks::select_step(main_thread, select, SelectStep::IsSameOriginWithTopLevelOrigin, None) {
        return Err(ShowPickerException {
            name: "SecurityError",
            message: "Cross origin pickers are not allowed",
        });
    }

    // 3. If this's relevant global object does not have transient activation, then throw a "NotAllowedError"
    //    DOMException.
    if !hooks::select_step(main_thread, select, SelectStep::HasTransientActivation, None) {
        return Err(ShowPickerException {
            name: "NotAllowedError",
            message: "Too long since user activation to show picker",
        });
    }

    // 4. If this is a select element, and this is not being rendered, then throw a "NotSupportedError" DOMException.
    // NB: This treats an element outside a display: none subtree as being rendered, without forcing layout.
    if !meets_focusable_area_rendering_requirements(main_thread, select) {
        return Err(ShowPickerException {
            name: "NotSupportedError",
            message: "Element is not being rendered",
        });
    }

    // 5. Show the picker, if applicable, for this.
    show_the_picker_if_applicable(main_thread, select);
    Ok(())
}

pub(crate) fn handle_dropdown_mousedown(main_thread: &mut MainThread<'_>, select: NodeRef) {
    if !select::renders_as_list_box(main_thread, select)
        && !select::has_flag(select, SELECT_IS_OPEN)
        && meets_focusable_area_rendering_requirements(main_thread, select)
    {
        show_the_picker_if_applicable(main_thread, select);
    }
}

/// The activation behavior of select elements.
pub(crate) fn activation_behavior(main_thread: &mut MainThread<'_>, select: NodeRef, event: EventRef, _: bool) {
    // NB: A list box shows its options in place, and is interacted with there.
    if select::renders_as_list_box(main_thread, select) {
        return;
    }
    if event.is_trusted() && !crate::dom::dispatch::is_mouse_pointer_event(main_thread, event) {
        show_the_picker_if_applicable(main_thread, select);
    }
}

/// Chooses the option of the item whose id is `id` of the drop-down box of `select`, which the page closed, where the
/// user chose one.
fn did_select_item(main_thread: &mut MainThread<'_>, select: NodeRef, id: Option<u32>) {
    set_is_open(main_thread, select, false);

    let core = select_core(&select);
    let chosen_option = id
        .and_then(|id| (id as usize).checked_sub(1))
        .filter(|&index| index < core.picker_options.len())
        .map(|index| core.picker_options.get(index));
    // The items of a closed picker keep no options alive.
    core.picker_options.clear();
    let Some(chosen_option) = chosen_option else {
        return;
    };

    // NB: Setting the selectedness of an option can run script, which can remove later options, so the list is rooted.
    let chosen = with_rooted_nodes(main_thread, |main_thread, options| {
        options.push(chosen_option);
        let mut chose = false;
        for option in select::list_of_options(select) {
            chose |= option == chosen_option;
            options.push(option);
        }
        // The chosen option can have left the select since the picker last showed it.
        if !chose {
            return false;
        }
        for index in 1..options.len() {
            option::set_selected(main_thread, options.get(index), false);
        }
        option::set_selected(main_thread, chosen_option, true);
        true
    });
    if !chosen {
        return;
    }

    clone_selected_option_into_select_button(main_thread, select);
    send_select_update_notifications(main_thread, select);
}

/// Sets the selectedness of `option` to `selected` and its dirtiness to true, without asking for a reset.
fn choose(main_thread: &mut MainThread<'_>, option: NodeRef, selected: bool) {
    option::set_selectedness(main_thread, option, selected);
    option::set_dirtiness(option, true);
}

/// Chooses the option at `index` of the list box of `select`, or, where `extend` says so, the options from the anchor
/// up to it, and sends select update notifications where that changes the selectedness of any option.
fn choose_list_box_row(main_thread: &mut MainThread<'_>, select: NodeRef, index: usize, extend: bool) {
    let core = select_core(&select);
    with_rooted_nodes(main_thread, |main_thread, options| {
        for option in select::list_of_options(select) {
            options.push(option);
        }
        let was_selected: Vec<bool> = options
            .as_slice()
            .iter()
            .map(|&option| option::selectedness(option))
            .collect();

        // NB: Set the selectedness and dirtiness of each option directly, then run the selectedness setting
        //     algorithm once, instead of letting every option ask for a reset.
        for &option in options.as_slice() {
            choose(main_thread, option, false);
        }
        let anchor = index_of(core.list_box_anchor_index.get());
        if extend && let Some(anchor) = anchor {
            for row in anchor.min(index)..=anchor.max(index) {
                let option = core.list_box_options.get(row);
                if !option::is_disabled(main_thread, option) {
                    choose(main_thread, option, true);
                }
            }
        } else {
            choose(main_thread, core.list_box_options.get(index), true);
            core.list_box_anchor_index.set(list_box_index(Some(index)));
        }
        select::update_selectedness(main_thread, select);
        core.list_box_focus_index.set(list_box_index(Some(index)));
        let chosen = core.list_box_options.get(index);
        scroll_element_into_view(
            main_thread,
            chosen,
            ScrollIntoViewAlignment::Nearest,
            ScrollIntoViewAlignment::Nearest,
            ScrollIntoViewMode::Always,
        );

        let changed = options
            .as_slice()
            .iter()
            .zip(was_selected)
            .any(|(&option, was_selected)| option::selectedness(option) != was_selected);
        if changed {
            send_select_update_notifications(main_thread, select);
        }
    });
}

/// Runs the default action of a mousedown event at `target`, a node of the list box of `select`, where it presses an
/// option with the primary `button`.
fn handle_list_box_mousedown(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    target: Option<NodeRef>,
    button: i16,
    modifiers: ListBoxModifiers,
) {
    if button != 0 || !is_mutable(main_thread, select) {
        return;
    }

    let mut node = target;
    while let Some(current) = node {
        if current == select || current.class_id() == NodeClassId::HTMLOptionElement {
            break;
        }
        node = current.parent();
    }
    let core = select_core(&select);
    let Some(option) = node.filter(|&node| node != select) else {
        return;
    };
    if element_of(&core.list_box_element).is_none() {
        return;
    }
    if select::has_flag(select, SELECT_LIST_BOX_UPDATE_QUEUED) {
        update_list_box(main_thread, select);
    }

    let Some(index) = core.list_box_options.position(option) else {
        return;
    };
    if option::is_disabled(main_thread, option) {
        return;
    }

    // NB: Pressing an option chooses it. In a multiple select, a press with Ctrl or Cmd held toggles the option, and a
    //     press with Shift held chooses the options from the last one pressed up to this one.
    let multiple = has_attribute_named(main_thread, select, ak::fly_string_raw!("multiple"));
    let toggle = multiple && (modifiers.ctrl || modifiers.meta);
    if !toggle {
        choose_list_box_row(main_thread, select, index, multiple && modifiers.shift);
        return;
    }

    option::set_selected(main_thread, option, !option::selectedness(option));
    core.list_box_anchor_index.set(list_box_index(Some(index)));
    core.list_box_focus_index.set(list_box_index(Some(index)));
    send_select_update_notifications(main_thread, select);
}

/// The options that a type-ahead search runs over, see type_ahead_label_at().
struct TypeAheadOptions<'a> {
    options: &'a [NodeRef],
    list_box: bool,
}

/// The label of the option at `index` of the TypeAheadOptions at `context`, or the empty string where it cannot be
/// chosen, as the raw word of a string that passes to the caller.
///
/// # Safety
///
/// `context` must point to a live TypeAheadOptions whose options are live and more than `index`, and the call must be
/// made on the main thread.
unsafe extern "C" fn type_ahead_label_at(context: *const core::ffi::c_void, index: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let options = unsafe { &*context.cast::<TypeAheadOptions<'_>>() };
    let option = options.options[index];
    if option::is_disabled(&main_thread, option) || (options.list_box && !has_client_rects(&mut main_thread, option)) {
        return ak::Utf16String::default().into_raw();
    }
    collapsed_label(&main_thread, option).into_raw()
}

/// Runs the type-ahead search of `select` for the typed `code_point`, and chooses the option it finds, if any.
/// Answers whether `select` took the key.
fn type_ahead(main_thread: &mut MainThread<'_>, select: NodeRef, code_point: u32) -> bool {
    if !is_mutable(main_thread, select) || select::has_flag(select, SELECT_IS_OPEN) {
        return false;
    }

    let core = select_core(&select);
    let list_box = select::renders_as_list_box(main_thread, select);
    if list_box && element_of(&core.list_box_element).is_none() {
        return false;
    }
    // A keydown listener can replace the options before its default action runs.
    if list_box && select::has_flag(select, SELECT_LIST_BOX_UPDATE_QUEUED) {
        update_list_box(main_thread, select);
    }
    with_rooted_nodes(main_thread, |main_thread, options| {
        if list_box {
            for index in 0..core.list_box_options.len() {
                options.push(core.list_box_options.get(index));
            }
        } else {
            for option in select::list_of_options(select) {
                options.push(option);
            }
        }
        let mut current = if list_box {
            index_of(core.list_box_focus_index.get())
        } else {
            None
        };
        if current.is_none() {
            current = options
                .as_slice()
                .iter()
                .position(|&option| option::selectedness(option));
        }
        let context = TypeAheadOptions {
            options: options.as_slice(),
            list_box,
        };
        // SAFETY: The context lives for the call, and the list roots its options.
        let found = unsafe {
            hooks::select_type_ahead(
                main_thread,
                select,
                code_point,
                context.options.len(),
                current,
                type_ahead_label_at,
                (&raw const context).cast(),
            )
        };
        let Some(found) = found else {
            return true;
        };
        let option = options.get(found);
        if list_box {
            choose_list_box_row(main_thread, select, found, false);
        } else if !option::selectedness(option) {
            option::set_selected(main_thread, option, true);
            clone_selected_option_into_select_button(main_thread, select);
            send_select_update_notifications(main_thread, select);
        }
        true
    })
}

/// A key that moves through the options of a list box, see handle_key().
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListBoxKey {
    Down,
    Up,
    Home,
    End,
}

/// The modifier keys held as an option of a list box is pressed or a key moves through its options.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ListBoxModifiers {
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

/// Moves through the options of the list box of `select` with `key`, and answers whether `select` took it.
fn handle_list_box_key(main_thread: &mut MainThread<'_>, select: NodeRef, key: ListBoxKey, shift: bool) -> bool {
    let core = select_core(&select);
    if !select::renders_as_list_box(main_thread, select)
        || element_of(&core.list_box_element).is_none()
        || core.list_box_options.is_empty()
        || !is_mutable(main_thread, select)
    {
        return false;
    }

    // NB: The keys move from the option last chosen, or from the first selected option.
    let count = core.list_box_options.len();
    let mut current = index_of(core.list_box_focus_index.get());
    if current.is_none() {
        current = (0..count).find(|&index| option::selectedness(core.list_box_options.get(index)));
    }

    let is_choosable = |main_thread: &mut MainThread<'_>, index: usize| {
        let option = core.list_box_options.get(index);
        !option::is_disabled(main_thread, option) && has_client_rects(main_thread, option)
    };
    let target = match key {
        ListBoxKey::Down => (current.map_or(0, |current| current + 1)..count).find(|&i| is_choosable(main_thread, i)),
        // NB: Without a current option, Up starts from the end of the list.
        ListBoxKey::Up => (0..current.unwrap_or(count))
            .rev()
            .find(|&i| is_choosable(main_thread, i)),
        ListBoxKey::Home => (0..count).find(|&i| is_choosable(main_thread, i)),
        ListBoxKey::End => (0..count).rev().find(|&i| is_choosable(main_thread, i)),
    };

    if let Some(target) = target {
        let multiple = has_attribute_named(main_thread, select, ak::fly_string_raw!("multiple"));
        choose_list_box_row(main_thread, select, target, multiple && shift);
    }
    true
}

/// A key that opens the drop-down box of a select element or moves through its options, see handle_dropdown_key().
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropDownKey {
    Open,
    Down,
    Up,
    PageDown,
    PageUp,
    Home,
    End,
}

/// Opens the drop-down box of `select` or moves through its options with `key`, and answers whether `select` took it.
pub(crate) fn handle_dropdown_key(main_thread: &mut MainThread<'_>, select: NodeRef, key: DropDownKey) -> bool {
    if select::renders_as_list_box(main_thread, select)
        || !is_mutable(main_thread, select)
        || select::has_flag(select, SELECT_IS_OPEN)
    {
        return false;
    }
    if key == DropDownKey::Open {
        show_the_picker_if_applicable(main_thread, select);
        return true;
    }

    let options = select::list_of_options(select);
    if options.is_empty() {
        return true;
    }
    let count = options.len();
    let current = (0..count).find(|&index| option::selectedness(options[index]));

    // The keys skip the options the picker leaves out, as well as disabled ones.
    let is_choosable = |main_thread: &MainThread<'_>, index: usize| {
        let option = options[index];
        if option::is_disabled(main_thread, option)
            || has_attribute_named(main_thread, option, ak::fly_string_raw!("hidden"))
        {
            return false;
        }
        option.parent().is_none_or(|parent| {
            parent.class_id() != NodeClassId::HTMLOptGroupElement
                || !has_attribute_named(main_thread, parent, ak::fly_string_raw!("hidden"))
        })
    };

    // Moves by up to `steps` choosable options, and stops at the last one on the way.
    const PAGE_SIZE: usize = 3;
    let forward = |main_thread: &MainThread<'_>, from: Option<usize>, steps: usize| {
        let start = from.map_or(0, |from| from + 1);
        (start..count)
            .filter(|&index| is_choosable(main_thread, index))
            .take(steps)
            .last()
    };
    // With nothing selected, moving back starts after the last option.
    let backward = |main_thread: &MainThread<'_>, from: Option<usize>, steps: usize| {
        (0..from.unwrap_or(count))
            .rev()
            .filter(|&index| is_choosable(main_thread, index))
            .take(steps)
            .last()
    };
    let target = match key {
        DropDownKey::Open => unreachable!(),
        DropDownKey::Down => forward(main_thread, current, 1),
        DropDownKey::Up => backward(main_thread, current, 1),
        DropDownKey::PageDown => forward(main_thread, current, PAGE_SIZE),
        DropDownKey::PageUp => backward(main_thread, current, PAGE_SIZE),
        DropDownKey::Home => forward(main_thread, None, 1),
        DropDownKey::End => backward(main_thread, None, 1),
    };

    if let Some(target) = target
        && !option::selectedness(options[target])
    {
        option::set_selected(main_thread, options[target], true);
        clone_selected_option_into_select_button(main_thread, select);
        send_select_update_notifications(main_thread, select);
    }
    true
}

/// The default action of `select` for a key that the user pressed while it is focused: moving through the options of
/// its list box with `key`, if any, or the type-ahead search for `code_point`, if it types a character. Answers whether
/// `select` took the key.
pub(crate) fn handle_key(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    key: Option<ListBoxKey>,
    shift: bool,
    types_a_character: bool,
    code_point: u32,
) -> bool {
    if let Some(key) = key
        && handle_list_box_key(main_thread, select, key, shift)
    {
        return true;
    }
    types_a_character && type_ahead(main_thread, select, code_point)
}

/// Runs the default action of a mousedown event at `target`, a node of the list box of `select`, see
/// SelectStep::ListenForListBoxMousedown.
///
/// # Safety
///
/// The element must be a live select element, `target` a live node or null, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_list_box_mousedown(
    select: &NodeCell,
    target: Option<&NodeCell>,
    button: i16,
    modifiers: ListBoxModifiers,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, select) = unsafe { main_thread_and_node(select) };
    // SAFETY: The node is live.
    let target = target.map(|target| unsafe { NodeRef::from_cell(target, &main_thread) });
    handle_list_box_mousedown(&mut main_thread, select, target, button, modifiers);
}

/// Builds the rows of the list box of `select` again, as the task that SelectStep::QueueListBoxUpdate queues.
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_update_list_box(select: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, select) = unsafe { main_thread_and_node(select) };
    select::set_flag(select, SELECT_LIST_BOX_UPDATE_QUEUED, false);
    if element_of(&select_core(&select).list_box_element).is_some() {
        update_list_box(&mut main_thread, select);
    }
}

/// Sends the items of the open drop-down box of `select` again, as the task that SelectStep::QueuePickerUpdate queues.
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_update_picker(select: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, select) = unsafe { main_thread_and_node(select) };
    select::set_flag(select, SELECT_PICKER_UPDATE_QUEUED, false);
    if !select::has_flag(select, SELECT_IS_OPEN) || select::renders_as_list_box(&main_thread, select) {
        return;
    }
    // A select moved to a document that isn't shown has no picker to update.
    if !hooks::select_step(&mut main_thread, select, SelectStep::IsInShownDocument, None) {
        close_the_picker(&mut main_thread, select);
        return;
    }
    request_the_picker(&mut main_thread, select);
}

/// Chooses the option of the item whose id is `id` of the drop-down box of `select`, which the page closed, where
/// `has_id` says the user chose one.
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_did_select_item(select: &NodeCell, has_id: bool, id: u32) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, select) = unsafe { main_thread_and_node(select) };
    did_select_item(&mut main_thread, select, has_id.then_some(id));
}

/// Has the button of `select` show or hide its chevron icon, as its computed appearance is none or not.
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_appearance_changed(select: &NodeCell, appearance_is_none: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, select) = unsafe { main_thread_and_node(select) };
    appearance_changed(&mut main_thread, select, appearance_is_none);
}

/// Has the rendering of the select elements of `option` show its label, as text below one of its descendants changed.
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_label_may_have_changed(option: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, option) = unsafe { main_thread_and_node(option) };
    option::update_selection_label(&mut main_thread, option);
}

/// The children changed steps of select elements.
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    kind: ChildrenChangeKind,
    _: Option<NodeRef>,
) {
    // NB: A change to the data of a child of the select changes no option or optgroup child. The children changed steps
    //     of an option tell its select elements of a change to the text of its label.
    if kind == ChildrenChangeKind::Mutation {
        return;
    }

    // NB: The insertion, removing and moving steps of each option run the selectedness setting algorithm when the list
    //     of options gains or loses it, so the select only builds its list box rows again. Those show the label of
    //     each optgroup child too, even one with no options.
    options_did_change(main_thread, select);
}
