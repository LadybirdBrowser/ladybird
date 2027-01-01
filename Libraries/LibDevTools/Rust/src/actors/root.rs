/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;

use serde_json::{Value, json};

use super::device::DeviceActor;
use super::parent_accessibility::ParentAccessibilityActor;
use super::preference::PreferenceActor;
use super::process::ProcessActor;
use super::tab::TabActor;
use crate::actor::{Actor, ActorContext};
use crate::host::{TabDescription, ViewId};
use crate::json::Object;
use crate::reply::{Reply, Request, error};
use crate::session::Session;

/// The one actor whose name a client knows from the start.
pub const NAME: &str = "root";

// https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#the-root-actor
pub struct RootActor {
    context: Rc<ActorContext>,
    // https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#the-request-reply-notify-pattern
    // the root actor sends at most one "tabListChanged" notification after each "listTabs" request.
    has_sent_tab_list_changed_since_last_list_tabs_request: Cell<bool>,
}

impl RootActor {
    pub(crate) fn register(session: &Rc<Session>) -> Rc<Self> {
        let actor = session.register(NAME, None, |context| Self {
            context,
            has_sent_tab_list_changed_since_last_list_tabs_request: Cell::new(false),
        });
        actor.context.emit(json!({
            "applicationType": "browser",
            "traits": {
                "sources": true,
                "highlightable": true,
                "customHighlighters": true,
                "networkMonitor": true,
            },
        }));
        actor
    }

    fn tab_actor(&self, view: ViewId) -> Option<Rc<TabActor>> {
        self.context
            .actors::<TabActor>()
            .into_iter()
            .find(|actor| actor.tab().id() == view)
    }

    /// The actor of the tab, with what the tab shows now.
    fn updated_tab_actor(&self, description: TabDescription) -> Rc<TabActor> {
        match self.tab_actor(description.id) {
            Some(actor) => {
                actor.tab().set_description(description);
                actor
            }
            None => TabActor::register(&self.context, description),
        }
    }

    fn get_tab(&self, data: &Object, reply: Reply) {
        let Some(browser_id) = reply.required::<ViewId>(data, "browserId") else {
            return;
        };
        // NB: The client need not have asked for the tab list in this session, such as when it connects right to a tab
        //     that it knows from an earlier one.
        let actor = self.tab_actor(browser_id).or_else(|| {
            let tabs = self.context.browser().tab_list().ok()?;
            let description = tabs.into_iter().find(|tab| tab.id == browser_id)?;
            Some(TabActor::register(&self.context, description))
        });
        let mut response = Object::new();
        if let Some(actor) = actor {
            response.insert("tab".to_owned(), actor.serialize_description().into());
        }
        reply.send(response);
    }

    /// Whether the client may hear of processes. A session for one tab may not, as that is about the whole browser.
    fn may_list_processes(&self) -> bool {
        !self.context.browser().is_limited_to_one_tab()
    }
}

impl Actor for RootActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "connect" => reply.done(),
            "getRoot" => {
                let mut response = Object::new();
                response.insert("selected".to_owned(), 0.into());
                let mut insert = |key: &str, name: Option<String>| {
                    if let Some(name) = name {
                        response.insert(key.to_owned(), name.into());
                    }
                };
                insert("deviceActor", self.name_of_first::<DeviceActor>());
                insert(
                    "parentAccessibilityActor",
                    self.name_of_first::<ParentAccessibilityActor>(),
                );
                insert("preferenceActor", self.name_of_first::<PreferenceActor>());
                reply.send(response);
            }
            "getProcess" | "listProcesses" if !self.may_list_processes() => {
                reply.fail(error::NOT_ALLOWED, "Not available for a single tab");
            }
            "getProcess" => {
                let Some(id) = reply.required::<u64>(&data, "id") else {
                    return;
                };
                let mut response = Object::new();
                let processes = self.context.actors::<ProcessActor>();
                if let Some(process) = processes.iter().find(|process| process.id() == id) {
                    response.insert("processDescriptor".to_owned(), process.serialize_description().into());
                }
                reply.send(response);
            }
            "getTab" => self.get_tab(&data, reply),
            "listAddons" => reply.send(json!({ "addons": [] })),
            "listProcesses" => {
                let processes: Vec<Value> = self
                    .context
                    .actors::<ProcessActor>()
                    .iter()
                    .map(|process| process.serialize_description().into())
                    .collect();
                reply.send(json!({ "processes": processes }));
            }
            "listServiceWorkerRegistrations" => reply.send(json!({ "registrations": [] })),
            "listTabs" => {
                self.has_sent_tab_list_changed_since_last_list_tabs_request.set(false);
                let tabs: Vec<Value> = self
                    .context
                    .browser()
                    .tab_list()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|tab| self.updated_tab_actor(tab).serialize_description().into())
                    .collect();
                reply.send(json!({ "tabs": tabs }));
            }
            "listWorkers" => reply.send(json!({ "workers": [] })),
            _ => reply.unrecognized(&kind),
        }
    }
}

impl RootActor {
    fn name_of_first<T: Actor>(&self) -> Option<String> {
        let actors = self.context.actors::<T>();
        actors.first().map(|actor| actor.context().name().to_owned())
    }
}

/// Brings the actors of tabs up to date, and tells the client once that there is a new list to ask for.
pub(crate) fn refresh_tab_list(session: &Rc<Session>) {
    let Some(root) = session.actor::<RootActor>(NAME) else {
        return;
    };
    // NB: A tab that crashed is not available, but still there.
    let Ok(mut open_tabs) = root.context.browser().tab_list() else {
        return;
    };
    for actor in session.actors::<TabActor>() {
        match open_tabs.iter().position(|tab| tab.id == actor.tab().id()) {
            Some(index) => actor.tab().set_description(open_tabs.swap_remove(index)),
            None => session.unregister_now(actor.context()),
        }
    }
    if !root
        .has_sent_tab_list_changed_since_last_list_tabs_request
        .replace(true)
    {
        root.context.emit(json!({ "type": "tabListChanged" }));
    }
}

/// Unregisters the actor of a tab that is gone.
pub(crate) fn forget_tab(session: &Rc<Session>, view: ViewId) {
    for actor in session.actors::<TabActor>() {
        if actor.tab().id() == view {
            session.unregister_now(actor.context());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::scope::Scope;

    #[test]
    fn the_root_greets_and_names_the_global_actors() {
        let bench = TestBench::new();
        let client = bench.open_without_greeting_check(Scope::AllTabs);
        assert_eq!(
            client.take_packets(),
            [json!({
                "applicationType": "browser",
                "traits": {
                    "sources": true, "highlightable": true, "customHighlighters": true, "networkMonitor": true,
                },
                "from": "root",
            })]
        );
        assert_eq!(
            client.request(json!({ "to": "root", "type": "connect" })),
            json!({ "from": "root" })
        );
        let root = client.request(json!({ "to": "root", "type": "getRoot" }));
        assert_eq!(root["selected"], 0);
        for (key, base_name) in [
            ("deviceActor", "device"),
            ("parentAccessibilityActor", "parent-accessibility"),
            ("preferenceActor", "preference"),
        ] {
            let name = root[key].as_str().unwrap();
            assert!(name.starts_with("server") && name.contains(base_name), "{name}");
            assert!(bench.server.has_actor(client.id(), name));
        }
    }

    #[test]
    fn empty_lists_and_processes() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        for (kind, key) in [
            ("listAddons", "addons"),
            ("listServiceWorkerRegistrations", "registrations"),
            ("listWorkers", "workers"),
        ] {
            assert_eq!(
                client.request(json!({ "to": "root", "type": kind })),
                json!({ key: [], "from": "root" })
            );
        }
        let processes = client.request(json!({ "to": "root", "type": "listProcesses" }));
        let process = &processes["processes"][0];
        assert_eq!(
            *process,
            json!({
                "actor": process["actor"],
                "id": 0,
                "isParent": true,
                "isWindowlessParent": false,
                "traits": { "watcher": true, "supportsReloadDescriptor": true },
            })
        );
        assert_eq!(
            client.request(json!({ "to": "root", "type": "getProcess", "id": 0 }))["processDescriptor"],
            *process
        );
        assert_eq!(
            client.request(json!({ "to": "root", "type": "getProcess", "id": 9 })),
            json!({ "from": "root" })
        );
        assert_eq!(
            client.request(json!({ "to": "root", "type": "getProcess" })),
            json!({ "error": "missingParameter", "message": "Missing parameter: 'id'", "from": "root" })
        );
        assert_eq!(
            client.request(json!({ "to": process["actor"], "type": "x" }))["error"],
            "unrecognizedPacketType"
        );
    }

    #[test]
    fn tabs_keep_their_actors() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let list = || client.request(json!({ "to": "root", "type": "listTabs" }))["tabs"].clone();
        let tab = list()[0].clone();
        assert_eq!(
            tab,
            json!({
                "actor": tab["actor"],
                "title": "Example",
                "url": "https://example.com/",
                "browserId": TAB,
                "browsingContextID": TAB,
                "outerWindowID": TAB,
                "traits": { "watcher": true, "supportsReloadDescriptor": true, "supportsNavigation": true },
            })
        );
        bench.host.set_url(TAB, "https://example.com/next");
        let renamed = list()[0].clone();
        assert_eq!(renamed["actor"], tab["actor"]);
        assert_eq!(renamed["url"], "https://example.com/next");
        let by_id = client.request(json!({ "to": "root", "type": "getTab", "browserId": TAB }));
        assert_eq!(by_id["tab"]["actor"], tab["actor"]);
        assert_eq!(
            client.request(json!({ "to": "root", "type": "getTab", "browserId": 99 })),
            json!({ "from": "root" })
        );
    }

    #[test]
    fn a_change_of_the_tab_list_is_told_once_for_each_list() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let tab = client.request(json!({ "to": "root", "type": "listTabs" }))["tabs"][0]["actor"].clone();
        bench.server.refresh_tab_list();
        bench.server.refresh_tab_list();
        let changed = [json!({ "type": "tabListChanged", "from": "root" })];
        assert_eq!(client.take_packets(), changed);

        client.request(json!({ "to": "root", "type": "listTabs" }));
        bench.host.tabs.borrow_mut().clear();
        bench.server.refresh_tab_list();
        assert_eq!(client.take_packets(), changed);
        assert!(!bench.server.has_actor(client.id(), tab.as_str().unwrap()));
    }

    #[test]
    fn a_tab_that_crashed_keeps_its_actor() {
        let bench = TestBench::new();
        let client = bench.open(Scope::OneTab(TAB));
        let tab = client.tab_actor(TAB);
        bench.host.target_processes.borrow_mut().insert(TAB, None);
        bench.server.refresh_tab_list();
        assert!(bench.server.has_actor(client.id(), &tab));
        assert_eq!(client.close_reason(), None);
    }

    #[test]
    fn a_session_for_one_tab_sees_no_other() {
        let bench = TestBench::new();
        bench.host.add_tab(2, "https://other.example/");
        let client = bench.open(Scope::OneTab(TAB));
        let tabs = client.request(json!({ "to": "root", "type": "listTabs" }));
        assert_eq!(tabs["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(tabs["tabs"][0]["browserId"], TAB);
        assert_eq!(
            client.request(json!({ "to": "root", "type": "getTab", "browserId": 2 })),
            json!({ "from": "root" })
        );
        for kind in ["listProcesses", "getProcess"] {
            let reply = client.request(json!({ "to": "root", "type": kind, "id": 0 }));
            assert_eq!(reply["error"], error::NOT_ALLOWED);
        }
    }
}
