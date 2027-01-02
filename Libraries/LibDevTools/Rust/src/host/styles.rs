/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Style sheets, and the styles of a node.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::dom::NodeIdentifier;
use super::{HostRequest, InspectedTab, NodeId};
use crate::json::Object;

/// What `InspectedTab::inspect_dom_node()` can tell of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DomNodeProperty {
    /// An array with an entry for each rule. The "styleSheet" of its "rule" is a `StyleSheetIdentifier`.
    AppliedStyleRules,
    ComputedStyle,
    Layout,
    UsedFonts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StyleSheetType {
    StyleElement,
    LinkElement,
    ImportRule,
    UserAgent,
    UserStyle,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleSheetIdentifier {
    #[serde(rename = "type")]
    pub sheet_type: StyleSheetType,
    pub dom_element_unique_id: Option<NodeId>,
    pub url: Option<String>,
    #[serde(default)]
    pub rule_count: usize,
}

// NB: The number of rules does not tell style sheets apart, as script may change it.
impl PartialEq for StyleSheetIdentifier {
    fn eq(&self, other: &Self) -> bool {
        self.sheet_type == other.sheet_type
            && self.dom_element_unique_id == other.dom_element_unique_id
            && self.url == other.url
    }
}

impl Eq for StyleSheetIdentifier {}

impl InspectedTab {
    pub fn inspect_dom_node(
        &self,
        property: DomNodeProperty,
        node: NodeIdentifier,
        options: &Object,
        on_answer: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        self.request(
            HostRequest::InspectDomNode,
            &json!({
                "property": property,
                "nodeId": node.id,
                "pseudoElement": node.pseudo_element,
                "options": options,
            }),
            on_answer,
        );
    }

    pub fn retrieve_style_sheets(&self, on_answer: impl FnOnce(Result<Vec<StyleSheetIdentifier>, String>) + 'static) {
        self.request(HostRequest::RetrieveStyleSheets, &json!({}), on_answer);
    }

    pub fn retrieve_style_sheet_source(
        &self,
        style_sheet: &StyleSheetIdentifier,
        on_answer: impl FnOnce(Result<String, String>) + 'static,
    ) {
        self.request(HostRequest::RetrieveStyleSheetSource, &json!(style_sheet), on_answer);
    }
}
