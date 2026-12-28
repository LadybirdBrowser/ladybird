/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_enums::{
    counter_style_system, keyword_from_ascii_case_insensitive, keyword_to_counter_style_name_keyword,
};
use crate::css::css_string::CssString;
use crate::css::descriptor_block::{DescriptorBlockData, FfiDescriptorBlock};
use crate::css::descriptor_metadata::descriptor_metadata;
use crate::css::ffi_support::{FfiUtf16View, ascii_lowercase};
use crate::css::parser::descriptor_parser::parse_counter_style_name_text;
use crate::css::parser::value_parser::equals_ascii_case_insensitive;
use crate::css::static_data::StaticArc;
use crate::css::style_value::{CounterStyleSystemPayload, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use std::cell::RefCell;

#[derive(Clone)]
pub struct CounterStyleData {
    pub name: CssString,
    pub descriptors: StaticArc<DescriptorBlockData>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CounterStyleData>();
};

/// The id of @counter-style among the at-rules with descriptors, AtRuleID::CounterStyle.
const COUNTER_STYLE_AT_RULE: u8 = 3;

pub struct FfiCounterStyle {
    name: RefCell<CssString>,
    descriptors: FfiDescriptorBlock,
}

impl FfiCounterStyle {
    pub fn name(&self) -> CssString {
        self.name.borrow().clone()
    }

    pub fn descriptors(&self) -> StaticArc<DescriptorBlockData> {
        self.descriptors.data()
    }

    pub fn descriptor_block(&self) -> &FfiDescriptorBlock {
        &self.descriptors
    }

    pub(crate) fn name_text(&self) -> ak::Utf16String {
        ak::Utf16String::from_utf16(self.name.borrow().units())
    }

    pub(crate) fn set_name_text(&self, name: &[u16]) -> bool {
        counter_style_set_name(self, FfiUtf16View::from_utf16(name))
    }

    /// The value of the `system` descriptor, if the rule has one.
    fn system(&self) -> Option<StyleValueArc> {
        let data = self.descriptors.data();
        let id = descriptor_metadata(COUNTER_STYLE_AT_RULE, &"system".encode_utf16().collect::<Vec<_>>())?.id;
        data.descriptors
            .iter()
            .find(|descriptor| descriptor.id == id)
            .map(|descriptor| descriptor.value.clone())
    }

    /// Whether the rule still defines a counter style with the value as its `symbols` descriptor, or as its
    /// `additive-symbols` one when `additive`.
    pub(crate) fn system_accepts_symbols(&self, additive: bool, value: &StyleValueData) -> bool {
        let Some(system) = self.system() else {
            return true;
        };
        counter_style_system_accepts_symbols(
            Some(&system),
            additive,
            value.child_values().map_or(0, |values| values.len()),
        )
    }

    /// Whether the value of the `system` descriptor would change the algorithm that the rule uses.
    pub(crate) fn system_change_alters_algorithm(&self, new: &StyleValueData) -> bool {
        self.system()
            .is_none_or(|current| counter_style_system_changes_algorithm(&current, new))
    }

    pub fn set_descriptor(&self, name: &[u16], value: StyleValueArc) {
        let id = descriptor_metadata(COUNTER_STYLE_AT_RULE, name)
            .expect("the descriptor exists")
            .id;
        self.descriptors.set_value(id, name, value);
    }

    pub fn new(data: StaticArc<CounterStyleData>) -> Self {
        Self {
            name: RefCell::new(data.name.clone()),
            descriptors: FfiDescriptorBlock::new(data.descriptors.clone()),
        }
    }
}

#[cfg(test)]
pub(crate) fn rust_counter_style_descriptors(rule: &FfiCounterStyle) -> *mut FfiDescriptorBlock {
    crate::css::descriptor_block::rust_descriptor_block_retain(&rule.descriptors)
}

// https://drafts.csswg.org/css-counter-styles-3/#counter-style-names
// Counter style names are generally case-sensitive.
// However, the names defined in this specification are ASCII lowercased on parse
// wherever they are used as counter styles, e.g.
// in the 'list-style' set of properties,
// in the @counter-style rule,
// and in the counter() functions.
pub(crate) fn normalized_counter_style_name(name: &[u16]) -> CssString {
    if name.iter().any(|&unit| ascii_lowercase(unit) != unit)
        && keyword_from_ascii_case_insensitive(name)
            .and_then(keyword_to_counter_style_name_keyword)
            .is_some()
    {
        let lowercase = name.iter().copied().map(ascii_lowercase).collect::<Vec<_>>();
        return CssString::from_utf16(&lowercase);
    }
    CssString::from_utf16(name)
}

/// Whether the name is one that a @counter-style rule outside of the user agent style sheet cannot define.
/// https://drafts.csswg.org/css-counter-styles-3/#non-overridable-counter-style-names
pub(crate) fn is_non_overridable_counter_style_name(name: &[u16]) -> bool {
    [
        b"decimal".as_slice(),
        b"disc",
        b"square",
        b"circle",
        b"disclosure-open",
        b"disclosure-closed",
    ]
    .iter()
    .any(|reserved| equals_ascii_case_insensitive(name, reserved))
}

pub(crate) fn counter_style_set_name(rule: &FfiCounterStyle, name: FfiUtf16View) -> bool {
    // INTEROP: The specification takes any value for an identifier. Other engines parse it as the name of the rule, and
    //          ignore one that is not a <counter-style-name>.
    let Some(name) = name.to_utf16().and_then(|name| parse_counter_style_name_text(&name)) else {
        return false;
    };
    // https://drafts.csswg.org/css-counter-styles-3/#dom-csscounterstylerule-name
    // 1. If the value is an ASCII case-insensitive match for "none" or one of the non-overridable counter-style names, do nothing and return.
    if is_non_overridable_counter_style_name(name.units()) {
        return false;
    }
    // 2. If the value is an ASCII case-insensitive match for any of the predefined counter styles, lowercase it.
    // NB: The parser did.
    // 3. Replace the associated rule’s name with an identifier equal to the value.
    *rule.name.borrow_mut() = name;
    true
}

/// How many symbols the `symbols` and the `additive-symbols` descriptor each need for a rule with
/// this `system` to define a counter style; the one its system does not read needs none. None for
/// `extends`, which must have neither.
/// https://drafts.csswg.org/css-counter-styles-3/#counter-style-symbols
pub fn symbol_counts_needed(system: Option<&StyleValueData>) -> Option<(usize, usize)> {
    match system.and_then(StyleValueData::as_counter_style_system) {
        Some(CounterStyleSystemPayload { kind: 2, .. }) => None,
        Some(CounterStyleSystemPayload {
            kind: 0,
            system: counter_style_system::ADDITIVE,
            ..
        }) => Some((0, 1)),
        Some(CounterStyleSystemPayload {
            kind: 0,
            system: counter_style_system::ALPHABETIC | counter_style_system::NUMERIC,
            ..
        }) => Some((2, 0)),
        // Cyclic, symbolic and fixed systems need one symbol, and the initial system is symbolic.
        _ => Some((1, 0)),
    }
}

// https://drafts.csswg.org/css-counter-styles-3/#the-csscounterstylerule-interface
// What a CSSCounterStyleRule setter checks before it sets a descriptor.

/// Whether a rule whose `system` is `system`, null when it has none, still defines a counter style
/// once its `symbols` descriptor, or its `additive-symbols` one when `additive`, lists `count`
/// entries.
fn counter_style_system_accepts_symbols(system: Option<&StyleValueData>, additive: bool, count: usize) -> bool {
    symbol_counts_needed(system)
        .is_some_and(|(symbols, additive_symbols)| count >= if additive { additive_symbols } else { symbols })
}

/// Whether setting a rule's `system` from `current` to `new` changes the algorithm it uses. The first symbol of a fixed
/// one and the style an extending one extends are only aspects of it.
fn counter_style_system_changes_algorithm(current: &StyleValueData, new: &StyleValueData) -> bool {
    let (Some(current), Some(new)) = (current.as_counter_style_system(), new.as_counter_style_system()) else {
        return true;
    };
    current.kind != new.kind || (current.kind == 0 && current.system != new.system)
}
