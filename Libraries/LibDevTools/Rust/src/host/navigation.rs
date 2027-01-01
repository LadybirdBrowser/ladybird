/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{HostCall, HostTopic, InspectedTab, Subscription};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum NavigationEvent {
    Started { url: String },
    Finished { url: String, title: String },
}

impl InspectedTab {
    /// Goes to what the user typed, which may be a search.
    pub fn navigate(&self, url: &str) {
        self.tell(HostCall::NavigateTab, &json!({ "url": url }));
    }

    pub fn reload(&self, bypass_cache: bool) {
        self.tell(HostCall::ReloadTab, &json!({ "bypassCache": bypass_cache }));
    }

    pub fn traverse_the_history_by_delta(&self, delta: i32) {
        self.tell(HostCall::TraverseHistory, &json!({ "delta": delta }));
    }

    pub fn listen_for_navigation_events(&self, on_event: impl Fn(NavigationEvent) + 'static) -> Subscription {
        self.subscribe(HostTopic::NavigationEvents, &json!({}), on_event)
    }
}
