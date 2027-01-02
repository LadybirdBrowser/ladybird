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
use crate::host::{InspectedTab, Subscription};
use crate::json::Object;
use crate::reply::{Reply, Request};
use crate::storage_helpers::{StorageFieldType, announced_hosts, define_storage_field, storage_resource};

const INSPECTION_FAILED: &str = "indexedDBInspectionFailed";

/// The IndexedDB databases of the tab.
///
/// NB: Unlike for other storage, the client may name the hosts of frames as well. The page itself checks that a host is
///     one of its own.
pub struct IndexedDbActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    changes: RefCell<Subscription>,
}

impl IndexedDbActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        let actor = parent.register_child("indexed-db", |context| Self {
            context,
            tab: tab.clone(),
            changes: RefCell::default(),
        });
        let changes = tab.listen_for_indexed_database_changes(weak_callback(&actor, |actor, update| {
            emit_update(&actor.context, update);
        }));
        drop(actor.changes.replace(changes));
        actor
    }

    /// Gives the form of the "indexed-db" resource.
    pub fn get_storage_resource(self: &Rc<Self>, on_resource: impl FnOnce(Object) + 'static) {
        let actor = self.clone();
        self.tab.inspect_indexed_database_storage(move |hosts| {
            let hosts = hosts
                .ok()
                .filter(|hosts| !hosts.is_empty())
                .unwrap_or_else(|| announced_hosts(&actor.tab));
            on_resource(storage_resource(
                &actor.context,
                &actor.tab,
                "indexed-db",
                "indexedDB",
                hosts,
                json!({
                    "supportsAddItem": false,
                    "supportsRemoveAll": true,
                    "supportsRemoveAllSessionCookies": false,
                    "supportsRemoveItem": true,
                }),
            ));
        });
    }

    fn get_store_objects(&self, data: &Object, reply: Reply) {
        let Some(host) = reply.required::<&str>(data, "host") else {
            return;
        };
        let names = data.get("names").and_then(Value::as_array);
        let options = data.object("options").cloned().unwrap_or_default();
        self.tab
            .inspect_indexed_database_objects(host, names, &options, move |result| {
                send_result(reply, result);
            });
    }

    fn remove_database(&self, host: &str, name: &str, reply: Reply) {
        let path = json!([name]).to_string();
        let (context, event_host) = (self.context.clone(), host.to_owned());
        self.tab.delete_indexed_database(host, name, move |result| {
            // NB: A blocked deletion has not happened yet.
            let is_deleted = result
                .as_ref()
                .is_ok_and(|result| !result.bool("blocked").unwrap_or(false));
            send_result(reply, result);
            if is_deleted {
                emit_deletion(&context, &event_host, &path);
            }
        });
    }

    fn remove_all(&self, host: &str, path: &str, reply: Reply) {
        let (context, event_host, event_path) = (self.context.clone(), host.to_owned(), path.to_owned());
        self.tab.clear_indexed_database_object_store(host, path, move |result| {
            let is_cleared = result.is_ok();
            send_result(reply, result);
            if is_cleared {
                context.emit(json!({
                    "type": "storesCleared",
                    "data": { "clearedHostsOrPaths": { (event_host): [event_path] } },
                }));
            }
        });
    }

    fn remove_item(&self, host: &str, path: &str, reply: Reply) {
        let (context, event_host, event_path) = (self.context.clone(), host.to_owned(), path.to_owned());
        self.tab.delete_indexed_database_record(host, path, move |result| {
            let is_deleted = result.is_ok();
            send_result(reply, result);
            if is_deleted {
                emit_deletion(&context, &event_host, &event_path);
            }
        });
    }
}

fn send_result(reply: Reply, result: Result<Object, String>) {
    match result {
        Ok(result) => reply.send(result),
        Err(message) => reply.fail(INSPECTION_FAILED, &message),
    }
}

fn emit_update(context: &ActorContext, update: Object) {
    context.emit(json!({ "type": "storesUpdate", "data": update }));
}

fn emit_deletion(context: &ActorContext, host: &str, path: &str) {
    let mut update = Object::new();
    update.insert("deleted".to_owned(), json!({ "indexedDB": { (host): [path] } }));
    emit_update(context, update);
}

fn fields(sub_type: Option<&str>) -> Vec<Value> {
    use StorageFieldType::{Immutable, Private};
    let fields: &[(&str, StorageFieldType)] = match sub_type {
        Some("database") => &[
            ("objectStore", Immutable),
            ("keyPath", Immutable),
            ("autoIncrement", Immutable),
            ("indexes", Immutable),
        ],
        Some("object store") => &[("name", Immutable), ("value", Immutable)],
        _ => &[
            ("uniqueKey", Private),
            ("db", Immutable),
            ("storage", Immutable),
            ("origin", Immutable),
            ("version", Immutable),
            ("objectStores", Immutable),
        ],
    };
    fields
        .iter()
        .map(|(name, field_type)| define_storage_field(name, *field_type))
        .collect()
}

impl Actor for IndexedDbActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getFields" => reply.send(json!({ "value": fields(data.string("subType")) })),
            "getStoreObjects" => self.get_store_objects(&data, reply),
            "removeDatabase" | "removeAll" | "removeItem" => {
                let Some(host) = reply.required::<&str>(&data, "host") else {
                    return;
                };
                let Some(name) = reply.required::<&str>(&data, "name") else {
                    return;
                };
                match kind.as_str() {
                    "removeDatabase" => self.remove_database(host, name, reply),
                    "removeAll" => self.remove_all(host, name, reply),
                    _ => self.remove_item(host, name, reply),
                }
            }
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
    use crate::host::{HostRequest, HostTopic};
    use crate::reply::error;
    use crate::scope::Scope;

    const HOST: &str = "https://example.com";

    fn open(bench: &TestBench) -> (TestClient, Rc<IndexedDbActor>) {
        let client = bench.open(Scope::OneTab(TAB));
        let actor = IndexedDbActor::register(&client.context(), &client.inspected_tab(TAB));
        (client, actor)
    }

    #[test]
    fn the_resource_has_the_hosts_of_the_page() {
        let bench = TestBench::new();
        let (_client, actor) = open(&bench);
        let resource = |answer: Result<Value, &str>| {
            bench
                .host
                .set_answer(HostRequest::InspectIndexedDatabaseStorage, answer);
            let resource = Rc::new(RefCell::new(None));
            let seen_resource = resource.clone();
            actor.get_storage_resource(move |resource| {
                seen_resource.replace(Some(Value::Object(resource)));
            });
            resource.take().unwrap()
        };
        let hosts = json!({ (HOST): [r#"["a (default)","b"]"#] });
        assert_eq!(
            resource(Ok(hosts.clone())).to_string(),
            json!({
                "actor": actor.context.name(),
                "browsingContextID": TAB,
                "innerWindowId": 1,
                "resourceId": "indexed-db-1",
                "hosts": hosts,
                "resourceKey": "indexedDB",
                "traits": {
                    "supportsAddItem": false,
                    "supportsRemoveAll": true,
                    "supportsRemoveAllSessionCookies": false,
                    "supportsRemoveItem": true,
                },
            })
            .to_string()
        );
        for answer in [Ok(json!({})), Ok(json!([])), Err("No page")] {
            assert_eq!(resource(answer)["hosts"], json!({ (HOST): [] }));
        }
    }

    #[test]
    fn fields_depend_on_the_type() {
        let bench = TestBench::new();
        let (client, actor) = open(&bench);
        let first_field = |sub_type: Value| {
            let request = json!({ "to": actor.context.name(), "type": "getFields", "subType": sub_type });
            client.request(request)["value"][0]["name"].take()
        };
        assert_eq!(first_field(json!(null)), "uniqueKey");
        assert_eq!(first_field(json!("database")), "objectStore");
        assert_eq!(first_field(json!("object store")), "name");
    }

    #[test]
    fn objects_come_from_the_page() {
        let bench = TestBench::new();
        let (client, actor) = open(&bench);
        let to = actor.context.name();
        let objects = json!({ "offset": 0, "total": 0, "data": [] });
        bench
            .host
            .set_answer(HostRequest::InspectIndexedDatabaseObjects, Ok(objects));
        let request = json!({ "to": to, "type": "getStoreObjects", "host": HOST, "names": ["a"], "options": 3 });
        assert_eq!(
            client.request(request),
            json!({ "offset": 0, "total": 0, "data": [], "from": to })
        );
        assert_eq!(
            bench.host.take_requests()[0].2,
            json!({ "host": HOST, "names": ["a"], "options": {} })
        );
        bench
            .host
            .set_answer(HostRequest::InspectIndexedDatabaseObjects, Err("No such host"));
        assert_eq!(
            client.request(json!({ "to": to, "type": "getStoreObjects", "host": "https://other.example" })),
            json!({ "error": INSPECTION_FAILED, "message": "No such host", "from": to })
        );
        let missing = client.request(json!({ "to": to, "type": "getStoreObjects" }));
        assert_eq!(missing["error"], error::MISSING_PARAMETER);
    }

    #[test]
    fn removals_are_told_after_the_reply() {
        let bench = TestBench::new();
        let (client, actor) = open(&bench);
        let to = actor.context.name();
        let remove = |kind: &str, request: HostRequest, answer: Result<Value, &str>| {
            bench.host.set_answer(request, answer);
            client.send(&json!({ "to": to, "type": kind, "host": HOST, "name": "a" }));
            client.take_packets()
        };
        let done = json!({ "from": to });
        let deleted = |path: &str| {
            let update = json!({ "deleted": { "indexedDB": { (HOST): [path] } } });
            json!({ "type": "storesUpdate", "data": update, "from": to })
        };
        assert_eq!(
            remove("removeDatabase", HostRequest::DeleteIndexedDatabase, Ok(json!({}))),
            [done.clone(), deleted(r#"["a"]"#)]
        );
        assert_eq!(
            remove(
                "removeDatabase",
                HostRequest::DeleteIndexedDatabase,
                Ok(json!({ "blocked": true }))
            ),
            [json!({ "blocked": true, "from": to })]
        );
        assert_eq!(
            remove("removeItem", HostRequest::DeleteIndexedDatabaseRecord, Ok(json!({}))),
            [done.clone(), deleted("a")]
        );
        assert_eq!(
            remove("removeAll", HostRequest::ClearIndexedDatabaseObjectStore, Ok(json!({}))),
            [
                done,
                json!({ "type": "storesCleared", "data": { "clearedHostsOrPaths": { (HOST): ["a"] } }, "from": to })
            ]
        );
        for (kind, request) in [
            ("removeDatabase", HostRequest::DeleteIndexedDatabase),
            ("removeItem", HostRequest::DeleteIndexedDatabaseRecord),
            ("removeAll", HostRequest::ClearIndexedDatabaseObjectStore),
        ] {
            let failure = json!({ "error": INSPECTION_FAILED, "message": "No", "from": to });
            assert_eq!(remove(kind, request, Err("No")), [failure]);
            let missing = client.request(json!({ "to": to, "type": kind, "host": HOST }));
            assert_eq!(missing["error"], error::MISSING_PARAMETER);
        }
    }

    #[test]
    fn changes_of_the_page_are_passed_on() {
        let bench = TestBench::new();
        let (client, actor) = open(&bench);
        let update = json!({ "added": { "indexedDB": { (HOST): [r#"["a"]"#] } } });
        bench.event(HostTopic::IndexedDatabaseChanges, &update, &[]);
        bench.event(HostTopic::IndexedDatabaseChanges, &json!("nonsense"), &[]);
        assert_eq!(
            client.take_packets(),
            [json!({ "type": "storesUpdate", "data": update, "from": actor.context.name() })]
        );
    }
}
