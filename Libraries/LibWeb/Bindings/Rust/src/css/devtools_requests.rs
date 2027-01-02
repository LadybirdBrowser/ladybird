/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests of DevTools about a page that C++ does not read: what it asks about the DOM, see
//! libweb_rust::dom::devtools_requests, its edits of the DOM and of style rules, and what it asks about objects.
//!
//! An edit changes the rule in place, through the objects that script sees, so those that the page holds stay valid. A
//! page could not make some of the edits itself: a sheet of another origin can be edited as well.

use ak::Utf16String;
use libjs_rust::api::Vm;
use libweb_rust::applied_rules::{RuleIdentity, selector_for_new_rule, with_rule_of_identity};
use libweb_rust::dom::bindings::set_attribute;
use libweb_rust::dom::devtools_requests::{self, RequestError, requested_node, string_member};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::scope_sheets::with_inspector_sheet;
use libweb_rust::{NativeStyleSheet, RuleInsertionResult, sheet_input};
use serde_json::{Value, json};

use super::css_rule::{AnyCSSRule, on_main_thread};
use super::css_style_properties::CSSStyleProperties;
use super::css_style_sheet::CSSStyleSheet;
use crate::dom::devtools_edits;
use crate::html::devtools_console::object_entries;

/// The object of the rule that `path` leads to from `sheet`, by the index of each rule on the way to it.
pub(super) fn rule_at_path(vm: &Vm, sheet: &NativeStyleSheet, path: &[usize]) -> AnyCSSRule {
    let (&index, path) = path.split_first().expect("a path leads to a rule");
    let mut rule = CSSStyleSheet::of_native(vm, sheet).rule_list(vm).rule_at(vm, index);
    for &index in path {
        rule = rule
            .child_rules(vm)
            .expect("a path goes through rules with child rules")
            .rule_at(vm, index);
    }
    rule
}

/// The rule that the member "rule" of `request` names, in the document of the node that the member "node" names.
fn requested_rule(vm: &Vm, document: &NodeCell, request: &Value) -> Result<AnyCSSRule, RequestError> {
    let node = requested_node(on_main_thread(), document, request)?;
    let member = |name: &str| {
        request
            .get("rule")
            .and_then(|rule| rule.get(name))
            .and_then(Value::as_u64)
            .ok_or(RequestError::InvalidRequest)
    };
    let identity = RuleIdentity {
        sheet: member("sheet")?,
        rule: member("rule")?,
    };
    with_rule_of_identity(on_main_thread(), node, identity, |sheet, path| {
        rule_at_path(vm, sheet, path)
    })
    .ok_or(RequestError::NoSuchRule)
}

fn set_rule_text(vm: &Vm, document: &NodeCell, request: &Value) -> Result<Value, RequestError> {
    let rule = requested_rule(vm, document, request)?;
    if !matches!(rule, AnyCSSRule::CSSStyleRule(_) | AnyCSSRule::CSSNestedDeclarations(_)) {
        return Err(RequestError::NoSuchRule);
    }
    let text = string_member(request, "text")?;
    rule.declarations_object(vm, CSSStyleProperties::create_for_rule)
        .set_declarations_from_text(&text);
    if let Some(sheet) = rule.parent_sheet() {
        sheet
            .native()
            .edit_rule(rule.native_rule(), |edited_rule| edited_rule.text = Some(text));
    }
    Ok(json!({}))
}

fn set_rule_selector(vm: &Vm, document: &NodeCell, request: &Value) -> Result<Value, RequestError> {
    let any_rule = requested_rule(vm, document, request)?;
    let AnyCSSRule::CSSStyleRule(rule) = &any_rule else {
        return Err(RequestError::NoSuchRule);
    };
    let selector = string_member(request, "selector")?;
    if !rule.replace_selectors(&selector) {
        return Err(RequestError::InvalidSelector);
    }
    if let Some(sheet) = any_rule.parent_sheet() {
        sheet.native().edit_rule(any_rule.native_rule(), |edited_rule| {
            edited_rule.selector = Some(selector);
        });
    }
    Ok(json!({}))
}

/// Adds a rule without declarations after every other author rule of the document or shadow root around a node. The
/// member "selector" has its selector, or none for one that matches the node.
fn add_rule(document: &NodeCell, request: &Value) -> Result<Value, RequestError> {
    let cx = on_main_thread();
    let node = requested_node(cx, document, request)?;
    let selector = match request.get("selector") {
        None | Some(Value::Null) => selector_for_new_rule(cx, node).ok_or(RequestError::NoSuchNode)?,
        Some(_) => string_member(request, "selector")?,
    };
    with_inspector_sheet(cx, node, |sheet| {
        let rules = sheet.native_rules();
        let rule = sheet
            .parse_rule(cx, Utf16String::from_utf8("* {}").as_units().into())
            .expect("the text is a rule");
        if !rule.cssom_set_selector_text(&selector, Some(&rules)) {
            return Err(RequestError::InvalidSelector);
        }
        let index = rules.cssom_length();
        if !matches!(
            rules.cssom_insert_rule(index, rule.clone(), false),
            RuleInsertionResult::Success
        ) {
            return Err(RequestError::InvalidRequest);
        }
        sheet_input::rule_inserted(cx, sheet, index, &rule);
        Ok(json!({ "rule": { "sheet": sheet.identity(), "rule": rule.cssom_identity() } }))
    })
}

fn set_style_attribute(document: &NodeCell, request: &Value) -> Result<Value, RequestError> {
    let cx = on_main_thread();
    let node = requested_node(cx, document, request)?;
    if !node.is_element() {
        return Err(RequestError::NoSuchNode);
    }
    let text = string_member(request, "text")?;
    set_attribute(cx, node.cell(), &Utf16String::from_utf8("style"), text);
    Ok(json!({}))
}

/// The answer to `request`, a JSON object whose member "type" tells what is asked, about the page whose top-level
/// document is `document`. It is a JSON object, which has the member "error" alone where there is no answer.
fn answer(document: &NodeCell, request: &str) -> String {
    let answer = |request: &Value| -> Result<String, RequestError> {
        let kind = request
            .get("type")
            .and_then(Value::as_str)
            .ok_or(RequestError::InvalidRequest)?;
        let vm = Vm::of_this_thread();
        let answer = match kind {
            "insertNodes" => {
                let nodes = devtools_edits::insert_nodes(document, request)?;
                return devtools_requests::answer(on_main_thread(), document, "nodes", &json!({ "nodes": nodes }))
                    .expect("the DOM can be asked for nodes");
            }
            "objectEntries" => object_entries(vm, document, request),
            "setRuleText" => set_rule_text(vm, document, request),
            "setRuleSelector" => set_rule_selector(vm, document, request),
            "addRule" => add_rule(document, request),
            "setStyleAttribute" => set_style_attribute(document, request),
            _ => {
                return devtools_requests::answer(on_main_thread(), document, kind, request)
                    .unwrap_or(Err(RequestError::InvalidRequest));
            }
        };
        answer.map(|answer| answer.to_string())
    };
    serde_json::from_str(request)
        .map_err(|_| RequestError::InvalidRequest)
        .and_then(|request| answer(&request))
        .unwrap_or_else(|error| json!({ "error": error.name() }).to_string())
}

/// As [`answer`], where `request` and the answer are raw strings that pass to the callee and the caller.
///
/// # Safety
///
/// `request` must be a raw string that the caller gives up, and no code may hold a borrow of a node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_devtools_answer_request(document: &NodeCell, request: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { Utf16String::from_raw_owned(request) };
    let request = String::from_utf16_lossy(&request.to_utf16());
    Utf16String::from_utf8(&answer(document, &request)).into_raw()
}
