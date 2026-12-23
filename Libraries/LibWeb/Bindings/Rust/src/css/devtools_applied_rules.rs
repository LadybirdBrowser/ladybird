/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rules that apply to an element, in the form the DevTools protocol describes them in.

use ak::Utf16String;
use libjs_rust::api::Vm;
use libweb_rust::applied_rules::{
    AppliedDeclaration, AppliedRule, AppliedRuleOrigin, AppliedRulesOptions, StyleSheetIdentifier, StyleSheetOwnerType,
    applied_rules,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::{NativeDeclarationBlock, NativeRuleType, NativeStyleSheet};

use super::css_rule::on_main_thread;
use super::css_style_sheet::CSSStyleSheet;
use crate::webdriver::json::{Json, JsonBuilder, JsonObject};

fn json_of_string(string: &Utf16String) -> Json {
    Json::String(String::from_utf16_lossy(&string.to_utf16()).into_bytes())
}

fn json_of_length(length: usize) -> Json {
    Json::Integer(i64::try_from(length).expect("a length fits"))
}

fn json_of_declaration(declaration: &AppliedDeclaration) -> Json {
    let mut object = JsonObject::default();
    object.set("name", json_of_string(&declaration.name));
    object.set("value", json_of_string(&declaration.value));
    object.set(
        "priority",
        Json::string(if declaration.important { "important" } else { "" }),
    );
    object.set("isCustomProperty", Json::Boolean(declaration.is_custom_property));
    object.set("inherits", Json::Boolean(declaration.inherits));
    object.set("isNameValid", Json::Boolean(declaration.is_name_valid));
    object.set("isValid", Json::Boolean(declaration.is_valid));
    Json::Object(object)
}

fn json_of_style_sheet_identifier(identifier: &StyleSheetIdentifier) -> Json {
    let mut object = JsonObject::default();
    object.set(
        "type",
        Json::string(match identifier.owner_type {
            StyleSheetOwnerType::StyleElement => "StyleElement",
            StyleSheetOwnerType::LinkElement => "LinkElement",
            StyleSheetOwnerType::ImportRule => "ImportRule",
        }),
    );
    if let Some(id) = identifier.dom_element_unique_id {
        object.set("domElementUniqueId", Json::Integer(id));
    }
    if let Some(url) = &identifier.url {
        object.set("url", json_of_string(url));
    }
    object.set("ruleCount", json_of_length(identifier.rule_count));
    Json::Object(object)
}

/// The cssText of the rule that `path` leads to from `sheet`, as script reads it.
fn css_text(vm: &Vm, sheet: &NativeStyleSheet, path: &[usize]) -> Utf16String {
    let (&index, path) = path.split_first().expect("a path leads to a rule");
    let mut rule = CSSStyleSheet::of_native(vm, sheet).rule_list(vm).rule_at(vm, index);
    for &index in path {
        rule = rule
            .child_rules(vm)
            .expect("a path goes through rules with child rules")
            .rule_at(vm, index);
    }
    rule.serialized(vm)
}

fn json_of_rule(vm: &Vm, rule: &AppliedRule) -> Json {
    /// The type that stands for a style attribute, which is no rule of CSSOM.
    const STYLE_ATTRIBUTE: i64 = 100;

    let mut object = JsonObject::default();
    let mut matched_selector_indexes = Vec::new();
    match &rule.origin {
        AppliedRuleOrigin::StyleAttribute { css_text, .. } => {
            object.set("type", Json::Integer(STYLE_ATTRIBUTE));
            object.set("className", Json::Integer(STYLE_ATTRIBUTE));
            object.set("cssText", json_of_string(css_text));
        }
        AppliedRuleOrigin::StyleRule {
            sheet,
            path,
            rule_type,
            selectors,
            ..
        } => {
            let class_name = if *rule_type == NativeRuleType::Style {
                "CSSStyleRule"
            } else {
                "CSSNestedDeclarations"
            };
            object.set("type", Json::Integer(*rule_type as i64));
            object.set("className", Json::string(class_name));
            object.set(
                "selectors",
                Json::Array(
                    selectors
                        .iter()
                        .map(|selector| json_of_string(&selector.text))
                        .collect(),
                ),
            );
            object.set(
                "selectorsSpecificity",
                Json::Array(
                    selectors
                        .iter()
                        .map(|selector| Json::Integer(selector.specificity.into()))
                        .collect(),
                ),
            );
            matched_selector_indexes = (0..selectors.len())
                .filter(|&index| selectors[index].matches)
                .map(json_of_length)
                .collect();
            object.set("cssText", json_of_string(&css_text(vm, sheet, path)));
        }
    }
    object.set("authoredText", json_of_string(&rule.authored_text));
    object.set(
        "declarations",
        Json::Array(rule.declarations.iter().map(json_of_declaration).collect()),
    );
    match &rule.origin {
        AppliedRuleOrigin::StyleAttribute { node_id, .. } => {
            object.set("isSystem", Json::Boolean(false));
            object.set("nodeId", Json::Integer(*node_id));
        }
        AppliedRuleOrigin::StyleRule { sheet_identifier, .. } => {
            if let Some(identifier) = sheet_identifier {
                object.set("ruleId", json_of_style_sheet_identifier(identifier));
            }
        }
    }

    let mut entry = JsonObject::default();
    entry.set("rule", Json::Object(object));
    entry.set("isSystem", Json::Boolean(false));
    entry.set("matchedSelectorIndexes", Json::Array(matched_selector_indexes));
    match rule.inherited_node_id {
        Some(node_id) => entry.set("inheritedNodeId", Json::Integer(node_id)),
        None => entry.set("inherited", Json::Null),
    }
    Json::Object(entry)
}

/// Appends to the builder an array of the rules that apply to the element, or to a pseudo-element of it where
/// `is_pseudo_element` is set, whose style attribute declares `inline_declarations`.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_collect_devtools_applied_style_rules(
    element: &NodeCell,
    is_pseudo_element: bool,
    inline_declarations: Option<&NativeDeclarationBlock>,
    include_inherited: bool,
    include_user_agent_styles: bool,
    builder: &JsonBuilder,
) {
    let vm = Vm::of_this_thread();
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "the scopes that match the element, which is live, hold the sheets"
        )
    )]
    let rules = applied_rules(
        on_main_thread(),
        element,
        is_pseudo_element,
        inline_declarations,
        AppliedRulesOptions {
            include_inherited,
            include_user_agent_styles,
        },
    );
    Json::Array(rules.iter().map(|rule| json_of_rule(vm, rule)).collect()).append_to(builder);
}
