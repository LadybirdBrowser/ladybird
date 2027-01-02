/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Storage hosts, which name the storage of a page to a client, and the forms that the storage actors have in common.

use liburl_rust::origin::{OpaqueOriginKind, Origin};
use liburl_rust::url::{BasicParseOptions, ExcludeFragment, basic_parse};
use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::ActorContext;
use crate::host::InspectedTab;
use crate::json::{self, Object};
use crate::reply::IntoObject;

/// How many objects a client gets at a time, at most.
const MAXIMUM_STORE_OBJECT_COUNT: usize = 50;

/// The storage host of a page with the URL, or nothing if pages of the scheme have no storage to show.
pub fn storage_host_for_url(url: &str) -> Option<String> {
    let url = basic_parse(url, BasicParseOptions::default())?;
    match url.scheme() {
        scheme @ ("http" | "https") => {
            let host = url.serialized_host().unwrap_or_default();
            let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
            Some(format!("{scheme}://{host}{port}"))
        }
        // NB: The fragment is not a part of it, as it may change while the client goes on with the same page.
        "about" | "file" | "resource" => Some(url.serialize(ExcludeFragment::Yes).to_owned()),
        "javascript" => Some(url.as_str().to_owned()),
        _ => None,
    }
}

/// The site that what is kept for pages of the storage host belongs to. A page that another one wrote, as "about:blank",
/// has none.
pub fn site_of_storage_host(storage_host: String) -> Option<String> {
    let url = basic_parse(&storage_host, BasicParseOptions::default())?;
    let is_written_by_others = match url.scheme() {
        "about" => matches!(url.serialize_path(), "blank" | "srcdoc"),
        scheme => scheme == "javascript",
    };
    (!is_written_by_others).then_some(storage_host)
}

/// The name of the host without the scheme and the port, as cookies have it.
pub fn storage_host_name(storage_host: &str) -> Option<String> {
    let url = basic_parse(storage_host, BasicParseOptions::default())?;
    url.serialized_host().map(str::to_owned)
}

/// The key of what pages of the storage host have stored, or nothing if they cannot store anything. A storage host is a
/// URL as far as its origin goes, and the key is that of the origin, so all "file:" hosts have the same one.
// https://storage.spec.whatwg.org/#obtain-a-storage-key
pub fn storage_key_for_host(storage_host: &str) -> Option<String> {
    let url = basic_parse(storage_host, BasicParseOptions::default())?;
    match url.origin() {
        Origin::Opaque {
            kind: OpaqueOriginKind::File,
            ..
        } => Some("file://".to_owned()),
        Origin::Opaque { .. } => None,
        origin @ Origin::Tuple { .. } => Some(origin.serialize()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageFieldType {
    Immutable,
    Mutable,
    Hidden,
    Private,
}

pub fn define_storage_field(name: &str, field_type: StorageFieldType) -> Value {
    let mut field = json!({ "name": name, "editable": field_type == StorageFieldType::Mutable });
    match field_type {
        StorageFieldType::Hidden => field["hidden"] = true.into(),
        StorageFieldType::Private => field["private"] = true.into(),
        StorageFieldType::Immutable | StorageFieldType::Mutable => {}
    }
    field
}

/// What the client gets for an edit, which has no error of the protocol.
pub fn to_storage_operation_result<T>(result: &Result<T, String>) -> Object {
    json!({ "errorString": result.as_ref().err() }).into_object()
}

/// The form of a resource with the storage of the tab: of cookies, for example.
pub fn storage_resource(
    context: &ActorContext,
    tab: &InspectedTab,
    resource_id_prefix: &str,
    resource_key: &str,
    hosts: Object,
    traits: Value,
) -> Object {
    let inner_window_id = tab.inner_window_id();
    json!({
        "actor": context.name(),
        "browsingContextID": tab.id(),
        "innerWindowId": inner_window_id,
        "resourceId": format!("{resource_id_prefix}-{inner_window_id}"),
        "hosts": hosts,
        "resourceKey": resource_key,
        "traits": traits,
    })
    .into_object()
}

/// The storage host of the page that the client knows the tab to show, which may be about to change.
pub fn announced_storage_host(tab: &InspectedTab) -> Option<String> {
    storage_host_for_url(&tab.url())
}

/// The "hosts" of a storage resource, with the announced host alone. The client asks for what it has by itself.
pub fn announced_hosts(tab: &InspectedTab) -> Object {
    announced_storage_host(tab)
        .into_iter()
        .map(|host| (host, json!([])))
        .collect()
}

/// The text that the client means by a value of an edit, or nothing if it is null.
pub fn string_from_devtools_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(string) => Some(string.clone()),
        Value::Number(number) if number.is_f64() => number.as_f64().map(|number| json::number(number).to_string()),
        value => Some(value.to_string()),
    }
}

/// Whether the client asks for the object. It asks for all of them if it does not say which.
pub fn is_requested_name(request: &Object, name: &str) -> bool {
    match request.get("names") {
        Some(Value::Array(names)) => names.iter().any(|it| it.as_str() == Some(name)),
        _ => true,
    }
}

/// The reply with those of the sorted objects that the "options" of the request ask for.
pub fn store_objects_page<T>(request: &Object, objects: &[T], serialize: impl Fn(&T) -> Value) -> Object {
    let options = request.object("options");
    let option = |name| options.and_then(|options| options.integer::<usize>(name));
    let offset = option("offset").unwrap_or(0).min(objects.len());
    let size = option("size")
        .unwrap_or(MAXIMUM_STORE_OBJECT_COUNT)
        .min(MAXIMUM_STORE_OBJECT_COUNT);
    let data: Vec<Value> = objects.iter().skip(offset).take(size).map(serialize).collect();
    json!({ "offset": offset, "total": objects.len(), "data": data }).into_object()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_hosts_are_origins_or_urls() {
        let host = |url| storage_host_for_url(url);
        assert_eq!(host("https://a.example/b?c#d").unwrap(), "https://a.example");
        assert_eq!(host("http://a.example:8080/").unwrap(), "http://a.example:8080");
        assert_eq!(host("https://a.example:443/").unwrap(), "https://a.example");
        assert_eq!(host("http://[::1]:80/x").unwrap(), "http://[::1]");
        assert_eq!(host("file:///tmp/a.html").unwrap(), "file:///tmp/a.html");
        assert_eq!(host("file:///tmp/a.html?b#c").unwrap(), "file:///tmp/a.html?b");
        assert_eq!(host("about:blank").unwrap(), "about:blank");
        assert_eq!(host("data:text/html,a"), None);
        assert_eq!(host("not a url"), None);
    }

    #[test]
    fn storage_host_names_have_no_port() {
        assert_eq!(storage_host_name("https://a.example:8080").unwrap(), "a.example");
        assert_eq!(storage_host_name("about:blank"), None);
        assert_eq!(storage_host_name(""), None);
    }

    #[test]
    fn storage_keys_are_those_of_origins() {
        assert_eq!(storage_key_for_host("https://a.example").unwrap(), "https://a.example");
        assert_eq!(storage_key_for_host("file:///tmp/a.html").unwrap(), "file://");
        assert_eq!(storage_key_for_host("about:blank"), None);
        assert_eq!(storage_key_for_host("nonsense"), None);
    }

    #[test]
    fn fields_and_results_have_the_form_of_the_client() {
        assert_eq!(
            define_storage_field("host", StorageFieldType::Hidden),
            json!({ "name": "host", "editable": false, "hidden": true })
        );
        assert_eq!(
            Value::Object(to_storage_operation_result(&Ok(()))),
            json!({ "errorString": null })
        );
        assert_eq!(
            Value::Object(to_storage_operation_result::<()>(&Err("No".to_owned()))),
            json!({ "errorString": "No" })
        );
    }

    #[test]
    fn values_become_text() {
        let string = |value| string_from_devtools_value(&value);
        assert_eq!(string(json!(null)), None);
        assert_eq!(string(json!("a")).unwrap(), "a");
        assert_eq!(string(json!(true)).unwrap(), "true");
        assert_eq!(string(json!(5)).unwrap(), "5");
        assert_eq!(string(json!(5.0)).unwrap(), "5");
        assert_eq!(string(json!(-1.5)).unwrap(), "-1.5");
        assert_eq!(string(json!({ "a": [1] })).unwrap(), r#"{"a":[1]}"#);
    }

    #[test]
    fn a_page_of_objects_stays_within_them() {
        let objects: Vec<u32> = (0..60).collect();
        let page = |options: Value| {
            let request = json!({ "options": options }).into_object();
            let page = store_objects_page(&request, &objects, |number| json!(number));
            assert_eq!(page["total"], 60);
            let data = page["data"].as_array().unwrap();
            (page["offset"].as_u64().unwrap(), data.len(), data.first().cloned())
        };
        assert_eq!(page(json!(null)), (0, 50, Some(json!(0))));
        assert_eq!(page(json!({ "offset": 1, "size": 2 })), (1, 2, Some(json!(1))));
        assert_eq!(page(json!({ "offset": 55, "size": 1000 })), (55, 5, Some(json!(55))));
        assert_eq!(page(json!({ "offset": u64::MAX, "size": u64::MAX })), (60, 0, None));
        assert_eq!(page(json!({ "offset": -1, "size": "2" })), (0, 50, Some(json!(0))));
    }

    #[test]
    fn names_select_objects_only_as_an_array() {
        let is_requested = |request: Value| is_requested_name(&request.into_object(), "a");
        assert!(is_requested(json!({})));
        assert!(is_requested(json!({ "names": null })));
        assert!(is_requested(json!({ "names": [1, "a"] })));
        assert!(!is_requested(json!({ "names": [] })));
    }
}
