/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the C++ code of LibWeb asks of the interfaces of CSS, declared in Libraries/LibWeb/CSS/MediaList.cpp.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Vm;
use libweb_rust::{NativeMediaList, NativeRule, NativeRuleType, NativeStyleSheet};

use super::css_import_rule::CSSImportRule;
use super::css_rule::RuleText;
use super::css_style_sheet::CSSStyleSheet;
use super::media_query_list::MediaQueryList;
use super::style_property_map::StylePropertyMap;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class, vm_of_cell};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{InterfaceCell, Ref, cell_from_abi, cell_into_abi};

/// A new MediaQueryList of the document, whose media query list shares the queries of the one that C++ passes.
#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_list_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    document: &LentCppCell<cpp_class::Document>,
    media: &NativeMediaList,
) -> *mut c_void {
    let vm = settings.vm();
    // NB: The relevant realm of the document.
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let document = CppCell::from_lent(document);
    cell_into_abi(MediaQueryList::create(vm, realm, document, media.queries()))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_list_has_change_listener(list: &InterfaceCell) -> bool {
    list.object::<MediaQueryList>().has_change_listener()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_list_evaluate_and_report_change(list: &InterfaceCell) {
    let vm = list.vm();
    let list = list.object::<MediaQueryList>();
    list.evaluate_and_report_change(vm);
}

/// A new StylePropertyMap of the declaration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_style_property_map_create(declaration: *mut c_void) -> *mut c_void {
    // SAFETY: LibWeb passes the live cell of a CSSStyleProperties.
    let (vm, declaration) = unsafe { (vm_of_cell(declaration), cell_from_abi(declaration)) };
    cell_into_abi(StylePropertyMap::create(vm, declaration))
}

/// A new CSSImportRule for the import that `import` holds, in the sheet `sheet`, if it is not null.
///
/// # Safety
///
/// `rule` must be a live rule, and `import` the live cell of a StyleSheetImportCell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_import_rule_create(
    rule: *const NativeRule,
    import: &LentCppCell<cpp_class::StyleSheetImportCell>,
    sheet: Option<&InterfaceCell>,
) -> *mut c_void {
    let vm = import.vm();
    // SAFETY: The caller passes a live rule.
    let (rule, import) = unsafe { (NativeRule::retained_from_raw(rule), CppCell::from_lent(import)) };
    cell_into_abi(CSSImportRule::create(
        vm,
        rule,
        import,
        sheet.map(InterfaceCell::object),
    ))
}

/// A new CSSStyleSheet for the native sheet and its CSS::StyleSheetState.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_create(sheet: &NativeStyleSheet) -> *mut c_void {
    cell_into_abi(CSSStyleSheet::create(Vm::of_this_thread(), sheet))
}

/// Sets the parent CSS style sheet and the owner CSS rule of the CSSStyleSheet, which it keeps alive.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_set_owners(
    sheet: &InterfaceCell,
    parent_style_sheet: Option<&InterfaceCell>,
    owner_rule: Option<&InterfaceCell>,
) {
    let vm = sheet.vm();
    let sheet: Ref<CSSStyleSheet> = sheet.object();
    sheet.style_sheet().set_owners(
        vm,
        parent_style_sheet.map(InterfaceCell::object),
        owner_rule.map(InterfaceCell::object),
    );
}

/// The text of the rules of the CSSStyleSheet and their selectors, which developers read.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_dump(sheet: &InterfaceCell) -> usize {
    fn push_line(text: &mut RuleText, indentation: usize, label: &str, line: &Utf16String) {
        (0..indentation).for_each(|_| text.push_str("  "));
        text.push_str(label);
        text.push(line);
        text.push_str("\n");
    }

    let vm = sheet.vm();
    let sheet: Ref<CSSStyleSheet> = sheet.object();
    let rules = sheet.rule_list(vm);
    let mut text = RuleText::new(&format!(
        "CSSStyleSheet{{{:p}}}: {} rule(s)\n",
        sheet.native().companion(),
        rules.native_length()
    ));
    for index in 0..rules.native_length() {
        let rule = rules.rule_at(vm, index);
        push_line(&mut text, 1, "", &rule.serialized(vm));
        if rule.native_rule().cssom_type() != NativeRuleType::Style {
            continue;
        }
        for selector in rule.native_rule().style_selector_texts() {
            push_line(&mut text, 2, "CSS::Selector: ", &selector);
        }
        text.push_str("    Absolutized selectors:\n");
        for selector in rule.native_rule().absolutized_selector_texts() {
            push_line(&mut text, 3, "CSS::Selector: ", &selector);
        }
    }
    text.finish().into_raw()
}
