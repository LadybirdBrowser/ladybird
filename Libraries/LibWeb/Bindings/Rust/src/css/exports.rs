/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the C++ code of LibWeb asks of the interfaces of CSS, declared in Libraries/LibWeb/Dump.cpp.

use ak::Utf16String;
use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::{NativeRuleType, NativeStyleSheet, scope_sheets};

use super::css_rule::{RuleText, on_main_thread};
use super::css_style_sheet::CSSStyleSheet;

/// Prints the rules of the style sheets of the document and of its shadow trees, for developers.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_dump_style_sheets(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    scope_sheets::dump_style_sheets(on_main_thread(), document, &mut |sheet| dump_style_sheet(vm, sheet));
}

/// The text of the rules of the style sheet and their selectors, which developers read.
fn dump_style_sheet(vm: &Vm, sheet: &NativeStyleSheet) -> Utf16String {
    fn push_line(text: &mut RuleText, indentation: usize, label: &str, line: &Utf16String) {
        (0..indentation).for_each(|_| text.push_str("  "));
        text.push_str(label);
        text.push(line);
        text.push_str("\n");
    }

    let rules = CSSStyleSheet::of_native(vm, sheet).rule_list(vm);
    let mut text = RuleText::new(&format!(
        "CSSStyleSheet{{{:p}}}: {} rule(s)\n",
        sheet,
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
    text.finish()
}
