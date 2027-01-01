/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scripts of the page, and the documents that hold them.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{HostRequest, HostTopic, InspectedTab, NodeId, Subscription};

/// `Web::HTML::ScriptRegistryIdentifier`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceIdentifier {
    pub document_id: NodeId,
    pub script_id: u64,
}

/// `Web::HTML::ScriptRegistryDescription`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceDescription {
    pub id: SourceIdentifier,
    pub url: Option<String>,
    pub display_url: String,
    pub introduction_type: String,
    pub content_type: String,
    pub is_inline_source: bool,
    pub source_start_line: u32,
    pub source_start_column: u32,
    /// In UTF-16 code units.
    pub source_length: usize,
}

/// `Web::HTML::ScriptRegistryContent`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceContent {
    pub content_type: String,
    pub text: String,
}

impl InspectedTab {
    pub fn retrieve_sources(&self, on_answer: impl FnOnce(Result<Vec<SourceDescription>, String>) + 'static) {
        self.request(HostRequest::RetrieveSources, &json!({}), on_answer);
    }

    pub fn retrieve_source(
        &self,
        source: SourceIdentifier,
        on_answer: impl FnOnce(Result<SourceContent, String>) + 'static,
    ) {
        self.request(HostRequest::RetrieveSource, &json!(source), on_answer);
    }

    /// Tells of each source that the page gets from now on.
    pub fn listen_for_sources(&self, on_source: impl Fn(SourceDescription) + 'static) -> Subscription {
        self.subscribe(HostTopic::Sources, &json!({}), on_source)
    }
}
