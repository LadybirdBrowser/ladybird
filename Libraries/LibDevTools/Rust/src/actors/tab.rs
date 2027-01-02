/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use super::watcher::WatcherActor;
use crate::actor::{Actor, ActorContext, ActorSlot};
use crate::host::{InspectedTab, TabDescription};
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request, error};
use crate::session::Claim;

/// A tab, as the client sees it before it inspects it.
pub struct TabActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    watcher: ActorSlot<WatcherActor>,
    /// The session inspects the tab. Closing the watcher does not end this, as the client may go on with the same tab.
    claim: RefCell<Option<Claim>>,
}

impl TabActor {
    pub fn register(parent: &Rc<ActorContext>, description: TabDescription) -> Rc<Self> {
        parent.register_child("tab", |context| Self {
            tab: InspectedTab::new(context.session().clone(), description),
            context,
            watcher: ActorSlot::default(),
            claim: RefCell::default(),
        })
    }

    pub fn tab(&self) -> &InspectedTab {
        &self.tab
    }

    pub fn serialize_description(&self) -> Object {
        // FIXME: We are using the tab's ID multiple times here. This is likely not correct, as both Firefox and Servo
        //        provide different IDs for browserId, browsingContextID, and outerWindowID.
        let id = self.tab.id();
        json!({
            "actor": self.context.name(),
            "title": self.tab.title(),
            "url": self.tab.url(),
            "browserId": id,
            "browsingContextID": id,
            "outerWindowID": id,
            "traits": {
                "watcher": true,
                "supportsReloadDescriptor": true,
                "supportsNavigation": true,
            },
        })
        .into_object()
    }

    fn get_watcher(&self, reply: Reply) {
        if self.claim.borrow().is_none() {
            let Some(claim) = self.context.claim(self.tab.id()) else {
                reply.fail(error::TAB_IN_USE, "Another client uses this tab");
                return;
            };
            self.claim.replace(Some(claim));
        }
        let watcher = self
            .watcher
            .get_or_register(|| WatcherActor::register(&self.context, &self.tab));
        reply.send(json!({
            "actor": watcher.context().name(),
            "traits": watcher.serialize_description(),
        }));
    }
}

impl Actor for TabActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            // FIXME: Firefox DevTools wants a favicon URL here, but supplying a URL seems to prevent this tab from
            //        being listed on the about:debugging page. Both Servo and Firefox itself supply `null` here.
            "getFavicon" => reply.send(json!({ "favicon": Value::Null })),
            "getWatcher" => self.get_watcher(reply),
            "reloadDescriptor" => {
                self.tab.reload(data.bool("bypassCache").unwrap_or(false));
                reply.done();
            }
            // NB: The user types where to go into the address bar. Nothing in the tools for one tab asks for this.
            "navigateTo" if self.context.browser().is_limited_to_one_tab() => {
                reply.fail(error::NOT_ALLOWED, "Not available for a single tab");
            }
            "navigateTo" => {
                let Some(url) = reply.required::<&str>(&data, "url") else {
                    return;
                };
                self.tab.navigate(url);
                reply.done();
            }
            "goBack" => {
                self.tab.traverse_the_history_by_delta(-1);
                reply.done();
            }
            "goForward" => {
                self.tab.traverse_the_history_by_delta(1);
                reply.done();
            }
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        // NB: Another session may be at the tab if this one is not, and would lose its own selection.
        if self.claim.borrow().is_some() {
            self.tab.reset_selected_node();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::host::HostCall;
    use crate::scope::Scope;

    #[test]
    fn navigation_goes_to_the_host() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let tab = client.tab_actor(TAB);
        let request = |packet: Value| {
            let mut packet = packet;
            packet["to"] = tab.clone().into();
            client.request(packet)
        };
        let done = json!({ "from": tab });
        bench.host.take_calls();
        assert_eq!(
            request(json!({ "type": "reloadDescriptor", "bypassCache": true })),
            done
        );
        assert_eq!(request(json!({ "type": "reloadDescriptor" })), done);
        assert_eq!(request(json!({ "type": "navigateTo", "url": "example.org" })), done);
        assert_eq!(request(json!({ "type": "goBack" })), done);
        assert_eq!(request(json!({ "type": "goForward" })), done);
        assert_eq!(
            bench.host.take_calls(),
            [
                (HostCall::ReloadTab, TAB, json!({ "bypassCache": true })),
                (HostCall::ReloadTab, TAB, json!({ "bypassCache": false })),
                (HostCall::NavigateTab, TAB, json!({ "url": "example.org" })),
                (HostCall::TraverseHistory, TAB, json!({ "delta": -1 })),
                (HostCall::TraverseHistory, TAB, json!({ "delta": 1 })),
            ]
        );
        assert_eq!(request(json!({ "type": "navigateTo" }))["error"], "missingParameter");
        assert_eq!(
            request(json!({ "type": "getFavicon" })),
            json!({ "favicon": null, "from": tab })
        );
    }

    #[test]
    fn a_session_for_one_tab_does_not_navigate_it() {
        let bench = TestBench::new();
        let client = bench.open(Scope::OneTab(TAB));
        let tab = client.tab_actor(TAB);
        let reply = client.request(json!({ "to": tab, "type": "navigateTo", "url": "about:settings" }));
        assert_eq!(reply["error"], error::NOT_ALLOWED);
        assert!(
            !bench
                .host
                .take_calls()
                .iter()
                .any(|call| call.0 == HostCall::NavigateTab)
        );
    }

    #[test]
    fn the_watcher_stays_the_same() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let tab = client.tab_actor(TAB);
        let watcher = client.request(json!({ "to": tab, "type": "getWatcher" }));
        assert!(watcher["actor"].as_str().unwrap().contains("watcher"));
        assert!(watcher["traits"].is_object());
        assert_eq!(client.request(json!({ "to": tab, "type": "getWatcher" })), watcher);
    }

    #[test]
    fn only_the_session_at_the_tab_resets_its_selection() {
        let bench = TestBench::new();
        let owner = bench.open(Scope::AllTabs);
        let other = bench.open(Scope::AllTabs);
        owner.watcher_actor(TAB);
        other.tab_actor(TAB);
        bench.host.take_calls();
        other.close();
        assert_eq!(bench.host.take_calls(), []);
        owner.close();
        assert_eq!(
            bench.host.take_calls(),
            [
                (HostCall::ClearHighlightedDomNode, TAB, json!({})),
                (HostCall::ClearInspectedDomNode, TAB, json!({})),
            ]
        );
    }
}
