/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The option element, https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element
//!
//! An option element keeps its selectedness and its dirtiness as bits of the class state of its core, see
//! dom/element_core.rs, which C++ reads inline, and its cached nearest ancestor select element in its payload, an
//! OptionCore. The selectedness algorithms of its select element are in select.rs. The rendering of the options of a
//! select element, its label sizer, its list box and its button, stays in C++, which the steps here reach through
//! hooks::option_step() and hooks::select_step() where a select element has that rendering to update.
//!
//! NB: The steps here follow the spec text from before the select element was reworked for customizable select
//!     elements, as the C++ code did: the selectedness setting algorithm keeps the option that was selected last
//!     rather than the last selected one in tree order, and the steps of an option element update the selectedcontent
//!     elements of its select element at once rather than in a microtask.

use core::cell::Cell;
use core::sync::atomic::AtomicU64;
use core::sync::atomic::Ordering;

use ak::Utf16StringUnits;
use libgc_api::Trace;

use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::Element;
use crate::dom::element_core::OPTION_DIRTINESS;
use crate::dom::element_core::OPTION_SELECTEDNESS;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::hooks::OptionStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_core::NodeType;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal;
use crate::html::form_owner::form_owner;
use crate::html::microsyntaxes::is_ascii_whitespace;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::select;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The state of an option element, which C++ reads in place, see HTML/HTMLOptionElementInlines.h.
#[derive(Trace)]
#[repr(C)]
pub struct OptionCore {
    /// https://html.spec.whatwg.org/multipage/form-elements.html#cached-nearest-ancestor-select-element
    pub cached_nearest_ancestor_select: NodeMember,
    /// The Text node of the option's row in the label sizer of its select element, which sizes the select element to
    /// fit its widest option. Only C++ writes it, as it renders the select element.
    pub label_sizer_text: NodeMember,
    /// When the option's selectedness was last set to true, as a count of all such settings, which the selectedness
    /// setting algorithm keeps the most recent of.
    #[gc(untraced = "a count holds no cells")]
    selectedness_update_index: Cell<u64>,
}

impl RustPayload for OptionCore {
    const NAME: &'static str = "HTMLOptionElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            // Each option element has a cached nearest ancestor select element, which is a select element or null,
            // initially set to null.
            cached_nearest_ancestor_select: NodeMember::null(),
            label_sizer_text: NodeMember::null(),
            selectedness_update_index: Cell::new(0),
        }
    }
}

/// The class of the option elements, whose state is an OptionCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<OptionCore>();

/// The count of the settings of the selectedness of options to true so far, see `selectedness_update_index`.
static SELECTEDNESS_UPDATES: AtomicU64 = AtomicU64::new(1);

/// The core of `option`, an option element.
#[inline(always)]
fn option_core(option: &NodeRef) -> &OptionCore {
    assert!(option.class_id() == NodeClassId::HTMLOptionElement);
    // SAFETY: The payload of an option element is an OptionCore.
    unsafe { option.payload::<OptionCore>() }
}

/// Whether `node` is an option element.
#[inline(always)]
pub(crate) fn is_option(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLOptionElement
}

/// `option`, an option element, as an element, to read its attributes, for as long as `main_thread` is borrowed.
pub(crate) fn as_element<'a>(main_thread: &'a MainThread<'_>, option: NodeRef) -> Element<'a> {
    option
        .read(main_thread)
        .as_element()
        .expect("an option element is an element")
}

#[inline(always)]
fn class_state(option: NodeRef) -> u8 {
    option
        .element_core()
        .expect("an option element is an element")
        .class_state()
}

#[inline(always)]
fn set_class_state_bit(option: NodeRef, bit: u8, value: bool) {
    let core = option.element_core().expect("an option element is an element");
    let state = core.class_state();
    core.set_class_state(if value { state | bit } else { state & !bit });
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-selectedness
#[inline(always)]
pub(crate) fn selectedness(option: NodeRef) -> bool {
    class_state(option) & OPTION_SELECTEDNESS != 0
}

/// Sets the selectedness of `option` to `selected`, and tells the style engine and its select element where it changes.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-selectedness
pub(crate) fn set_selectedness(main_thread: &mut MainThread<'_>, option: NodeRef, selected: bool) {
    if selectedness(option) != selected {
        hooks::option_step(
            main_thread,
            option,
            if selected {
                OptionStep::SelectednessChangedToTrue
            } else {
                OptionStep::SelectednessChangedToFalse
            },
        );
        if let Some(select) = cached_nearest_ancestor_select(option) {
            select::selected_option_count_changed(select, selected);
        }
    }
    set_class_state_bit(option, OPTION_SELECTEDNESS, selected);
    if selected {
        option_core(&option)
            .selectedness_update_index
            .set(SELECTEDNESS_UPDATES.fetch_add(1, Ordering::Relaxed));
    }
}

/// When the selectedness of `option` was last set to true, see `selectedness_update_index`.
#[inline(always)]
pub(crate) fn selectedness_update_index(option: NodeRef) -> u64 {
    option_core(&option).selectedness_update_index.get()
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-dirtiness
#[inline(always)]
fn dirtiness(option: NodeRef) -> bool {
    class_state(option) & OPTION_DIRTINESS != 0
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-dirtiness
#[inline(always)]
pub(crate) fn set_dirtiness(option: NodeRef, dirty: bool) {
    set_class_state_bit(option, OPTION_DIRTINESS, dirty);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#cached-nearest-ancestor-select-element
#[inline(always)]
pub(crate) fn cached_nearest_ancestor_select(option: NodeRef) -> Option<NodeRef> {
    // SAFETY: The option keeps its cached nearest ancestor select element alive.
    unsafe { NodeRef::from_member(&option_core(&option).cached_nearest_ancestor_select) }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#option-element-nearest-ancestor-select
pub(crate) fn nearest_ancestor_select(element: NodeRef) -> Option<NodeRef> {
    // 1. Let ancestorOptgroup be null.
    let mut ancestor_optgroup = None;

    // 2. For each ancestor of element's ancestors, in reverse tree order:
    let mut ancestor = element.parent();
    while let Some(current) = ancestor {
        match current.class_id() {
            // 1. If ancestor is a datalist, hr, or option element, then return null.
            NodeClassId::HTMLDataListElement | NodeClassId::HTMLHRElement | NodeClassId::HTMLOptionElement => {
                return None;
            }
            // 2. If ancestor is an optgroup element:
            NodeClassId::HTMLOptGroupElement => {
                // 1. If ancestorOptgroup is not null, then return null.
                if ancestor_optgroup.is_some() {
                    return None;
                }

                // 2. Set ancestorOptgroup to ancestor.
                ancestor_optgroup = Some(current);
            }
            // 3. If ancestor is a select, then return ancestor.
            NodeClassId::HTMLSelectElement => return Some(current),
            _ => {}
        }
        ancestor = current.parent();
    }

    // 3. Return null.
    None
}

/// The first ancestor of `node` of the class `class`, if any.
pub(crate) fn first_ancestor_of_class(node: NodeRef, class: NodeClassId) -> Option<NodeRef> {
    let mut ancestor = node.parent();
    while let Some(current) = ancestor {
        if current.class_id() == class {
            return Some(current);
        }
        ancestor = current.parent();
    }
    None
}

/// Appends the code units of `units` to `output`.
fn append_units(output: &mut CollapsedUnits, units: Utf16StringUnits<'_>) {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            for &unit in units {
                output.push(u16::from(unit));
            }
        }
        Utf16StringUnits::Utf16(units) => {
            for &unit in units {
                output.push(unit);
            }
        }
    }
}

/// The code units of a string whose ASCII whitespace is stripped and collapsed as they are appended.
/// https://infra.spec.whatwg.org/#strip-and-collapse-ascii-whitespace
#[derive(Default)]
struct CollapsedUnits {
    latin1: Vec<u8>,
    utf16: Option<Vec<u16>>,
    is_ascii: bool,
    is_empty: bool,
    pending_space: bool,
}

impl CollapsedUnits {
    fn new() -> Self {
        Self {
            latin1: Vec::new(),
            utf16: None,
            is_ascii: true,
            is_empty: true,
            pending_space: false,
        }
    }

    #[inline(always)]
    fn push(&mut self, unit: u16) {
        // Replace any sequence of one or more consecutive code points that are ASCII whitespace in the string with a
        // single U+0020 SPACE code point, and then remove any leading and trailing ASCII whitespace from that string.
        if is_ascii_whitespace(unit) {
            self.pending_space = !self.is_empty;
            return;
        }
        if self.pending_space {
            self.pending_space = false;
            self.push_unit(u16::from(b' '));
        }
        self.push_unit(unit);
    }

    #[inline(always)]
    fn push_unit(&mut self, unit: u16) {
        self.is_empty = false;
        if let Some(utf16) = &mut self.utf16 {
            utf16.push(unit);
            return;
        }
        match u8::try_from(unit) {
            Ok(byte) => {
                self.is_ascii &= byte.is_ascii();
                self.latin1.push(byte);
            }
            Err(_) => {
                let mut utf16: Vec<u16> = self.latin1.iter().map(|&unit| u16::from(unit)).collect();
                utf16.push(unit);
                self.utf16 = Some(utf16);
            }
        }
    }

    fn into_string(self) -> ak::Utf16String {
        match self.utf16 {
            Some(utf16) => ak::Utf16String::from_utf16(&utf16),
            None => ak::Utf16String::from_latin1_concatenation(self.latin1.len(), self.is_ascii, [&self.latin1[..]]),
        }
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
pub(crate) fn text(main_thread: &MainThread<'_>, option: NodeRef) -> ak::Utf16String {
    // Concatenation of data of all the Text node descendants of the option element, in tree order, excluding any that
    // are descendants of descendants of the option element that are themselves script or SVG script elements.
    // Return the result of stripping and collapsing ASCII whitespace from the above concatenation.
    let mut units = CollapsedUnits::new();
    let mut current = option.first_child();
    while let Some(node) = current {
        let is_script = matches!(
            node.class_id(),
            NodeClassId::HTMLScriptElement | NodeClassId::SVGScriptElement
        );
        if matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE) {
            append_units(&mut units, node.read(main_thread).data().units());
        }
        current = match is_script {
            true => next_in_subtree_skipping_children(node, option),
            false => node.next_in_subtree(option),
        };
    }
    units.into_string()
}

/// The node after `node` in tree order, but for its descendants, that is a descendant of `root`, or none.
pub(crate) fn next_in_subtree_skipping_children(node: NodeRef, root: NodeRef) -> Option<NodeRef> {
    let mut current = node;
    while current != root {
        if let Some(next_sibling) = current.next_sibling() {
            return Some(next_sibling);
        }
        current = current.parent()?;
    }
    None
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
pub(crate) fn set_text(main_thread: &mut MainThread<'_>, option: NodeRef, value: &ak::Utf16String) {
    // The text setter steps are to string replace all with the given value within this.
    // SAFETY: The string lives for the call.
    let value = unsafe { BorrowedString::from_raw(value.raw_identity()) };
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, option, value, list)) };
}

/// The label of `option`, the value of its label attribute where it is not the empty string, and its text otherwise.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-label
pub(crate) fn display_label(main_thread: &MainThread<'_>, option: NodeRef) -> ak::Utf16String {
    if let Some(label) = attribute_in_no_namespace(as_element(main_thread, option), "label")
        && !label.is_empty()
    {
        return label.to_utf16_string();
    }
    text(main_thread, option)
}

/// Whether the label of `option` is the empty string.
fn display_label_is_empty(main_thread: &MainThread<'_>, option: NodeRef) -> bool {
    if let Some(label) = attribute_in_no_namespace(as_element(main_thread, option), "label")
        && !label.is_empty()
    {
        return false;
    }
    // NB: The text of an option without children is the empty string.
    option.first_child().is_none() || text(main_thread, option).is_empty()
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
pub(crate) fn label(main_thread: &MainThread<'_>, option: NodeRef) -> ak::Utf16String {
    // The label IDL attribute, on getting, if there is a label content attribute, must return that attribute's value;
    // otherwise, it must return the element's label.
    if let Some(label) = attribute_in_no_namespace(as_element(main_thread, option), "label") {
        return label.to_utf16_string();
    }
    text(main_thread, option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-value
pub(crate) fn value(main_thread: &MainThread<'_>, option: NodeRef) -> ak::Utf16String {
    // The value of an option element is the value of the value content attribute, if there is one, or, if there is
    // not, the value of the element's text IDL attribute.
    if let Some(value) = attribute_in_no_namespace(as_element(main_thread, option), "value") {
        return value.to_utf16_string();
    }
    text(main_thread, option)
}

/// Whether the value of `option` is `value`, which saves making the value where it is its value attribute.
pub(crate) fn value_equals(main_thread: &MainThread<'_>, option: NodeRef, value: &ak::Utf16String) -> bool {
    if let Some(attribute) = attribute_in_no_namespace(as_element(main_thread, option), "value") {
        return units_equal(attribute.units(), value.as_units());
    }
    text(main_thread, option) == *value
}

/// The value of `option`, which is also its optional value.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes the optional value"
)]
pub(crate) fn form_value(main_thread: &MainThread<'_>, option: NodeRef) -> Option<ak::Utf16String> {
    Some(value(main_thread, option))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-disabled
pub(crate) fn is_disabled(main_thread: &MainThread<'_>, option: NodeRef) -> bool {
    // An option element option is disabled if the following steps return true:

    // 1. If option's disabled attribute is present, then return true.
    if has_attribute(as_element(main_thread, option), "disabled") {
        return true;
    }

    // 2. For each ancestor of option's ancestors in reverse tree order:
    let mut ancestor = option.parent();
    while let Some(current) = ancestor {
        match current.class_id() {
            // 1. If ancestor is a select, hr, datalist, or option element, then return false.
            NodeClassId::HTMLSelectElement
            | NodeClassId::HTMLHRElement
            | NodeClassId::HTMLDataListElement
            | NodeClassId::HTMLOptionElement => return false,
            // 2. If ancestor is an optgroup element, then return true if ancestor's disabled attribute is present;
            //    otherwise false.
            NodeClassId::HTMLOptGroupElement => {
                return has_attribute(as_element(main_thread, current), "disabled");
            }
            _ => {}
        }
        ancestor = current.parent();
    }

    // 3. Return false.
    false
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-index
pub(crate) fn index(option: NodeRef) -> i32 {
    // An option element's index is the number of option elements that are in the same list of options but that come
    // before it in tree order.
    if let Some(select) = first_ancestor_of_class(option, NodeClassId::HTMLSelectElement) {
        let mut index = 0;
        let mut found = None;
        select::for_each_option(select, |candidate| {
            if candidate == option {
                found = Some(index);
                return false;
            }
            index += 1;
            true
        });
        if let Some(index) = found {
            return index;
        }
    }

    // If the option element is not in a list of options, then the option element's index is zero.
    0
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-form
pub(crate) fn form(option: NodeRef) -> Option<NodeRef> {
    // The form getter steps are:

    // 1. Let select be this's option element nearest ancestor select.
    // 2. If select is null, then return null.
    let select = cached_nearest_ancestor_select(option)?;

    // 3. Return select's form owner.
    form_owner(select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
pub(crate) fn set_selected(main_thread: &mut MainThread<'_>, option: NodeRef, selected: bool) {
    // On setting, it must set the element's selectedness to the new value, set its dirtiness to true, and then cause
    // the element to ask for a reset.
    set_selectedness(main_thread, option, selected);
    set_dirtiness(option, true);
    ask_for_a_reset(main_thread, option);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#ask-for-a-reset
fn ask_for_a_reset(main_thread: &mut MainThread<'_>, option: NodeRef) {
    // If an option element in the list of options asks for a reset, then run that select element's selectedness
    // setting algorithm.
    if let Some(select) = first_ancestor_of_class(option, NodeClassId::HTMLSelectElement) {
        select::update_selectedness(main_thread, select);
    }
}

/// A string member of HTMLOptionElement.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionMember {
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
    Label,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-value
    Value,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
    Text,
}

/// The getter steps of `member` of `option`.
pub(crate) fn member(main_thread: &MainThread<'_>, option: NodeRef, member: OptionMember) -> ak::Utf16String {
    match member {
        OptionMember::Label => label(main_thread, option),
        OptionMember::Value => value(main_thread, option),
        OptionMember::Text => text(main_thread, option),
    }
}

/// The setter steps of `member` of `option`, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#xattr-reflectsetter
pub(crate) fn set_member(
    main_thread: &mut MainThread<'_>,
    option: NodeRef,
    member: OptionMember,
    value: ak::Utf16String,
) {
    // NB: The label and value members are [ReflectSetter], whose setter steps set the content attribute of the same
    //     name to the given value.
    let local_name = match member {
        OptionMember::Label => "label",
        OptionMember::Value => "value",
        OptionMember::Text => return set_text(main_thread, option, &value),
    };
    let local_name = ak::Utf16FlyString::from_utf8(local_name);
    set_an_attribute_value(main_thread, option, local_name.raw_identity(), value, 0, 0);
}

/// Tells the inputs that show the suggestions of the datalist element that `option` is in, if any, that its options
/// changed.
fn notify_data_list_ancestor(main_thread: &mut MainThread<'_>, option: NodeRef) {
    // NB: The inputs that show this option's datalist as ticks read its value and whether it is disabled.
    if let Some(data_list) = first_ancestor_of_class(option, NodeClassId::HTMLDataListElement) {
        hooks::data_list_options_changed(main_thread, data_list);
    }
}

/// Has the rendering of the select elements of `option` show its new label, where they render it.
fn update_selection_label(main_thread: &mut MainThread<'_>, option: NodeRef) {
    // NB: C++ updates the row of the option in the list box or the label sizer of its select element, and the button
    //     of the select element that is its first select ancestor where the option is selected. All of those are in
    //     the shadow trees of the select elements.
    let renders_label = option_core(&option).label_sizer_text.get().is_some()
        || cached_nearest_ancestor_select(option).is_some_and(|select| select.shadow_root().is_some())
        || (selectedness(option)
            && first_ancestor_of_class(option, NodeClassId::HTMLSelectElement)
                .is_some_and(|select| select.shadow_root().is_some()));
    if renders_label {
        hooks::option_step(main_thread, option, OptionStep::LabelChanged);
    }
}

/// The attribute change steps of option elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    option: NodeRef,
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

    if local_name == b"value" || local_name == b"disabled" {
        notify_data_list_ancestor(main_thread, option);
    }

    match local_name {
        b"selected" => {
            // https://html.spec.whatwg.org/multipage/form-elements.html#attr-option-selected
            // Whenever an option element option's selected attribute is added or removed:
            let was_added = attribute_in_no_namespace(as_element(main_thread, option), "selected").is_some();
            if old_value.is_some() == was_added {
                return;
            }

            // 1. Let hasChanged be false.
            let mut has_changed = false;

            // 2. If option's dirtiness is false:
            if !dirtiness(option) {
                // 1. If the selected attribute was added and option's selectedness is false, then set option's
                //    selectedness to true and set hasChanged to true.
                if was_added && !selectedness(option) {
                    set_selectedness(main_thread, option, true);
                    has_changed = true;
                }

                // 2. If the selected attribute was removed and option's selectedness is true, then set option's
                //    selectedness to false and set hasChanged to true.
                if !was_added && selectedness(option) {
                    set_selectedness(main_thread, option, false);
                    has_changed = true;
                }
            }

            // 3. Let select be option's cached nearest ancestor select element.
            // 4. If select is null, then return.
            let Some(select) = cached_nearest_ancestor_select(option) else {
                return;
            };

            // 5. Reset a select's selectedness given select and hasChanged.
            select::reset_selectedness(main_thread, select, has_changed);
        }
        b"disabled" | b"hidden" => {
            // NB: The list box of the select element shows which of its options are disabled or hidden.
            if let Some(select) = cached_nearest_ancestor_select(option) {
                select::options_changed(main_thread, select);
            }
        }
        b"label" => update_selection_label(main_thread, option),
        _ => {}
    }
}

/// The insertion steps of option elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:html-element-insertion-steps
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_option: NodeRef) {
    // NB: An inserted option that is selected is the one selected last.
    if selectedness(inserted_option) {
        set_selectedness(main_thread, inserted_option, true);
    }

    // The option HTML element insertion steps, given insertedOption, are to run update an option's nearest ancestor
    // select given insertedOption.
    update_an_options_nearest_ancestor_select(main_thread, inserted_option);
}

/// The removing steps of option elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:html-element-removing-steps
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    // The option HTML element removing steps, given removedNode, isSubtreeRoot, and oldAncestor are to run update an
    // option's nearest ancestor select given removedNode.
    update_an_options_nearest_ancestor_select(main_thread, removed_node);
}

/// The moving steps of option elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:html-element-moving-steps
pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    moved_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
) {
    // The option HTML element moving steps, given movedNode, isSubtreeRoot, and oldAncestor are to run update an
    // option's nearest ancestor select given movedNode.
    update_an_options_nearest_ancestor_select(main_thread, moved_node);
}

/// The children changed steps of option elements.
pub(crate) fn children_changed_steps(main_thread: &mut MainThread<'_>, option: NodeRef, _: Option<NodeRef>) {
    update_selection_label(main_thread, option);

    // NB: Without a value attribute, the text of the option is its value.
    if !has_attribute(as_element(main_thread, option), "value") {
        notify_data_list_ancestor(main_thread, option);
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#update-an-option's-nearest-ancestor-select
fn update_an_options_nearest_ancestor_select(main_thread: &mut MainThread<'_>, option: NodeRef) {
    // 1. Let oldSelect be option's cached nearest ancestor select element.
    let old_select = cached_nearest_ancestor_select(option);

    // 2. Let newSelect be option's option element nearest ancestor select.
    let new_select = nearest_ancestor_select(option);

    // 3. If oldSelect is not newSelect:
    if old_select == new_select {
        return;
    }

    // OPTIMIZATION: Do step 4 first and move this option between the selects' counts of selected options, so that
    //               selectedness changes made by the algorithms below are counted against newSelect.
    if selectedness(option) {
        if let Some(old_select) = old_select {
            select::selected_option_count_changed(old_select, false);
        }
        if let Some(new_select) = new_select {
            select::selected_option_count_changed(new_select, true);
        }
    }
    option_core(&option)
        .cached_nearest_ancestor_select
        .set(new_select.map(NodeRef::pointer));

    // NB: C++ moves the option's rows from the rendering of oldSelect to that of newSelect, where either renders it: an
    //     option without a label has no row in a label sizer, and only a select element in a list box has a list box.
    if option.shadow_root().is_some()
        || option_core(&option).label_sizer_text.get().is_some()
        || new_select
            .is_some_and(|select| select.shadow_root().is_some() && !display_label_is_empty(main_thread, option))
    {
        hooks::option_step(main_thread, option, OptionStep::SelectChanged);
    }
    for select in [old_select, new_select].into_iter().flatten() {
        select::options_changed(main_thread, select);
    }

    // 1. If oldSelect is not null, then run the selectedness setting algorithm given oldSelect.
    if let Some(old_select) = old_select {
        select::update_selectedness(main_thread, old_select);
    }

    // 2. If newSelect is not null, then run the selectedness setting algorithm given newSelect.
    let Some(new_select) = new_select else {
        return;
    };
    if !select::can_skip_selectedness_update_for_inserted_option(main_thread, new_select, option) {
        select::update_selectedness(main_thread, new_select);
    } else if select::is_required(main_thread, new_select)
        && select::display_size(main_thread, new_select) == 1
        && is_first_listed_option(option, new_select)
    {
        // AD-HOC: Skipping the algorithm skips the validity update it ends with. But an option that isn't selected
        //         changes which option is the placeholder label option when it comes first in the list of options,
        //         and so whether a required select is suffering from being missing.
        hooks::invalidate_style_after_validity_change(main_thread, new_select);
    }

    // 4. Set option's cached nearest ancestor select element to newSelect.
    // NB: Done in step 3.
}

/// Whether `option` comes before every other option in the list of options of `select`.
fn is_first_listed_option(option: NodeRef, select: NodeRef) -> bool {
    let mut node = previous_in_pre_order(option);
    while let Some(current) = node {
        if current == select {
            break;
        }
        if is_option(current) && cached_nearest_ancestor_select(current) == Some(select) {
            return false;
        }
        node = previous_in_pre_order(current);
    }
    true
}

/// The node before `node` in tree order, if any.
fn previous_in_pre_order(node: NodeRef) -> Option<NodeRef> {
    let Some(mut previous) = node.previous_sibling() else {
        return node.parent();
    };
    while let Some(last_child) = previous.last_child() {
        previous = last_child;
    }
    Some(previous)
}

/// The legacy factory function's step that sets the selectedness of `option`, a new option element, to `selected`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_set_selectedness(option: &NodeCell, selected: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    set_selectedness(&mut main_thread, option, selected);
}

/// The setter steps of the selected IDL attribute of `option`, for C++, which runs them as the user picks an option.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_set_selected(option: &NodeCell, selected: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    set_selected(&mut main_thread, option, selected);
}

/// Sets the selectedness of `option` to `selected` and its dirtiness to true, without asking for a reset, for C++,
/// which runs the selectedness setting algorithm once it chose the options of a list box.
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_choose(option: &NodeCell, selected: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    set_selectedness(&mut main_thread, option, selected);
    set_dirtiness(option, true);
}

/// What C++ asks of an option element, see rust_html_option_string().
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionString {
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
    Text,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-label
    Label,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
    IdlLabel,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-value
    Value,
}

/// The string `string` of `option`, as the raw word of a reference to it, which passes to the caller.
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_string(option: &NodeCell, string: OptionString) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    let string = match string {
        OptionString::Text => text(&main_thread, option),
        OptionString::Label => display_label(&main_thread, option),
        OptionString::IdlLabel => label(&main_thread, option),
        OptionString::Value => value(&main_thread, option),
    };
    string.into_raw()
}

/// Sets the text of `option` to the string whose raw word is `value`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
///
/// # Safety
///
/// The element must be a live option element, `value` the raw word of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_set_text(option: &NodeCell, value: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    // SAFETY: The string is live for the call.
    let value = unsafe { BorrowedString::from_raw(value) };
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(&mut main_thread, option, value, list)) };
}

/// Whether `option` is disabled.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-option-disabled
///
/// # Safety
///
/// The element must be a live option element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_option_is_disabled(option: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let option = unsafe { NodeRef::from_cell(option, &main_thread) };
    is_disabled(&main_thread, option)
}
