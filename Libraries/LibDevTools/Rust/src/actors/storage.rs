/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, weak_callback};
use crate::host::storage::{HOST_NOT_AVAILABLE, StorageChange, StorageChangeType, StorageEndpoint, StorageItem};
use crate::host::{InspectedTab, Subscription};
use crate::json::Object;
use crate::reply::{Reply, Request, error};
use crate::storage_helpers::{
    StorageFieldType, announced_hosts, announced_storage_host, define_storage_field, is_requested_name,
    storage_resource, store_objects_page, string_from_devtools_value, to_storage_operation_result,
};

/// The local or the session storage of the tab.
pub struct StorageActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    endpoint: StorageEndpoint,
    changes: RefCell<Subscription>,
}

impl StorageActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, endpoint: StorageEndpoint) -> Rc<Self> {
        let actor = parent.register_child("storage", |context| Self {
            context,
            tab: tab.clone(),
            endpoint,
            changes: RefCell::default(),
        });
        let changes = tab.listen_for_storage_changes(weak_callback(&actor, |actor, change| {
            actor.on_storage_changed(&change);
        }));
        drop(actor.changes.replace(changes));
        actor
    }

    fn resource_key(&self) -> &'static str {
        match self.endpoint {
            StorageEndpoint::LocalStorage => "localStorage",
            StorageEndpoint::SessionStorage => "sessionStorage",
        }
    }

    /// The form of the resource of the endpoint, "local-storage" or "session-storage".
    pub fn serialize_storage(&self) -> Object {
        storage_resource(
            &self.context,
            &self.tab,
            self.resource_key(),
            self.resource_key(),
            announced_hosts(&self.tab),
            json!({
                "supportsAddItem": true,
                "supportsRemoveAll": true,
                "supportsRemoveAllSessionCookies": false,
                "supportsRemoveItem": true,
            }),
        )
    }

    fn is_host_available(&self, host: &str) -> bool {
        announced_storage_host(&self.tab).as_deref() == Some(host)
    }

    fn get_store_objects(&self, data: Object, reply: Reply) {
        let Some(host) = reply.required::<&str>(&data, "host").map(str::to_owned) else {
            return;
        };
        let tab = self.tab.clone();
        self.tab.inspect_storage(self.endpoint, move |items| {
            let mut items: Vec<StorageItem> = match items {
                Ok(items) => items,
                Err(message) => {
                    reply.fail("storageError", &message);
                    return;
                }
            };
            // NB: The items are those of the page that the tab shows, whatever the client asked for.
            if tab.storage_host() != Some(host) {
                items.clear();
            }
            items.retain(|item| is_requested_name(&data, &item.name));
            items.sort_by(|left, right| left.name.cmp(&right.name));
            reply.send(store_objects_page(&data, &items, |item| json!(item)));
        });
    }

    fn edit_item(&self, data: &Object, reply: Reply) {
        let Some(edit) = reply.required::<&Object>(data, "data") else {
            return;
        };
        let Some(host) = reply.required::<&str>(edit, "host") else {
            return;
        };
        if !self.is_host_available(host) {
            reply.send(to_storage_operation_result::<()>(&Err(HOST_NOT_AVAILABLE.to_owned())));
            return;
        }
        let Some(field) = reply.required::<&str>(edit, "field") else {
            return;
        };
        let Some(items) = reply.required::<&Object>(edit, "items") else {
            return;
        };
        let Some(key) = items.string("name") else {
            reply.fail(error::MISSING_PARAMETER, "Missing parameter: 'items.name'");
            return;
        };
        let Some(value) = items.get("value") else {
            reply.fail(error::MISSING_PARAMETER, "Missing parameter: 'items.value'");
            return;
        };
        let old_key = if field == "name" {
            let Some(old_key) = reply.required::<&Value>(edit, "oldValue") else {
                return;
            };
            Some(old_key)
        } else {
            None
        };
        reply.send(to_storage_operation_result(&self.set_item(host, old_key, key, value)));
    }

    /// Stores the item, in place of that with the old key if there is one.
    fn set_item(&self, host: &str, old_key: Option<&Value>, key: &str, value: &Value) -> Result<(), String> {
        let value = string_from_devtools_value(value).ok_or("Missing storage value")?;
        let old_key = match old_key {
            Some(old_key) => Some(string_from_devtools_value(old_key).ok_or("Missing old storage key")?),
            None => None,
        };
        let Some(old_key) = old_key.filter(|old_key| old_key != key) else {
            self.tab.set_storage_item(self.endpoint, host, key, &value)?;
            return Ok(());
        };
        let old_value = self.tab.remove_storage_item(self.endpoint, host, &old_key)?;
        if let Err(message) = self.tab.set_storage_item(self.endpoint, host, key, &value) {
            if let Some(old_value) = old_value {
                let _ = self.tab.set_storage_item(self.endpoint, host, &old_key, &old_value);
            }
            return Err(message);
        }
        Ok(())
    }

    fn add_item(&self, data: &Object, reply: Reply) {
        let Some(key) = reply.required::<&str>(data, "guid") else {
            return;
        };
        let add = || {
            let host = match data.string("host") {
                Some(host) => host.to_owned(),
                None => announced_storage_host(&self.tab).ok_or("No storage host is available for this page")?,
            };
            self.tab.set_storage_item(self.endpoint, &host, key, "value")
        };
        reply.send(to_storage_operation_result(&add()));
    }

    fn remove_item(&self, data: &Object, reply: Reply) {
        let Some(host) = reply.required::<&str>(data, "host") else {
            return;
        };
        let Some(key) = reply.required::<&str>(data, "name") else {
            return;
        };
        if !self.is_host_available(host) {
            reply.done();
            return;
        }
        send_removal_result(reply, self.tab.remove_storage_item(self.endpoint, host, key));
    }

    fn remove_all(&self, data: &Object, reply: Reply) {
        let Some(host) = reply.required::<&str>(data, "host") else {
            return;
        };
        if !self.is_host_available(host) {
            reply.done();
            return;
        }
        send_removal_result(reply, self.tab.clear_storage(self.endpoint, host));
    }

    fn on_storage_changed(&self, change: &StorageChange) {
        if change.endpoint != self.endpoint || !self.is_host_available(&change.host) {
            return;
        }
        let host = change.host.as_str();
        let kind = match change.change_type {
            StorageChangeType::Added => "added",
            StorageChangeType::Changed => "changed",
            StorageChangeType::Deleted => "deleted",
            StorageChangeType::Cleared => {
                self.context.emit(json!({
                    "type": "storesCleared",
                    "data": { "clearedHostsOrPaths": [host] },
                }));
                return;
            }
        };
        if let Some(key) = &change.key {
            self.context.emit(json!({
                "type": "storesUpdate",
                "data": { (kind): { (self.resource_key()): { (host): [key] } } },
            }));
        }
    }
}

/// A removal only has something to say if it failed.
fn send_removal_result<T>(reply: Reply, result: Result<T, String>) {
    if result.is_ok() {
        reply.done();
    } else {
        reply.send(to_storage_operation_result(&result));
    }
}

impl Actor for StorageActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getFields" => reply.send(json!({
                "value": [
                    define_storage_field("name", StorageFieldType::Mutable),
                    define_storage_field("value", StorageFieldType::Mutable),
                ],
            })),
            "getStoreObjects" => self.get_store_objects(data, reply),
            "editItem" => self.edit_item(&data, reply),
            "addItem" => self.add_item(&data, reply),
            "removeItem" => self.remove_item(&data, reply),
            "removeAll" => self.remove_all(&data, reply),
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        drop(self.changes.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::{HostCall, HostRequest, HostTopic};
    use crate::scope::Scope;

    const HOST: &str = "https://example.com";
    const OTHER_HOST: &str = "https://other.example";

    struct Fixture {
        bench: TestBench,
        client: TestClient,
        actor: Rc<StorageActor>,
    }

    impl Fixture {
        fn new() -> Self {
            let bench = TestBench::new();
            let client = bench.open(Scope::OneTab(TAB));
            let tab = client.inspected_tab(TAB);
            let actor = StorageActor::register(&client.context(), &tab, StorageEndpoint::LocalStorage);
            Self { bench, client, actor }
        }

        #[track_caller]
        fn request(&self, kind: &str, parameters: Value) -> Value {
            let mut packet = json!({ "to": self.actor.context.name(), "type": kind });
            for (name, value) in parameters.as_object().unwrap() {
                packet[name] = value.clone();
            }
            self.client.request(packet)
        }

        /// The names of the calls since the last time, with the key and the value of each.
        fn calls(&self) -> Vec<(HostCall, Value, Value)> {
            let calls = self.bench.host.take_calls().into_iter();
            calls
                .map(|(call, _, arguments)| {
                    assert_eq!(arguments["endpoint"], "localStorage");
                    assert_eq!(arguments["host"], HOST);
                    (call, arguments["key"].clone(), arguments["value"].clone())
                })
                .collect()
        }
    }

    #[test]
    fn the_resource_has_the_form_of_the_client() {
        let fixture = Fixture::new();
        assert_eq!(
            Value::Object(fixture.actor.serialize_storage()).to_string(),
            json!({
                "actor": fixture.actor.context.name(),
                "browsingContextID": TAB,
                "innerWindowId": 1,
                "resourceId": "localStorage-1",
                "hosts": { (HOST): [] },
                "resourceKey": "localStorage",
                "traits": {
                    "supportsAddItem": true,
                    "supportsRemoveAll": true,
                    "supportsRemoveAllSessionCookies": false,
                    "supportsRemoveItem": true,
                },
            })
            .to_string()
        );
    }

    #[test]
    fn items_come_sorted_for_the_host_of_the_tab_alone() {
        let fixture = Fixture::new();
        let items = json!([{ "name": "beta", "value": "two" }, { "name": "alpha", "value": "one" }]);
        fixture.bench.host.set_answer(HostRequest::InspectStorage, Ok(items));
        let objects = |parameters: Value| fixture.request("getStoreObjects", parameters);
        assert_eq!(
            objects(json!({ "host": HOST, "names": null, "options": {} })),
            json!({
                "offset": 0,
                "total": 2,
                "data": [{ "name": "alpha", "value": "one" }, { "name": "beta", "value": "two" }],
                "from": fixture.actor.context.name(),
            })
        );
        assert_eq!(
            objects(json!({ "host": HOST, "names": ["beta"] }))["data"][0]["name"],
            "beta"
        );
        assert_eq!(
            objects(json!({ "host": HOST, "options": { "offset": 1, "size": 1 } }))["data"][0]["name"],
            "beta"
        );
        assert_eq!(objects(json!({ "host": OTHER_HOST }))["total"], 0);
        // The items are those of the page that the tab has gone to.
        fixture.bench.host.set_url(TAB, "https://other.example/");
        assert_eq!(objects(json!({ "host": HOST }))["total"], 0);

        fixture
            .bench
            .host
            .set_answer(HostRequest::InspectStorage, Err("No storage"));
        let failure = objects(json!({ "host": HOST }));
        assert_eq!([&failure["error"], &failure["message"]], ["storageError", "No storage"]);
        assert_eq!(objects(json!({}))["error"], error::MISSING_PARAMETER);
    }

    #[test]
    fn items_are_added_edited_and_removed() {
        let fixture = Fixture::new();
        let none = Value::Null;
        fixture.bench.host.take_calls();
        let add = json!({ "guid": "a", "host": HOST });
        assert_eq!(fixture.request("addItem", add)["errorString"], none);
        assert_eq!(fixture.request("addItem", json!({ "guid": "b" }))["errorString"], none);
        let edit = |field: &str, old_value: Value, name: &str, value: Value| {
            let items = json!({ "name": name, "value": value });
            let edit = json!({ "host": HOST, "field": field, "oldValue": old_value, "items": items });
            fixture.request("editItem", json!({ "data": edit }))["errorString"].take()
        };
        assert_eq!(edit("value", json!("old"), "a", json!(5)), none);
        assert_eq!(edit("name", json!("a"), "c", json!("new")), none);
        assert_eq!(edit("name", json!("a"), "a", json!("same")), none);
        let from = json!({ "from": fixture.actor.context.name() });
        assert_eq!(
            fixture.request("removeItem", json!({ "host": HOST, "name": "c" })),
            from
        );
        assert_eq!(fixture.request("removeAll", json!({ "host": HOST })), from);
        assert_eq!(
            fixture.calls(),
            [
                (HostCall::SetStorageItem, json!("a"), json!("value")),
                (HostCall::SetStorageItem, json!("b"), json!("value")),
                (HostCall::SetStorageItem, json!("a"), json!("5")),
                (HostCall::RemoveStorageItem, json!("a"), none.clone()),
                (HostCall::SetStorageItem, json!("c"), json!("new")),
                (HostCall::SetStorageItem, json!("a"), json!("same")),
                (HostCall::RemoveStorageItem, json!("c"), none.clone()),
                (HostCall::ClearStorage, none.clone(), none.clone()),
            ]
        );
        assert!(edit("value", json!("old"), "a", none.clone()).is_string());
        assert!(edit("name", none, "a", json!("b")).is_string());
        assert_eq!(fixture.calls(), []);
    }

    #[test]
    fn a_failed_edit_keeps_the_item() {
        let fixture = Fixture::new();
        let host = &fixture.bench.host;
        let rename = || {
            let items = json!({ "name": "new", "value": "1" });
            let edit = json!({ "host": HOST, "field": "name", "oldValue": "old", "items": items });
            fixture.request("editItem", json!({ "data": edit }))["errorString"].take()
        };
        host.take_calls();
        host.set_call_result(HostCall::RemoveStorageItem, Ok(json!("before")));
        host.set_call_result(HostCall::SetStorageItem, Err("Full"));
        assert_eq!(rename(), "Full");
        assert_eq!(
            fixture.calls()[1..],
            [
                (HostCall::SetStorageItem, json!("new"), json!("1")),
                (HostCall::SetStorageItem, json!("old"), json!("before")),
            ]
        );
        host.set_call_result(HostCall::RemoveStorageItem, Err("Unable to remove storage item"));
        assert_eq!(rename(), "Unable to remove storage item");
        assert_eq!(fixture.calls().len(), 1);
        let remove = json!({ "host": HOST, "name": "old" });
        assert_eq!(
            fixture.request("removeItem", remove)["errorString"],
            "Unable to remove storage item"
        );
    }

    #[test]
    fn storage_of_another_host_does_not_change() {
        let fixture = Fixture::new();
        fixture.bench.host.take_calls();
        let items = json!({ "name": "a", "value": "1" });
        let edit = json!({ "data": { "host": OTHER_HOST, "field": "value", "items": items } });
        assert_eq!(fixture.request("editItem", edit)["errorString"], HOST_NOT_AVAILABLE);
        let add = json!({ "guid": "a", "host": OTHER_HOST });
        assert_eq!(fixture.request("addItem", add)["errorString"], HOST_NOT_AVAILABLE);
        let from = json!({ "from": fixture.actor.context.name() });
        let remove = json!({ "host": OTHER_HOST, "name": "a" });
        assert_eq!(fixture.request("removeItem", remove), from);
        assert_eq!(fixture.request("removeAll", json!({ "host": OTHER_HOST })), from);
        assert_eq!(fixture.bench.host.take_calls(), []);
    }

    #[test]
    fn edits_without_their_parameters() {
        let fixture = Fixture::new();
        for (edit, missing) in [
            (json!(null), "data"),
            (json!({}), "host"),
            (json!({ "host": HOST }), "field"),
            (json!({ "host": HOST, "field": "value", "items": [] }), "items"),
            (json!({ "host": HOST, "field": "value", "items": {} }), "items.name"),
            (
                json!({ "host": HOST, "field": "value", "items": { "name": "a" } }),
                "items.value",
            ),
            (
                json!({ "host": HOST, "field": "name", "items": { "name": "a", "value": "1" } }),
                "oldValue",
            ),
        ] {
            let reply = fixture.request("editItem", json!({ "data": edit }));
            assert_eq!(reply["error"], error::MISSING_PARAMETER);
            assert_eq!(reply["message"], format!("Missing parameter: '{missing}'"));
        }
    }

    #[test]
    fn changes_of_the_host_and_endpoint_are_told() {
        let fixture = Fixture::new();
        let change = |endpoint: &str, host: &str, kind: &str, key: Value| {
            let change = json!({ "endpoint": endpoint, "host": host, "type": kind, "key": key });
            fixture.bench.event(HostTopic::StorageChanges, &change, &[]);
            fixture.client.take_packets()
        };
        let from = fixture.actor.context.name();
        assert_eq!(
            change("localStorage", HOST, "changed", json!("a")),
            [json!({
                "type": "storesUpdate",
                "data": { "changed": { "localStorage": { (HOST): ["a"] } } },
                "from": from,
            })]
        );
        assert_eq!(
            change("localStorage", HOST, "cleared", json!(null)),
            [json!({ "type": "storesCleared", "data": { "clearedHostsOrPaths": [HOST] }, "from": from })]
        );
        let none: [Value; 0] = [];
        assert_eq!(change("localStorage", HOST, "added", json!(null)), none);
        assert_eq!(change("sessionStorage", HOST, "added", json!("a")), none);
        assert_eq!(change("localStorage", OTHER_HOST, "added", json!("a")), none);
    }
}
