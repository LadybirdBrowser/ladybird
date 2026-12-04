/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The value of RadioNodeList, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#radionodelist

use ak::Utf16String;
use ak::Utf16StringUnits;

use crate::dom::collection;
use crate::dom::collection::CollectionCell;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_equal_ascii;
use crate::html::input_state::type_state;
use crate::html::presentational_hints::attribute;
use crate::html::radio_button_group::is_checked;
use crate::html::radio_button_group::set_checkedness;
use crate::stage::MainThread;

/// Whether `node` is an input element whose type attribute is in the Radio Button state.
fn is_radio_button(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLInputElement && type_state(node) == INPUT_TYPE_STATE_RADIO_BUTTON
}

/// The value of the value attribute of the element `node`, if it has one.
fn value_attribute<'a>(main_thread: &'a MainThread<'_>, node: NodeRef) -> Option<Utf16StringUnits<'a>> {
    let element = node.read(main_thread).as_element().expect("the node is an element");
    attribute(element, "value").map(|value| value.units())
}

/// The first element in tree order that `list` represents and for which `matches` returns true, if any.
fn first_matching(
    main_thread: &mut MainThread<'_>,
    list: &CollectionCell,
    mut matches: impl FnMut(&MainThread<'_>, NodeRef) -> bool,
) -> Option<NodeRef> {
    let mut index = 0;
    while let Some(node) = collection::item(main_thread, list, index) {
        if matches(main_thread, node) {
            return Some(node);
        }
        index += 1;
    }
    None
}

/// The getter steps of the value attribute of the RadioNodeList `list`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub(crate) fn value(main_thread: &mut MainThread<'_>, list: &CollectionCell) -> Utf16String {
    // 1. Let element be the first element in tree order represented by the RadioNodeList object that is an input
    //    element whose type attribute is in the Radio Button state and whose checkedness is true. Otherwise, let it be
    //    null.
    let element = first_matching(main_thread, list, |_, node| is_radio_button(node) && is_checked(node));

    // 2. If element is null, return the empty string.
    let Some(element) = element else {
        return Utf16String::default();
    };

    // 3. If element is an element with no value attribute, return the string "on".
    // 4. Otherwise, return the value of element's value attribute.
    let element = element.read(main_thread).as_element().expect("the node is an element");
    attribute(element, "value").map_or_else(|| Utf16String::from_ascii(b"on"), |value| value.to_utf16_string())
}

/// The setter steps of the value attribute of the RadioNodeList `list`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub(crate) fn set_value(main_thread: &mut MainThread<'_>, list: &CollectionCell, value: Utf16StringUnits<'_>) {
    // 1. If the new value is the string "on": let element be the first element in tree order represented by the
    //    RadioNodeList object that is an input element whose type attribute is in the Radio Button state and whose
    //    value content attribute is either absent, or present and equal to the new value, if any. If no such element
    //    exists, then instead let element be null.
    let element = if units_equal_ascii(value, "on") {
        first_matching(main_thread, list, |main_thread, node| {
            is_radio_button(node)
                && value_attribute(main_thread, node).is_none_or(|attribute| units_equal(attribute, value))
        })
    }
    //    Otherwise: let element be the first element in tree order represented by the RadioNodeList object that is an
    //    input element whose type attribute is in the Radio Button state and whose value content attribute is present
    //    and equal to the new value, if any. If no such element exists, then instead let element be null.
    else {
        first_matching(main_thread, list, |main_thread, node| {
            is_radio_button(node)
                && value_attribute(main_thread, node).is_some_and(|attribute| units_equal(attribute, value))
        })
    };

    // 2. If element is not null, then set its checkedness to true.
    if let Some(element) = element {
        set_checkedness(main_thread, element, true);
    }
}
