/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rules that apply to an element, its computed style, its box and its fonts, in the form the DevTools protocol
//! describes them in.

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixels;
use libjs_rust::api::Vm;
use libweb_rust::NativeRuleType;
use libweb_rust::applied_rules::{
    AppliedDeclaration, AppliedRule, AppliedRuleOrigin, AppliedRulesOptions, StyleSheetIdentifier, StyleSheetOwnerType,
    applied_rules,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::inspected_style::{
    ComputedProperty, InspectedBox, InspectedLayout, UsedFont, inspected_computed_style, inspected_layout,
    prepare_to_inspect, used_fonts,
};

use super::css_rule::{AnyCSSRule, on_main_thread};
use super::devtools_requests::rule_at_path;
use crate::webdriver::json::{Json, JsonBuilder, JsonObject};

fn json_of_string(string: &Utf16String) -> Json {
    Json::String(String::from_utf16_lossy(&string.to_utf16()).into_bytes())
}

fn json_of_length(length: usize) -> Json {
    Json::Integer(i64::try_from(length).expect("a length fits"))
}

fn json_of_identity(identity: u64) -> Json {
    Json::Integer(i64::try_from(identity).expect("identities count up from 1"))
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

/// Whether what tells of a rule has what names it in a request to edit it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TellIdentity {
    No,
    Yes,
}

fn json_of_rule(vm: &Vm, rule: &AppliedRule, tell_identity: TellIdentity) -> Json {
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
            identity,
            source_position,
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
            let css_rule = rule_at_path(vm, sheet, path);
            object.set("cssText", json_of_string(&css_rule.serialized(vm)));
            if let AnyCSSRule::CSSStyleRule(style_rule) = css_rule {
                object.set("selectorText", json_of_string(&style_rule.serialized_selector_text()));
            }
            if let Some((line, column)) = source_position {
                object.set("line", Json::Integer(i64::from(*line) + 1));
                object.set("column", Json::Integer(i64::from(*column) + 1));
            }
            if tell_identity == TellIdentity::Yes
                && let Some(identity) = identity
            {
                let mut json = JsonObject::default();
                json.set("sheet", json_of_identity(identity.sheet));
                json.set("rule", json_of_identity(identity.rule));
                object.set("identity", Json::Object(json));
            }
        }
    }
    let is_system = matches!(
        rule.origin,
        AppliedRuleOrigin::StyleRule {
            is_user_agent_rule: true,
            ..
        }
    );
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
                object.set("styleSheet", json_of_style_sheet_identifier(identifier));
            }
        }
    }

    let mut entry = JsonObject::default();
    entry.set("rule", Json::Object(object));
    entry.set("isSystem", Json::Boolean(is_system));
    entry.set("matchedSelectorIndexes", Json::Array(matched_selector_indexes));
    match rule.inherited_node_id {
        Some(node_id) => entry.set("inheritedNodeId", Json::Integer(node_id)),
        None => entry.set("inherited", Json::Null),
    }
    Json::Object(entry)
}

fn json_of_applied_rules(
    element: &NodeCell,
    pseudo_element: Option<u8>,
    options: AppliedRulesOptions,
    tell_identity: TellIdentity,
) -> Json {
    let vm = Vm::of_this_thread();
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "the scopes that match the element, which is live, hold the sheets"
        )
    )]
    let rules = applied_rules(on_main_thread(), element, pseudo_element, options);
    Json::Array(rules.iter().map(|rule| json_of_rule(vm, rule, tell_identity)).collect())
}

fn json_of_properties(properties: Vec<ComputedProperty>) -> JsonObject {
    // NB: No two properties have the same name.
    JsonObject(
        properties
            .into_iter()
            .map(|(name, value)| (name.into_bytes(), Json::String(value.into_bytes())))
            .collect(),
    )
}

fn json_of_box(inspected: InspectedBox) -> Json {
    let mut object = JsonObject::default();
    let mut set = |key: &str, value: CssPixels| object.set(key, Json::Number(value.to_double()));
    set("width", inspected.content_width);
    set("height", inspected.content_height);
    for (prefix, suffix, sides) in [
        ("padding", "", &inspected.padding),
        ("margin", "", &inspected.margin),
        ("border", "-width", &inspected.border),
    ] {
        set(&format!("{prefix}-top{suffix}"), sides.top);
        set(&format!("{prefix}-right{suffix}"), sides.right);
        set(&format!("{prefix}-bottom{suffix}"), sides.bottom);
        set(&format!("{prefix}-left{suffix}"), sides.left);
    }
    object.0.extend(json_of_properties(inspected.properties).0);
    Json::Object(object)
}

fn json_of_font(font: UsedFont) -> Json {
    let mut object = JsonObject::default();
    object.set("name", Json::String(font.family.into_bytes()));
    object.set("size", Json::Number(font.point_size.into()));
    object.set("weight", Json::Integer(font.weight.into()));
    Json::Object(object)
}

/// What DevTools asks about an element: `WebView::DOMNodeProperties::Type` of C++.
#[derive(Clone, Copy)]
#[repr(u32)]
#[expect(dead_code, reason = "C++ makes the values")]
pub enum InspectedProperties {
    AppliedStyleRules,
    ComputedStyle,
    Layout,
    UsedFonts,
}

/// Appends to the builder what is asked about the element, or about its pseudo-element unless that is u8::MAX: null for
/// one without what is asked. Each style rule has what names it in a request to edit it, see devtools_requests.rs, where
/// `tell_identity` is set.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_inspect_element(
    element: &NodeCell,
    pseudo_element: u32,
    asked: InspectedProperties,
    include_inherited_rules: bool,
    include_user_agent_rules: bool,
    tell_identity: bool,
    builder: &JsonBuilder,
) {
    let pseudo_element = u8::try_from(pseudo_element)
        .ok()
        .filter(|&pseudo_element| pseudo_element != u8::MAX);
    let cx = on_main_thread();
    let json = if !prepare_to_inspect(cx, element, pseudo_element) {
        Json::Null
    } else {
        match asked {
            InspectedProperties::AppliedStyleRules => json_of_applied_rules(
                element,
                pseudo_element,
                AppliedRulesOptions {
                    include_inherited: include_inherited_rules,
                    include_user_agent_styles: include_user_agent_rules,
                },
                if tell_identity {
                    TellIdentity::Yes
                } else {
                    TellIdentity::No
                },
            ),
            InspectedProperties::ComputedStyle => inspected_computed_style(cx, element, pseudo_element)
                .map_or(Json::Null, |properties| Json::Object(json_of_properties(properties))),
            // Nodes without layout (aka non-visible nodes) do not have box metrics, but DevTools can still ask for
            // their style rules and computed properties.
            InspectedProperties::Layout => match inspected_layout(cx, element, pseudo_element) {
                None => Json::Null,
                Some(InspectedLayout::NoBox) => Json::Object(JsonObject::default()),
                Some(InspectedLayout::Box(inspected)) => json_of_box(inspected),
            },
            InspectedProperties::UsedFonts => Json::Array(
                used_fonts(cx, element, pseudo_element)
                    .into_iter()
                    .map(json_of_font)
                    .collect(),
            ),
        }
    };
    json.append_to(builder);
}
