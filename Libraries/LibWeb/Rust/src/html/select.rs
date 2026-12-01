/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selectedness algorithms of the select element,
//! https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element
//!
//! A select element keeps the count of its selected options and its user validity in a SelectCore, which C++ embeds in
//! HTMLSelectElement right after its bases. Its rendering, the button, the label sizer, the list box, and the picker,
//! stays in C++, which the steps here reach through hooks::select_step() and hooks::list_box_options_changed() where
//! a select element has a shadow tree to update.

use core::cell::Cell;
use core::ptr::NonNull;

use ak::Utf16StringUnits;

use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::Element;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::hooks;
use crate::dom::hooks::SelectStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rooted_nodes::RootedNodeListCore;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::strings::BorrowedString;
use crate::html::microsyntaxes::code_units;
use crate::html::microsyntaxes::parse_non_negative_integer;
use crate::html::option;
use crate::html::option::next_in_subtree_skipping_children;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::html::selected_content::update_a_selects_selectedcontent;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The state of a select element that libweb_rust keeps, which C++ embeds in HTMLSelectElement right after its bases.
#[repr(C)]
pub struct SelectCore {
    /// The number of options whose cached nearest ancestor select element is the select element, and whose selectedness
    /// is true.
    pub number_of_selected_options: Cell<usize>,
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#user-validity
    pub user_validity: Cell<bool>,
}

/// The size of the AutocompleteElement base of HTMLSelectElement, a pointer to a table of virtual functions and a flag,
/// between its HTMLElement base and its SelectCore.
pub const SELECT_AUTOCOMPLETE_ELEMENT_SIZE: usize = 16;

/// Where the SelectCore of a select element starts.
const SELECT_CORE_OFFSET: usize = HTML_ELEMENT_PAYLOAD_OFFSET + SELECT_AUTOCOMPLETE_ELEMENT_SIZE;

/// The core of `select`, a select element.
#[inline(always)]
fn select_core(select: &NodeRef) -> &SelectCore {
    assert!(select.class_id() == NodeClassId::HTMLSelectElement);
    // SAFETY: HTMLSelectElement holds a SelectCore at SELECT_CORE_OFFSET, which HTML/HTMLSelectElement.cpp asserts, and
    //         it lives for as long as the element does.
    unsafe {
        NonNull::from(select.cell())
            .cast::<u8>()
            .add(SELECT_CORE_OFFSET)
            .cast::<SelectCore>()
            .as_ref()
    }
}

/// Counts an option whose cached nearest ancestor select element is `select` as selected, or no longer as selected.
#[inline(always)]
pub(crate) fn selected_option_count_changed(select: NodeRef, selected: bool) {
    let count = &select_core(&select).number_of_selected_options;
    count.set(if selected { count.get() + 1 } else { count.get() - 1 });
}

/// `select` as an element, to read its attributes, for as long as `main_thread` is borrowed.
fn as_element<'a>(main_thread: &'a MainThread<'_>, select: NodeRef) -> Element<'a> {
    select
        .read(main_thread)
        .as_element()
        .expect("a select element is an element")
}

fn has_multiple(main_thread: &MainThread<'_>, select: NodeRef) -> bool {
    has_attribute(as_element(main_thread, select), "multiple")
}

pub(crate) fn is_required(main_thread: &MainThread<'_>, select: NodeRef) -> bool {
    has_attribute(as_element(main_thread, select), "required")
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-select-size
pub(crate) fn display_size(main_thread: &MainThread<'_>, select: NodeRef) -> u32 {
    // The display size of a select element is the result of applying the rules for parsing non-negative integers to
    // the value of element's size attribute, if it has one and parsing it is successful.
    if let Some(size) = attribute(as_element(main_thread, select), "size")
        && let Some(size) = parse_non_negative_integer(&code_units(size.units()))
    {
        return size;
    }

    // If applying those rules to the attribute's value is not successful or if the size attribute is absent, then the
    // element's display size is 4 if the element's multiple content attribute is present, and 1 otherwise.
    if has_multiple(main_thread, select) { 4 } else { 1 }
}

/// Whether `select` renders as a list box, rather than as a drop-down box.
/// https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
fn renders_as_list_box(main_thread: &MainThread<'_>, select: NodeRef) -> bool {
    // A select element whose multiple attribute is present, or whose display size is greater than 1, is expected to
    // render as a multi-select list box.
    has_multiple(main_thread, select) || display_size(main_thread, select) > 1
}

/// Has the list box of `select` show the options it has now, where it has one.
pub(crate) fn options_changed(main_thread: &mut MainThread<'_>, select: NodeRef) {
    // NB: A select element that renders as a list box has a list box in its shadow tree, once it has one.
    if select.shadow_root().is_some() && renders_as_list_box(main_thread, select) {
        hooks::list_box_options_changed(main_thread, select);
    }
}

/// Runs `steps` with each option of the list of options of `select`, in tree order, until it answers false.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-select-option-list
pub(crate) fn for_each_option(select: NodeRef, mut steps: impl FnMut(NodeRef) -> bool) {
    // 1. Let options be « ».
    // NB: The steps take each option in place of appending it to options.

    // 2. Let node be the first child of select in tree order.
    let mut node = select.first_child();

    // 3. While node is not null:
    while let Some(current) = node {
        // 1. If node is an option element, then append node to options.
        let class_id = current.class_id();
        if class_id == NodeClassId::HTMLOptionElement && !steps(current) {
            return;
        }

        // 2. If any of the following conditions are true:
        //    - node is a select element;
        //    - node is an hr element;
        //    - node is an option element;
        //    - node is a datalist element;
        //    - node is an optgroup element and node has an ancestor optgroup in between itself and select,
        let skips_descendants = match class_id {
            NodeClassId::HTMLSelectElement
            | NodeClassId::HTMLHRElement
            | NodeClassId::HTMLOptionElement
            | NodeClassId::HTMLDataListElement => true,
            NodeClassId::HTMLOptGroupElement => has_optgroup_ancestor_below(current, select),
            _ => false,
        };
        node = match skips_descendants {
            // then set node to the next descendant of select in tree order, excluding node's descendants, if any such
            // node exists; otherwise null.
            true => next_in_subtree_skipping_children(current, select),
            // Otherwise, set node to the next descendant of select in tree order, if any such node exists; otherwise
            // null.
            false => current.next_in_subtree(select),
        };
    }

    // 4. Return options.
}

/// Whether `node` has an ancestor optgroup element in between itself and `select`, its ancestor.
fn has_optgroup_ancestor_below(node: NodeRef, select: NodeRef) -> bool {
    let mut ancestor = node.parent();
    while let Some(current) = ancestor {
        if current == select {
            return false;
        }
        if current.class_id() == NodeClassId::HTMLOptGroupElement {
            return true;
        }
        ancestor = current.parent();
    }
    false
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#placeholder-label-option
fn placeholder_label_option(main_thread: &MainThread<'_>, select: NodeRef) -> Option<NodeRef> {
    // If a select element has a required attribute specified, and has a display size of 1;
    if !is_required(main_thread, select) || display_size(main_thread, select) != 1 {
        return None;
    }
    // and if the value of the first option element in the select element's list of options (if any) is the empty
    // string, and that option element's parent node is the select element (and not an optgroup element), then that
    // option is the select element's placeholder label option.
    let mut first_option = None;
    for_each_option(select, |option| {
        first_option = Some(option);
        false
    });
    first_option.filter(|option| option::value(main_thread, *option).is_empty() && option.parent() == Some(select))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element%3Asuffering-from-being-missing
pub(crate) fn suffering_from_being_missing(main_thread: &MainThread<'_>, select: NodeRef) -> bool {
    // If the element has its required attribute specified, and either none of the option elements in the select
    // element's list of options have their selectedness set to true, or the only option element in the select
    // element's list of options with its selectedness set to true is the placeholder label option, then the element is
    // suffering from being missing.
    if !is_required(main_thread, select) {
        return false;
    }
    match select_core(&select).number_of_selected_options.get() {
        0 => true,
        1 => first_selected_option(select) == placeholder_label_option(main_thread, select),
        _ => false,
    }
}

/// The first option of the list of options of `select` whose selectedness is true, if any.
fn first_selected_option(select: NodeRef) -> Option<NodeRef> {
    let mut found = None;
    for_each_option(select, |option| {
        if option::selectedness(option) {
            found = Some(option);
            return false;
        }
        true
    });
    found
}

/// Whether the selectedness setting algorithm would leave `select` as it is after `option`, which joined its list of
/// options, did.
pub(crate) fn can_skip_selectedness_update_for_inserted_option(
    main_thread: &MainThread<'_>,
    select: NodeRef,
    option: NodeRef,
) -> bool {
    if option::selectedness(option) {
        return false;
    }
    let number_of_selected_options = select_core(&select).number_of_selected_options.get();
    if number_of_selected_options >= 2 {
        return false;
    }
    if number_of_selected_options == 0 && display_size(main_thread, select) == 1 {
        return false;
    }
    true
}

/// Runs the selectedness setting algorithm given `select`, and answers whether it changed the selectedness of any of
/// its options, in which case it updated the selectedcontent element of `select` too.
/// https://html.spec.whatwg.org/multipage/form-elements.html#selectedness-setting-algorithm
pub(crate) fn update_selectedness(main_thread: &mut MainThread<'_>, select: NodeRef) -> bool {
    // The selectedness setting algorithm, given a select element element, is to run the following steps:

    // 1. Let updateSelectedcontent be false.
    let mut should_update_selectedcontent = false;

    // 2. If element 's multiple attribute is absent, and element's display size is 1, and no option elements in the
    //    element's list of options have their selectedness set to true, then
    let multiple = has_multiple(main_thread, select);
    let number_of_selected_options = select_core(&select).number_of_selected_options.get();
    if !multiple && number_of_selected_options == 0 && display_size(main_thread, select) == 1 {
        // 1. Set the selectedness of the first option element in the list of options in tree order that is not
        //    disabled, if any, to true.
        let mut first_enabled = None;
        for_each_option(select, |option| {
            if option::is_disabled(main_thread, option) {
                return true;
            }
            first_enabled = Some(option);
            false
        });
        if let Some(option) = first_enabled {
            option::set_selectedness(main_thread, option, true);
        }

        // 2. Set updateSelectedcontent to true.
        should_update_selectedcontent = true;
    }
    // Otherwise, if element's multiple attribute is absent, and two or more option elements in element's list of
    // options have their selectedness set to true, then:
    else if !multiple && number_of_selected_options >= 2 {
        // 1. Set the selectedness of all but the last option element with its selectedness set to true in the list of
        //    options in tree order to false.
        // NB: As in other browsers, the option that was selected last stays selected, rather than the last one in tree
        //     order.
        let mut last_selected_option = None;
        let mut last_selected_option_update_index = 0;
        for_each_option(select, |option| {
            if option::selectedness(option) {
                let update_index = option::selectedness_update_index(option);
                if last_selected_option.is_none() || update_index > last_selected_option_update_index {
                    last_selected_option = Some(option);
                    last_selected_option_update_index = update_index;
                }
            }
            true
        });
        let mut options = Vec::new();
        for_each_option(select, |option| {
            options.push(option);
            true
        });
        for option in options {
            if Some(option) != last_selected_option {
                option::set_selectedness(main_thread, option, false);
            }
        }

        // 2. Set updateSelectedcontent to true.
        should_update_selectedcontent = true;
    }

    // 4. If updateSelectedcontent is true, then run update a select's selectedcontent given element.
    if should_update_selectedcontent {
        update_a_selects_selectedcontent(main_thread, select);
    }

    // AD-HOC: The selectedness setting algorithm does not itself refresh the select's fallback button text, but the
    //         set of selected options may have changed. C++ runs the spec's "clone selected option into select button"
    //         algorithm so the button stays in sync. A change to the selected option can also change whether a required
    //         select satisfies its constraints.
    hooks::select_step(main_thread, select, SelectStep::SelectionChanged);

    should_update_selectedcontent
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#reset-a-select%27s-selectedness
pub(crate) fn reset_selectedness(main_thread: &mut MainThread<'_>, select: NodeRef, has_changed: bool) {
    // 1. If the result of running the selectedness setting algorithm given select is true, then set hasChanged to true.
    // NB: Our selectedness setting algorithm already updated the selectedcontent elements if it changed anything.
    if update_selectedness(main_thread, select) {
        return;
    }

    // 2. If hasChanged is false, then return.
    if !has_changed {
        return;
    }

    // 3. Update a select's descendant selectedcontent elements given select.
    update_a_selects_selectedcontent(main_thread, select);
}

/// The options of the list of options of `select`, which the steps that change their selectedness hold on to.
fn list_of_options(select: NodeRef) -> Vec<NodeRef> {
    let mut options = Vec::new();
    for_each_option(select, |option| {
        options.push(option);
        true
    });
    options
}

/// The reset algorithm of select elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element:concept-form-reset-control
pub(crate) fn reset_algorithm(main_thread: &mut MainThread<'_>, select_element: NodeRef) {
    // The reset algorithm for a select element selectElement is:

    // 1. Set selectElement's user validity to false.
    select_core(&select_element).user_validity.set(false);

    // 2. For each optionElement of selectElement's list of options:
    for option_element in list_of_options(select_element) {
        // 1. If optionElement has a selected attribute, then set optionElement's selectedness to true; otherwise set it
        //    to false.
        let selected = has_attribute(option::as_element(main_thread, option_element), "selected");
        option::set_selectedness(main_thread, option_element, selected);

        // 2. Set optionElement's dirtiness to false.
        option::set_dirtiness(option_element, false);
    }

    // 3. Run the selectedness setting algorithm given selectElement.
    update_selectedness(main_thread, select_element);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn selected_index(select: NodeRef) -> i32 {
    // The selectedIndex getter steps are to return the index of the first option element in this's list of options in
    // tree order that has its selectedness set to true, if any. If there isn't one, then return −1.
    let mut index = 0;
    let mut found = -1;
    for_each_option(select, |option| {
        if option::selectedness(option) {
            found = index;
            return false;
        }
        index += 1;
        true
    });
    found
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn set_selected_index(main_thread: &mut MainThread<'_>, select: NodeRef, index: i32) {
    // The selectedIndex setter steps are:

    // 1. Let firstMatchingOption be null.
    let mut first_matching_option = None;

    // 2. For each option of this's list of options:
    for (current_index, option) in list_of_options(select).into_iter().enumerate() {
        // 1. Set option's selectedness to false.
        option::set_selectedness(main_thread, option, false);

        // 2. If firstMatchingOption is null and option's index is equal to the given value, then set
        //    firstMatchingOption to option.
        if first_matching_option.is_none() && i32::try_from(current_index).is_ok_and(|i| i == index) {
            first_matching_option = Some(option);
        }
    }

    // 3. If firstMatchingOption is not null, then set firstMatchingOption's selectedness to true and set
    //    firstMatchingOption's dirtiness to true.
    if let Some(option) = first_matching_option {
        option::set_selectedness(main_thread, option, true);
        option::set_dirtiness(option, true);
    }

    // 4. Run update a select's selectedcontent given this.
    update_a_selects_selectedcontent(main_thread, select);

    // AD-HOC: C++ clones the selected option into the select button, and changing the selected option can change
    //         whether a required select satisfies its constraints.
    hooks::select_step(main_thread, select, SelectStep::SelectionChanged);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn value(main_thread: &MainThread<'_>, select: NodeRef) -> ak::Utf16String {
    // The value getter steps are to return the value of the first option element in this's list of options in tree
    // order that has its selectedness set to true, if any. If there isn't one, then return the empty string.
    match first_selected_option(select) {
        Some(option) => option::value(main_thread, option),
        None => ak::Utf16String::default(),
    }
}

/// The value of `select`, which is also its optional value.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes the optional value"
)]
pub(crate) fn form_value(main_thread: &MainThread<'_>, select: NodeRef) -> Option<ak::Utf16String> {
    Some(value(main_thread, select))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn set_value(main_thread: &mut MainThread<'_>, select: NodeRef, value: &ak::Utf16String) {
    // The value setter steps are:

    // 1. Let firstMatchingOption be null.
    let mut first_matching_option = None;

    // 2. For each option of this's list of options:
    for option in list_of_options(select) {
        // 1. Set option's selectedness to false.
        option::set_selectedness(main_thread, option, false);

        // 2. If firstMatchingOption is null and option's value is equal to the given value, then set
        //    firstMatchingOption to option.
        if first_matching_option.is_none() && option::value_equals(main_thread, option, value) {
            first_matching_option = Some(option);
        }
    }

    // 3. If firstMatchingOption is not null, then set firstMatchingOption's selectedness to true and set
    //    firstMatchingOption's dirtiness to true.
    if let Some(option) = first_matching_option {
        option::set_selectedness(main_thread, option, true);
        option::set_dirtiness(option, true);
    }

    // 4. Run update a select's selectedcontent given this.
    update_a_selects_selectedcontent(main_thread, select);

    // AD-HOC: C++ clones the selected option into the select button, and changing the selected option can change
    //         whether a required select satisfies its constraints.
    hooks::select_step(main_thread, select, SelectStep::SelectionChanged);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-type
pub(crate) fn type_(main_thread: &MainThread<'_>, select: NodeRef) -> ak::Utf16String {
    // The type IDL attribute, on getting, must return the string "select-one" if the multiple attribute is absent, and
    // the string "select-multiple" if the multiple attribute is present.
    ak::Utf16String::from_ascii(match has_multiple(main_thread, select) {
        false => b"select-one",
        true => b"select-multiple",
    })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn size(main_thread: &MainThread<'_>, select: NodeRef) -> u32 {
    // The multiple, required, and size IDL attributes must reflect the respective content attributes of the same name.
    // The size IDL attribute has a default value of 0.
    if let Some(size) = attribute(as_element(main_thread, select), "size")
        && let Some(size) = parse_non_negative_integer(&code_units(size.units()))
        && size <= 2147483647
    {
        return size;
    }
    0
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn set_size(main_thread: &mut MainThread<'_>, select: NodeRef, size: u32) {
    let size = if size > 2147483647 { 0 } else { size };
    let local_name = ak::Utf16FlyString::from_utf8("size");
    let value = ak::Utf16String::from_utf8(&size.to_string());
    set_an_attribute_value(main_thread, select, local_name.raw_identity(), value, 0, 0);
}

/// The attribute change steps of select elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    match local_name {
        b"size" => {
            // Whenever a select element's size attribute is set, changed, or removed, reset a select's selectedness
            // given the select element and false.
            reset_selectedness(main_thread, select, false);
        }
        b"multiple" => {
            let is_present = crate::html::presentational_hints::attribute_in_no_namespace(
                as_element(main_thread, select),
                "multiple",
            )
            .is_some();
            if old_value.is_some() != is_present {
                // Whenever a select element select's multiple attribute is added or removed, run these steps:

                // 1. If the multiple attribute was removed, then set the selectedness of all but the first option
                //    element with its selectedness set to true in select's list of options to false.
                if !is_present {
                    let mut found_selected_option = false;
                    for option in list_of_options(select) {
                        if !option::selectedness(option) {
                            continue;
                        }
                        if found_selected_option {
                            option::set_selectedness(main_thread, option, false);
                        }
                        found_selected_option = true;
                    }
                }

                // 2. Reset a select's selectedness given select and true.
                reset_selectedness(main_thread, select, true);
            }
        }
        _ => {}
    }

    // NB: The size and multiple attributes decide whether the select renders as a drop-down box or a list box, and the
    //     size attribute how many rows a list box shows.
    if select.shadow_root().is_some() {
        match local_name {
            b"size" => hooks::select_step(main_thread, select, SelectStep::SizeAttributeChanged),
            b"multiple" => hooks::select_step(main_thread, select, SelectStep::MultipleAttributeChanged),
            _ => {}
        }
    }

    // AD-HOC: Changing the required or multiple attribute can change whether the select satisfies its constraints.
    if local_name == b"required" || local_name == b"multiple" {
        hooks::invalidate_style_after_validity_change(main_thread, select);
    }
}

/// Runs the selectedness setting algorithm given `select`, for C++, which runs it once the user chose the options of
/// a list box, and answers whether it changed the selectedness of any option.
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_update_selectedness(select: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    update_selectedness(&mut main_thread, select)
}

/// The first option element in the list of options of `select` whose selectedness is true, or null, for C++.
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_first_selected_option(select: &NodeCell) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    first_selected_option(select).map_or(core::ptr::null(), |option| option.cell() as *const NodeCell)
}

/// The display size of `select`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-select-size
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_display_size(select: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    display_size(&main_thread, select)
}

/// Appends the list of options of `select` to `result`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-select-option-list
///
/// # Safety
///
/// The element must be a live select element, `result` a list that lives for the call, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_list_of_options(select: &NodeCell, result: &RootedNodeListCore) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    // SAFETY: The list lives for the call.
    let mut result = unsafe { RootedNodes::from_core(result) };
    for_each_option(select, |option| {
        result.push(option);
        true
    });
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_selected_index(select: &NodeCell) -> i32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    selected_index(select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
///
/// # Safety
///
/// The element must be a live select element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_set_selected_index(select: &NodeCell, index: i32) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    set_selected_index(&mut main_thread, select, index);
}

/// Whether `select` is suffering from being missing, for C++.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element%3Asuffering-from-being-missing
///
/// # Safety
///
/// The select element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_select_suffering_from_being_missing(select: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The select element is live.
    let select = unsafe { NodeRef::from_cell(select, &main_thread) };
    suffering_from_being_missing(&main_thread, select)
}
