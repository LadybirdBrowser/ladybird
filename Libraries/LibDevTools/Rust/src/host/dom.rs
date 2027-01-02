/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOM and accessibility trees, layouts, the highlight and the node picker.

use libwebcommon_rust::json::Members;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{HostCall, HostRequest, HostTopic, InspectedTab, NodeId, Subscription};
use crate::json::Object;
use crate::reply::error;

/// A node as a client can select it: a DOM node, or a pseudo-element of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeIdentifier {
    pub id: NodeId,
    /// The number of a `CSS::PseudoElement`, which only the host knows.
    pub pseudo_element: Option<u8>,
}

impl NodeIdentifier {
    pub fn of_dom_node(id: NodeId) -> Self {
        Self {
            id,
            pseudo_element: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NodePickerEventType {
    Hovered,
    Picked,
    Previewed,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodePickerEvent {
    #[serde(rename = "type")]
    pub event_type: NodePickerEventType,
    pub node_id: Option<NodeId>,
}

/// Why a request about the DOM or the style rules has no answer, with what the client is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestError {
    pub code: &'static str,
    pub message: String,
}

impl RequestError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn from_page(name: &str) -> Self {
        match name {
            "noSuchNode" => Self::new(error::UNKNOWN_ACTOR, "The page does not have this node any more"),
            "noSuchRule" => Self::new(error::WRONG_STATE, "The page does not have this rule any more"),
            "invalidSelector" => Self::new("invalidSelector", "Not a valid selector"),
            _ => Self::new(error::UNKNOWN_ERROR, "The page could not answer the request"),
        }
    }
}

/// What a client edits gives the node to select afterwards.
pub trait OnNodeEdited: FnOnce(Result<NodeId, String>) + 'static {}
impl<T: FnOnce(Result<NodeId, String>) + 'static> OnNodeEdited for T {}

impl InspectedTab {
    /// Lets the page answer a request about its DOM or its style rules.
    pub fn answer_request(&self, request: &Value, on_answer: impl FnOnce(Result<Object, RequestError>) + 'static) {
        self.request(
            HostRequest::AnswerRequest,
            request,
            move |answer: Result<Object, String>| {
                on_answer(match answer {
                    Ok(answer) => match answer.string("error") {
                        Some(name) => Err(RequestError::from_page(name)),
                        None => Ok(answer),
                    },
                    Err(message) => Err(RequestError::new(error::UNKNOWN_ERROR, message)),
                });
            },
        );
    }

    /// Tells of the changes to the DOM since the last ones.
    pub fn listen_for_dom_changes(&self, on_changes: impl Fn(Vec<Value>) + 'static) -> Subscription {
        self.subscribe(HostTopic::DomChanges, &json!({}), on_changes)
    }

    pub fn inspect_accessibility_tree(&self, on_answer: impl FnOnce(Result<Value, String>) + 'static) {
        self.request_tree(HostRequest::InspectAccessibilityTree, &json!({}), on_answer);
    }

    pub fn clear_inspected_dom_node(&self) {
        self.tell(HostCall::ClearInspectedDomNode, &json!({}));
    }

    /// Turns the node picker on, until the subscription is dropped.
    pub fn start_node_picker(&self, on_event: impl Fn(NodePickerEvent) + 'static) -> Subscription {
        self.subscribe(HostTopic::NodePicker, &json!({}), on_event)
    }

    /// Takes the highlight of the node picker away.
    pub fn clear_node_picker(&self) {
        self.tell(HostCall::ClearNodePicker, &json!({}));
    }

    pub fn inspect_grid_layouts(&self, root: NodeId, on_answer: impl FnOnce(Result<Vec<Value>, String>) + 'static) {
        self.request(HostRequest::InspectGridLayouts, &json!({ "nodeId": root }), on_answer);
    }

    pub fn inspect_current_grid(&self, node: NodeId, on_answer: impl FnOnce(Result<Option<Object>, String>) + 'static) {
        self.request(HostRequest::InspectCurrentGrid, &json!({ "nodeId": node }), on_answer);
    }

    pub fn inspect_current_flexbox(
        &self,
        node: NodeId,
        only_look_at_parents: bool,
        on_answer: impl FnOnce(Result<Option<Object>, String>) + 'static,
    ) {
        self.request(
            HostRequest::InspectCurrentFlexbox,
            &json!({ "nodeId": node, "onlyLookAtParents": only_look_at_parents }),
            on_answer,
        );
    }

    pub fn highlight_dom_node(&self, node: NodeIdentifier) {
        self.tell(
            HostCall::HighlightDomNode,
            &json!({ "nodeId": node.id, "pseudoElement": node.pseudo_element }),
        );
    }

    pub fn clear_highlighted_dom_node(&self) {
        self.tell(HostCall::ClearHighlightedDomNode, &json!({}));
    }

    pub fn highlight_flexbox(&self, node: NodeId, options: &Value) {
        self.tell(
            HostCall::HighlightFlexbox,
            &json!({ "nodeId": node, "options": options }),
        );
    }

    pub fn clear_flexbox_highlight(&self, node: NodeId) {
        self.tell(HostCall::ClearFlexboxHighlight, &json!({ "nodeId": node }));
    }

    pub fn highlight_grid(&self, node: NodeId, options: &Value) {
        self.tell(HostCall::HighlightGrid, &json!({ "nodeId": node, "options": options }));
    }

    pub fn clear_grid_highlight(&self, node: NodeId) {
        self.tell(HostCall::ClearGridHighlight, &json!({ "nodeId": node }));
    }

    pub fn get_dom_node_inner_html(&self, node: NodeId, on_answer: impl FnOnce(Result<String, String>) + 'static) {
        self.request(HostRequest::GetDomNodeInnerHtml, &json!({ "nodeId": node }), on_answer);
    }

    pub fn get_dom_node_outer_html(&self, node: NodeId, on_answer: impl FnOnce(Result<String, String>) + 'static) {
        self.request(HostRequest::GetDomNodeOuterHtml, &json!({ "nodeId": node }), on_answer);
    }

    pub fn set_dom_node_outer_html(&self, node: NodeId, html: &str, on_edited: impl OnNodeEdited) {
        self.request(
            HostRequest::SetDomNodeOuterHtml,
            &json!({ "nodeId": node, "html": html }),
            on_edited,
        );
    }

    pub fn set_dom_node_text(&self, node: NodeId, text: &str, on_edited: impl OnNodeEdited) {
        self.request(
            HostRequest::SetDomNodeText,
            &json!({ "nodeId": node, "text": text }),
            on_edited,
        );
    }

    pub fn set_dom_node_tag(&self, node: NodeId, tag: &str, on_edited: impl OnNodeEdited) {
        self.request(
            HostRequest::SetDomNodeTag,
            &json!({ "nodeId": node, "tag": tag }),
            on_edited,
        );
    }

    pub fn add_dom_node_attributes(&self, node: NodeId, attributes: &[Attribute], on_edited: impl OnNodeEdited) {
        self.request(
            HostRequest::AddDomNodeAttributes,
            &json!({ "nodeId": node, "attributes": attributes }),
            on_edited,
        );
    }

    /// Puts the attributes, if there are any, in place of the one of that name.
    pub fn replace_dom_node_attribute(
        &self,
        node: NodeId,
        name: &str,
        attributes: &[Attribute],
        on_edited: impl OnNodeEdited,
    ) {
        self.request(
            HostRequest::ReplaceDomNodeAttribute,
            &json!({ "nodeId": node, "name": name, "attributes": attributes }),
            on_edited,
        );
    }

    pub fn create_child_element(&self, node: NodeId, on_edited: impl OnNodeEdited) {
        self.request(HostRequest::CreateChildElement, &json!({ "nodeId": node }), on_edited);
    }

    /// Moves the node before the sibling, or to the end of the parent if there is none.
    pub fn insert_dom_node_before(
        &self,
        node: NodeId,
        parent: NodeId,
        sibling: Option<NodeId>,
        on_edited: impl OnNodeEdited,
    ) {
        self.request(
            HostRequest::InsertDomNodeBefore,
            &json!({ "nodeId": node, "parentNodeId": parent, "siblingNodeId": sibling }),
            on_edited,
        );
    }

    pub fn clone_dom_node(&self, node: NodeId, on_edited: impl OnNodeEdited) {
        self.request(HostRequest::CloneDomNode, &json!({ "nodeId": node }), on_edited);
    }

    pub fn remove_dom_node(&self, node: NodeId, on_edited: impl OnNodeEdited) {
        self.request(HostRequest::RemoveDomNode, &json!({ "nodeId": node }), on_edited);
    }

    /// Gives the absolute URL, as the document of the node, or else of the tab, resolves it.
    pub fn resolve_dom_node_url(
        &self,
        node: Option<NodeId>,
        url: &str,
        on_answer: impl FnOnce(Result<String, String>) + 'static,
    ) {
        self.request(
            HostRequest::ResolveDomNodeUrl,
            &json!({ "nodeId": node, "url": url }),
            on_answer,
        );
    }

    /// Tells of each node that the user asked to inspect from the page.
    pub fn listen_for_inspect_element_requests(&self, on_request: impl Fn(NodeId) + 'static) -> Subscription {
        self.subscribe(HostTopic::InspectElementRequests, &json!({}), on_request)
    }
}
