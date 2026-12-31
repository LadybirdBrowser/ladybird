/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What DevTools shows and changes of the databases of a page, in the JSON of its storage actors.

use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Realm, Vm};
use liburl_rust::url::{ExcludeFragment, Url};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libwebcommon_rust::indexed_db::Name;
use libwebcommon_rust::indexed_db::backend::inspection::{
    InspectedRecord, Inspection, InspectionResult, InspectionStatus,
};
use libwebcommon_rust::indexed_db::backend::store::KeyPath;
use libwebcommon_rust::indexed_db::backend::{DatabaseMetadata, ObjectStoreMetadata};
use libwebcommon_rust::indexed_db::key::{Key, KeyValue};
use serde_json::{Map, Value as JsonValue, json};

use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::world::{on_main_thread, with_call_context};
use crate::dom::document::{CppDocument, document_of};
use crate::html::structured_serialize::{structured_deserialize_for_storage, structured_serialize_for_storage};
use crate::indexed_db::client;
use crate::indexed_db::idb_record::StorageSerializationRecord;
use crate::indexed_db::internal::algorithms::deserialize_a_stored_record;
use crate::indexed_db::remote::{client_for, key_path_from, name_from, string_from};
use crate::indexed_db::remote_ops::inject_a_generated_key;
use crate::infra::json::serialize_a_javascript_value_to_a_json_string;
use crate::storage_api::storage_key::obtain_a_storage_key;

/// What DevTools appends to the name of a database for the storage that holds it, of which there is one.
const DEFAULT_STORAGE_SUFFIX: &str = " (default)";

const MAX_OBJECTS_PER_PAGE: usize = 50;

fn database_name_for_devtools(database_name: &str) -> String {
    format!("{database_name}{DEFAULT_STORAGE_SUFFIX}")
}

fn database_name_from_devtools(name: &str) -> Name {
    name_of(name.strip_suffix(DEFAULT_STORAGE_SUFFIX).unwrap_or(name))
}

fn name_of(string: &str) -> Name {
    name_from(&Utf16String::from_utf8(string))
}

fn utf8_of(string: &Utf16String) -> String {
    String::from_utf16_lossy(&string.to_utf16())
}

fn string_of(name: &Name) -> String {
    String::from_utf16_lossy(&name.0)
}

/// The path of a database, or of an object store in it, which is a string that holds a JSON array.
fn path_of(database_name: &Utf16String, object_store_name: Option<&Utf16String>) -> JsonValue {
    let database_name = database_name_for_devtools(&utf8_of(database_name));
    match object_store_name {
        Some(object_store_name) => json!([database_name, utf8_of(object_store_name)]),
        None => json!([database_name]),
    }
    .to_string()
    .into()
}

/// The host that DevTools lists the storage of the document with the URL under, as DevTools::storage_host_for_url()
/// in Libraries/LibDevTools/StorageHelpers.cpp gives it for the other kinds of storage.
fn storage_host_for_url(url: &Url) -> Option<String> {
    match url.scheme() {
        scheme @ ("http" | "https") => {
            let host = url.serialized_host().unwrap_or_default();
            let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
            Some(format!("{scheme}://{host}{port}"))
        }
        "about" | "file" | "javascript" | "resource" => Some(url.serialize(ExcludeFragment::No).to_owned()),
        _ => None,
    }
}

/// The paths of the object stores that a transaction added and deleted.
// NB: Firefox treats every added path as an addition to the storage tree, so changes of records are not among them:
//     They would appear as blank rows in the selected host view.
#[derive(Default)]
pub(crate) struct ObjectStoreChanges {
    added: Vec<JsonValue>,
    deleted: Vec<JsonValue>,
}

impl ObjectStoreChanges {
    pub(crate) fn add(&mut self, database_name: &Utf16String, object_store_name: &Utf16String) {
        self.added.push(path_of(database_name, Some(object_store_name)));
    }

    pub(crate) fn delete(&mut self, database_name: &Utf16String, object_store_name: &Utf16String) {
        self.deleted.push(path_of(database_name, Some(object_store_name)));
    }

    /// Reports the changes to the DevTools client of the page of the document.
    pub(crate) fn report(self, document: &CppDocument) {
        let Some(host) = storage_host_for_url(&document.url()) else {
            return;
        };
        let update: Map<String, JsonValue> = [("added", self.added), ("deleted", self.deleted)]
            .into_iter()
            .filter(|(_, paths)| !paths.is_empty())
            .map(|(change, paths)| (change.to_owned(), json!({ "indexedDB": { (host.as_str()): paths } })))
            .collect();
        if !update.is_empty() {
            let update = JsonValue::Object(update).to_string();
            document.page().client().page_did_update_indexed_database(&update);
        }
    }
}

fn inspect(vm: &Vm, realm: Gc<Realm>, inspection: Inspection) -> Option<InspectionResult> {
    client::inspect(client_for(vm, realm)?, &inspection)
}

fn change(vm: &Vm, realm: Gc<Realm>, inspection: Inspection) -> InspectionStatus {
    match inspect(vm, realm, inspection) {
        Some(InspectionResult::Status(status)) => status,
        _ => InspectionStatus::NoDatabase,
    }
}

fn databases(vm: &Vm, realm: Gc<Realm>) -> Vec<DatabaseMetadata> {
    match inspect(vm, realm, Inspection::Databases) {
        Some(InspectionResult::Databases(databases)) => databases,
        _ => Vec::new(),
    }
}

fn records(vm: &Vm, realm: Gc<Realm>, database: Name, store: Name) -> Vec<InspectedRecord> {
    match inspect(vm, realm, Inspection::Records { database, store }) {
        Some(InspectionResult::Records(records)) => records,
        _ => Vec::new(),
    }
}

/// The hosts whose databases DevTools shows for the document, which are its own and those of the documents of the
/// frames in it that it may access, along with the realm of a document of each.
fn storage_hosts<'vm>(vm: &'vm Vm, document: &CppDocument) -> (Vec<String>, MarkedVec<'vm, Gc<Realm>>) {
    let mut hosts = Vec::new();
    let realms = MarkedVec::new(vm);
    let mut push = |document: &CppDocument| {
        let settings_object = document.relevant_settings_object();
        if let Some(host) = storage_host_for_url(&document.url())
            && !hosts.contains(&host)
            && obtain_a_storage_key(&settings_object).is_some()
        {
            hosts.push(host);
            realms.push(settings_object.realm());
        }
    };
    push(document);
    let origin = document.origin();
    // FIXME: Inspect a document hosted by another process.
    dom_bindings::for_each_content_document(on_main_thread(vm), document.cell(), |content_document| {
        let content_document = document_of(vm, content_document);
        if content_document.origin().is_same_origin_domain(&origin) {
            push(&content_document);
        }
    });
    (hosts, realms)
}

/// The JSON value that stands for a key. Several keys can have the same one, as JSON has no dates or bytes.
fn json_of_key(key: &Key) -> JsonValue {
    // A page can nest keys more deeply than JSON parsers accept, so what is nested more deeply than this is null.
    const MAX_DEPTH: usize = 100;
    json_of_key_up_to_depth(key, MAX_DEPTH)
}

fn json_of_key_up_to_depth(key: &Key, depth: usize) -> JsonValue {
    if key.is_invalid() || depth == 0 {
        return JsonValue::Null;
    }
    match key.value() {
        KeyValue::Double(value) => (*value).into(),
        KeyValue::String(value) => utf8_of(value).into(),
        KeyValue::Bytes(value) => value
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
            .into(),
        KeyValue::Keys(subkeys) => subkeys
            .iter()
            .map(|subkey| json_of_key_up_to_depth(subkey, depth - 1))
            .collect(),
    }
}

/// Whether the JSON values are the same, where a number is the same as an integer and as a double.
fn is_same_json(a: &JsonValue, b: &JsonValue) -> bool {
    match (a, b) {
        (JsonValue::Number(a), JsonValue::Number(b)) => a.as_f64() == b.as_f64(),
        (JsonValue::Array(a), JsonValue::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| is_same_json(a, b))
        }
        _ => a == b,
    }
}

/// What a path that DevTools sends names: a database, an object store or a record.
struct ObjectPath {
    database: Name,
    object_store: Option<Name>,
    key: Option<JsonValue>,
}

impl ObjectPath {
    fn parse(path: &JsonValue) -> Option<Self> {
        let JsonValue::Array(parts) = serde_json::from_str(path.as_str()?).ok()? else {
            return None;
        };
        Some(Self {
            database: database_name_from_devtools(parts.first()?.as_str()?),
            object_store: match parts.get(1) {
                Some(name) => Some(name_of(name.as_str()?)),
                None => None,
            },
            key: parts.get(2).cloned(),
        })
    }
}

fn key_path_text(key_path: &KeyPath) -> String {
    match key_path {
        KeyPath::String(path) => string_of(path),
        KeyPath::Sequence(paths) => paths.iter().map(string_of).collect::<JsonValue>().to_string(),
    }
}

fn database_row(database: &DatabaseMetadata, host: &str) -> JsonValue {
    let name = string_of(&database.name);
    json!({
        "uniqueKey": database_name_for_devtools(&name),
        "db": name,
        "storage": "default",
        "origin": host,
        "version": database.version,
        "objectStores": database.object_stores.len(),
    })
}

fn object_store_row(object_store: &ObjectStoreMetadata) -> JsonValue {
    let indexes = object_store.indexes.iter().map(|index| {
        json!({
            "name": string_of(&index.name),
            "keyPath": key_path_text(&index.key_path),
            "unique": index.unique,
            "multiEntry": index.multi_entry,
        })
    });
    json!({
        "objectStore": string_of(&object_store.name),
        "keyPath": object_store.key_path.as_ref().map(key_path_text),
        "autoIncrement": object_store.auto_increment,
        "indexes": indexes.collect::<JsonValue>().to_string(),
    })
}

fn append_object_store_rows(vm: &Vm, realm: Gc<Realm>, database: &Name, rows: &mut Vec<JsonValue>) {
    if let Some(database) = databases(vm, realm).iter().find(|metadata| metadata.name == *database) {
        rows.extend(database.object_stores.iter().map(object_store_row));
    }
}

fn append_record_rows(
    vm: &Vm,
    realm: Gc<Realm>,
    database: Name,
    object_store: Name,
    key: Option<&JsonValue>,
    rows: &mut Vec<JsonValue>,
) {
    // NB: The backend keeps a record's value as the agent stored it, without the key it generated for it, which the
    //     value shows here as it does to script.
    let generated_key_path = databases(vm, realm)
        .into_iter()
        .find(|metadata| metadata.name == database)
        .and_then(|metadata| {
            metadata
                .object_stores
                .into_iter()
                .find(|metadata| metadata.name == object_store)
        })
        .filter(|metadata| metadata.auto_increment)
        .and_then(|metadata| metadata.key_path.as_ref().map(key_path_from));
    for record in records(vm, realm, database, object_store) {
        let record_key = json_of_key(&record.key);
        if key.is_some_and(|key| !is_same_json(key, &record_key)) {
            continue;
        }
        let value = match &generated_key_path {
            Some(key_path) => with_temporary_execution_context_and_callbacks(realm, || {
                with_call_context(vm, realm, |cx| {
                    let serialized: StorageSerializationRecord = Rc::from(record.value.as_slice());
                    deserialize_a_stored_record(cx, &serialized).ok().and_then(|value| {
                        inject_a_generated_key(cx, value, key_path, &record.key);
                        structured_serialize_for_storage(cx, value).ok()
                    })
                })
            })
            .unwrap_or(record.value),
            None => record.value,
        };
        rows.push(json!({ "name": record_key, "value": serialize_record_value(vm, realm, &value) }));
    }
}

/// The JSON serialization of the value of a record that the bytes of a storage record hold, or "<unserializable>".
fn serialize_record_value(vm: &Vm, realm: Gc<Realm>, bytes: &[u8]) -> String {
    with_temporary_execution_context_and_callbacks(realm, || {
        with_call_context(vm, realm, |cx| {
            structured_deserialize_for_storage(cx, bytes)
                .ok()
                .and_then(|value| serialize_a_javascript_value_to_a_json_string(vm, realm, value).ok())
        })
    })
    .unwrap_or_else(|| "<unserializable>".to_string())
}

/// The paths of the object stores of every host, and of the databases that have none.
fn storage(vm: &Vm, document: &CppDocument) -> JsonValue {
    let (hosts, realms) = storage_hosts(vm, document);
    hosts
        .into_iter()
        .enumerate()
        .map(|(index, host)| {
            let mut paths = Vec::new();
            for database in databases(vm, realms.get(index).expect("every host has a realm")) {
                let name = string_from(&database.name);
                if database.object_stores.is_empty() {
                    paths.push(path_of(&name, None));
                }
                for object_store in &database.object_stores {
                    paths.push(path_of(&name, Some(&string_from(&object_store.name))));
                }
            }
            (host, JsonValue::from(paths))
        })
        .collect()
}

/// The page that the options ask for of the objects that the paths name, which are the databases without a path.
fn objects(vm: &Vm, realm: Option<Gc<Realm>>, host: &str, paths: &JsonValue, options: &JsonValue) -> JsonValue {
    let paths: Vec<ObjectPath> = paths
        .as_array()
        .map(|paths| paths.iter().filter_map(ObjectPath::parse).collect())
        .unwrap_or_default();
    let mut rows = Vec::new();
    if let Some(realm) = realm {
        if paths.is_empty() {
            rows.extend(databases(vm, realm).iter().map(|database| database_row(database, host)));
        }
        for path in paths {
            match path.object_store {
                None => append_object_store_rows(vm, realm, &path.database, &mut rows),
                Some(object_store) => {
                    append_record_rows(vm, realm, path.database, object_store, path.key.as_ref(), &mut rows);
                }
            }
        }
    }

    let option = |name: &str| options[name].as_u64().and_then(|value| usize::try_from(value).ok());
    let total = rows.len();
    let offset = option("offset").unwrap_or(0).min(total);
    let size = option("size").unwrap_or(MAX_OBJECTS_PER_PAGE).min(MAX_OBJECTS_PER_PAGE);
    let data: Vec<JsonValue> = rows.into_iter().skip(offset).take(size).collect();
    json!({ "offset": offset, "total": total, "data": data })
}

fn delete_database(vm: &Vm, realm: Gc<Realm>, name: &JsonValue) -> Option<JsonValue> {
    let database = database_name_from_devtools(name.as_str()?);
    match change(vm, realm, Inspection::DeleteDatabase { database }) {
        InspectionStatus::Failed => None,
        InspectionStatus::Blocked => Some(json!({ "blocked": true })),
        _ => Some(json!({})),
    }
}

fn clear_object_store(vm: &Vm, realm: Gc<Realm>, path: &JsonValue) -> Option<JsonValue> {
    let path = ObjectPath::parse(path).filter(|path| path.key.is_none())?;
    let (database, store) = (path.database, path.object_store?);
    let status = change(vm, realm, Inspection::ClearObjectStore { database, store });
    (status == InspectionStatus::Done).then(|| json!({}))
}

/// Deletes the record whose key the key of the path stands for, or none if it stands for the keys of several records.
fn delete_record(vm: &Vm, realm: Gc<Realm>, path: &JsonValue) -> Option<JsonValue> {
    let path = ObjectPath::parse(path)?;
    let (database, store, path_key) = (path.database, path.object_store?, path.key?);
    let mut keys = records(vm, realm, database.clone(), store.clone())
        .into_iter()
        .map(|record| record.key)
        .filter(|key| is_same_json(&json_of_key(key), &path_key));
    let key = keys.next()?;
    if keys.next().is_some() {
        return None;
    }
    let status = change(vm, realm, Inspection::DeleteRecord { database, store, key });
    (status == InspectionStatus::Done).then(|| json!({}))
}

// What DevTools asks of the databases of a document: Web::IndexedDB::InspectionRequest in
// Libraries/LibWebCommon/IndexedDB/InspectionRequest.h, which comes from IPC and can have any value.
const INSPECT_STORAGE: u8 = 0;
const INSPECT_OBJECTS: u8 = 1;
const DELETE_DATABASE: u8 = 2;
const CLEAR_OBJECT_STORE: u8 = 3;
const DELETE_RECORD: u8 = 4;

/// The JSON of the answer to the request about the host's databases of the document, or none if the request failed, as
/// a string that the caller takes over. The names and the options are the JSON that DevTools sends.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_indexed_db_answer_devtools(
    document: &NodeCell,
    request: u8,
    host: LentUtf16String<'_>,
    names: LentUtf16String<'_>,
    options: LentUtf16String<'_>,
) -> usize {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let json_of = |text: &LentUtf16String<'_>| -> JsonValue {
        serde_json::from_str(&utf8_of(&text.to_utf16_string())).unwrap_or_default()
    };
    let host = utf8_of(&host.to_utf16_string());
    let names = json_of(&names);
    let realm = || {
        let (hosts, realms) = storage_hosts(vm, &document);
        realms.get(hosts.iter().position(|candidate| *candidate == host)?)
    };
    let answer = match request {
        INSPECT_STORAGE => Some(storage(vm, &document)),
        INSPECT_OBJECTS => Some(objects(vm, realm(), &host, &names, &json_of(&options))),
        DELETE_DATABASE => realm().and_then(|realm| delete_database(vm, realm, &names)),
        CLEAR_OBJECT_STORE => realm().and_then(|realm| clear_object_store(vm, realm, &names)),
        DELETE_RECORD => realm().and_then(|realm| delete_record(vm, realm, &names)),
        _ => None,
    };
    answer.map_or(0, |answer| Utf16String::from_utf8(&answer.to_string()).into_raw())
}
