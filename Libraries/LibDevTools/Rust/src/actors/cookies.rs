/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use ak::time::UnixDateTime;
use libhttp_rust::cookie::{SameSite, cookie_domain_of_attribute, parse_cookie_date};
use liburl_rust::url::{BasicParseOptions, basic_parse};
use libwebcommon_rust::json::{Members, integer};
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, weak_callback};
use crate::host::storage::{Cookie, HOST_NOT_AVAILABLE};
use crate::host::{InspectedTab, Subscription};
use crate::json::Object;
use crate::reply::{Reply, Request};
use crate::storage_helpers::{
    StorageFieldType, announced_hosts, announced_storage_host, define_storage_field, is_requested_name,
    storage_host_name, storage_resource, store_objects_page, string_from_devtools_value, to_storage_operation_result,
};

const UNIQUE_KEY_SEPARATOR: &str = "{9d414cc5-8319-0a04-0586-c0a6ae01670a}";

/// The cookies of the tab.
pub struct CookiesActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    /// The cookies that the client knows of, by their unique keys.
    visible_unique_keys: RefCell<HashSet<String>>,
    /// The storage host that they are of.
    visible_host: RefCell<Option<String>>,
    /// The unique keys of the cookies that changed since the client last heard of changes.
    changed_unique_keys: RefCell<BTreeSet<String>>,
    changes: RefCell<Subscription>,
}

impl CookiesActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        let actor = parent.register_child("cookies", |context| Self {
            context,
            tab: tab.clone(),
            visible_unique_keys: RefCell::default(),
            visible_host: RefCell::default(),
            changed_unique_keys: RefCell::default(),
            changes: RefCell::default(),
        });
        let changes = tab.listen_for_host_cookie_changes(weak_callback(&actor, |actor, cookies: Vec<Cookie>| {
            actor.tell_of_changes_later(&cookies);
        }));
        drop(actor.changes.replace(changes));
        actor
    }

    /// The form of the "cookies" resource.
    pub fn serialize_storage(&self) -> Object {
        storage_resource(
            &self.context,
            &self.tab,
            "cookies",
            "cookies",
            announced_hosts(&self.tab),
            json!({
                "supportsAddItem": true,
                "supportsRemoveAll": true,
                "supportsRemoveAllSessionCookies": true,
                "supportsRemoveItem": true,
            }),
        )
    }

    /// The cookies of the storage host, or none if the tab shows another one by now. Each request looks its cookies up
    /// here, as a client names cookies itself and must not reach those of other sites.
    fn cookies_of(&self, host: &str) -> Vec<Cookie> {
        if self.tab.storage_host().as_deref() != Some(host) {
            return Vec::new();
        }
        self.tab.cookies()
    }

    fn get_store_objects(&self, data: &Object, reply: Reply) {
        let Some(host) = reply.required::<&str>(data, "host") else {
            return;
        };
        let mut cookies: Vec<(String, Cookie)> = self
            .cookies_of(host)
            .into_iter()
            .map(|cookie| (unique_key(&cookie), cookie))
            .collect();
        // NB: What is known of the cookies that the client did not ask for stays as it is, so that it hears of changes.
        let asks_for_all = data.get("names").is_none_or(Value::is_null);
        if asks_for_all && announced_storage_host(&self.tab).as_deref() == Some(host) {
            self.set_visible(host, cookies.iter().map(|(key, _)| key.clone()).collect());
        }
        cookies.retain(|(key, _)| is_requested_name(data, key));
        cookies.sort_by(|(left_key, left), (right_key, right)| {
            (&left.name, &left.domain, left.path.len(), left_key).cmp(&(
                &right.name,
                &right.domain,
                right.path.len(),
                right_key,
            ))
        });
        reply.send(store_objects_page(data, &cookies, |(key, cookie)| {
            serialize_cookie(key, cookie)
        }));
    }

    fn edit_item(&self, data: &Object, reply: Reply) {
        let Some(edit) = reply.required::<&Object>(data, "data") else {
            return;
        };
        let Some(field) = reply.required::<&str>(edit, "field") else {
            return;
        };
        let Some(new_value) = reply.required::<&Value>(edit, "newValue") else {
            return;
        };
        reply.send(to_storage_operation_result(&self.edit_cookie(edit, field, new_value)));
    }

    fn edit_cookie(&self, edit: &Object, field: &str, new_value: &Value) -> Result<(), String> {
        let text = string_from_devtools_value(new_value).ok_or("Missing cookie value")?;
        let host = match edit.string("host") {
            Some(host) => host.to_owned(),
            None => self.tab.storage_host().ok_or(HOST_NOT_AVAILABLE)?,
        };
        let cookies = self.cookies_of(&host);
        let old_cookie = find_edited_cookie(&cookies, edit, field).ok_or("The cookie is gone")?;
        let mut cookie = old_cookie.clone();
        match field {
            "name" => cookie.name = text,
            "value" => cookie.value = text,
            "host" => cookie.domain = cookie_domain_of_attribute(&text),
            "path" => cookie.path = text,
            "expires" => set_expiry(&mut cookie, new_value, &text)?,
            "isSecure" => cookie.secure = parse_bool(&text).ok_or("Cookie secure flag must be true or false")?,
            "isHttpOnly" => {
                cookie.http_only = parse_bool(&text).ok_or("Cookie HTTP-only flag must be true or false")?;
            }
            "sameSite" => cookie.same_site = SameSite::from_string(&text),
            _ => return Err("This field cannot be changed".to_owned()),
        }
        self.tab.set_cookie(Some(old_cookie), &cookie)
    }

    fn add_item(&self, data: &Object, reply: Reply) {
        let Some(name) = reply.required::<&str>(data, "guid") else {
            return;
        };
        reply.send(to_storage_operation_result(&self.add_cookie(name, data.string("host"))));
    }

    fn add_cookie(&self, name: &str, host: Option<&str>) -> Result<(), String> {
        let host = match host {
            Some(host) => host.to_owned(),
            None => announced_storage_host(&self.tab).ok_or("No storage host is available for this page")?,
        };
        let (Some(url), Some(domain)) = (
            basic_parse(&host, BasicParseOptions::default()),
            storage_host_name(&host),
        ) else {
            return Err("Cannot add a cookie for this storage host".to_owned());
        };
        let now = UnixDateTime::now();
        let cookie = Cookie {
            name: name.to_owned(),
            value: "value".to_owned(),
            same_site: SameSite::Lax,
            creation_time: now,
            last_access_time: now,
            expiry_time: session_cookie_expiry_time(),
            domain,
            path: "/".to_owned(),
            secure: url.scheme() == "https",
            http_only: false,
            host_only: true,
            persistent: false,
            partition_key: String::new(),
        };
        self.tab.set_cookie(None, &cookie)
    }

    fn remove_item(&self, data: &Object, reply: Reply) {
        let Some(host) = reply.required::<&str>(data, "host") else {
            return;
        };
        let Some(key) = reply.required::<&str>(data, "name") else {
            return;
        };
        self.remove_cookies(host, |cookie| has_unique_key(cookie, key));
        reply.done();
    }

    fn remove_all(&self, data: &Object, reply: Reply, should_remove: impl Fn(&Cookie) -> bool) {
        let Some(host) = reply.required::<&str>(data, "host") else {
            return;
        };
        let domain = data.string("domain");
        self.remove_cookies(host, |cookie| {
            domain.is_none_or(|domain| cookie.domain == domain) && should_remove(cookie)
        });
        reply.done();
    }

    fn remove_cookies(&self, host: &str, should_remove: impl Fn(&Cookie) -> bool) {
        let mut cookies = self.cookies_of(host);
        cookies.retain(should_remove);
        self.tab.delete_cookies(cookies);
    }

    fn set_visible(&self, host: &str, unique_keys: HashSet<String>) {
        self.visible_host.replace(Some(host.to_owned()));
        self.visible_unique_keys.replace(unique_keys);
    }

    /// Cookies of the tab were added, changed or deleted. Telling of it takes all cookies of the tab, so that is done
    /// once for all that a page changes together.
    fn tell_of_changes_later(self: &Rc<Self>, cookies: &[Cookie]) {
        if cookies.is_empty() {
            return;
        }
        let mut changed_unique_keys = self.changed_unique_keys.borrow_mut();
        if changed_unique_keys.is_empty() {
            let actor = Rc::downgrade(self);
            self.context.defer(move || {
                if let Some(actor) = actor.upgrade() {
                    actor.tell_of_changes();
                }
            });
        }
        changed_unique_keys.extend(cookies.iter().map(unique_key));
    }

    fn tell_of_changes(&self) {
        let changed_unique_keys = self.changed_unique_keys.take();
        // NB: During a navigation, the cookies are those of a page that the client has not heard of yet.
        let Some(host) = announced_storage_host(&self.tab) else {
            return;
        };
        if self.tab.storage_host().as_ref() != Some(&host) {
            return;
        }

        let current_keys: HashSet<String> = self.cookies_of(&host).iter().map(unique_key).collect();
        let was_visible = |key: &String| {
            self.visible_host.borrow().as_ref() == Some(&host) && self.visible_unique_keys.borrow().contains(key)
        };
        let mut added = Vec::new();
        let mut changed = Vec::new();
        let mut deleted = Vec::new();
        for key in changed_unique_keys {
            match (was_visible(&key), current_keys.contains(&key)) {
                (true, true) => changed.push(key),
                (false, true) => added.push(key),
                (true, false) => deleted.push(key),
                (false, false) => {}
            }
        }
        self.set_visible(&host, current_keys);

        let mut update = Object::new();
        for (kind, keys) in [("added", added), ("changed", changed), ("deleted", deleted)] {
            if !keys.is_empty() {
                update.insert(kind.to_owned(), json!({ "cookies": { (host.as_str()): keys } }));
            }
        }
        if !update.is_empty() {
            self.context.emit(json!({ "type": "storesUpdate", "data": update }));
        }
    }
}

impl Actor for CookiesActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getFields" => reply.send(json!({ "value": fields() })),
            "getStoreObjects" => self.get_store_objects(&data, reply),
            "editItem" => self.edit_item(&data, reply),
            "addItem" => self.add_item(&data, reply),
            "removeItem" => self.remove_item(&data, reply),
            "removeAll" => self.remove_all(&data, reply, |_| true),
            "removeAllSessionCookies" => self.remove_all(&data, reply, |cookie| !cookie.persistent),
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        drop(self.changes.take());
    }
}

fn fields() -> Vec<Value> {
    use StorageFieldType::{Hidden, Immutable, Mutable, Private};
    [
        ("uniqueKey", Private),
        ("name", Mutable),
        ("value", Mutable),
        ("host", Mutable),
        ("path", Mutable),
        ("expires", Mutable),
        ("size", Immutable),
        ("isHttpOnly", Mutable),
        ("isSecure", Mutable),
        ("sameSite", Immutable),
        ("lastAccessed", Immutable),
        ("creationTime", Hidden),
        ("updateTime", Hidden),
        ("hostOnly", Hidden),
        ("partitionKey", Immutable),
    ]
    .map(|(name, field_type)| define_storage_field(name, field_type))
    .to_vec()
}

// NB: Cookies of different partitions may share a name, domain and path, so the partition key is part of the identity.
fn unique_key(cookie: &Cookie) -> String {
    [
        cookie.name.as_str(),
        &cookie.domain,
        &cookie.path,
        &cookie.partition_key,
    ]
    .join(UNIQUE_KEY_SEPARATOR)
}

/// Whether the client means the cookie by the key. It may leave an empty partition key out.
fn has_unique_key(cookie: &Cookie, key: &str) -> bool {
    let own_key = unique_key(cookie);
    own_key == key || own_key.strip_suffix(UNIQUE_KEY_SEPARATOR) == Some(key)
}

fn serialize_cookie(unique_key: &str, cookie: &Cookie) -> Value {
    let expires = if cookie.persistent {
        cookie.expiry_time.milliseconds_since_epoch()
    } else {
        0
    };
    let same_site = match cookie.same_site {
        SameSite::Default => "",
        same_site => same_site.as_str(),
    };
    json!({
        "uniqueKey": unique_key,
        "name": cookie.name,
        "value": cookie.value,
        "host": cookie.domain,
        "path": cookie.path,
        "expires": expires,
        "size": cookie.name.len() + cookie.value.len(),
        "isHttpOnly": cookie.http_only,
        "isSecure": cookie.secure,
        "sameSite": same_site,
        "lastAccessed": cookie.last_access_time.milliseconds_since_epoch(),
        "creationTime": cookie.creation_time.milliseconds_since_epoch(),
        "updateTime": cookie.creation_time.milliseconds_since_epoch(),
        "hostOnly": cookie.host_only,
        "partitionKey": cookie.partition_key,
    })
}

/// The cookie that the edit is for. Its "items" have the values of the row, where the edited one may be the new one.
fn find_edited_cookie<'a>(cookies: &'a [Cookie], edit: &Object, field: &str) -> Option<&'a Cookie> {
    let items = edit.object("items")?;
    if let Some(key) = items.string("uniqueKey")
        && let Some(cookie) = cookies.iter().find(|cookie| has_unique_key(cookie, key))
    {
        return Some(cookie);
    }

    let old_value = |name: &str| {
        if field == name {
            edit.get("oldValue").and_then(string_from_devtools_value)
        } else {
            items.string(name).map(str::to_owned)
        }
    };
    let (name, domain, path) = (old_value("name")?, old_value("host")?, old_value("path")?);
    let partition_key = items.string("partitionKey").unwrap_or_default();
    cookies.iter().find(|cookie| {
        cookie.name == name && cookie.domain == domain && cookie.path == path && cookie.partition_key == partition_key
    })
}

fn session_cookie_expiry_time() -> UnixDateTime {
    UnixDateTime::from_unix_time_parts(3000, 1, 1, 0, 0, 0, 0)
}

/// Takes the milliseconds since the epoch, a date as the "Expires" attribute has it, or "Session".
fn set_expiry(cookie: &mut Cookie, value: &Value, text: &str) -> Result<(), &'static str> {
    if text.is_empty() || text == "Session" {
        cookie.persistent = false;
        cookie.expiry_time = session_cookie_expiry_time();
        return Ok(());
    }
    // NB: The conversion of a number that is too large, or has a fraction, gives the closest one.
    let milliseconds = integer::<i64>(value)
        .or_else(|| value.as_f64().map(|milliseconds| milliseconds as i64))
        .or_else(|| text.trim().parse().ok());
    cookie.expiry_time = milliseconds
        .map(UnixDateTime::from_milliseconds_since_epoch)
        .or_else(|| parse_cookie_date(text))
        .ok_or("Cookie expiry date is invalid")?;
    cookie.persistent = true;
    Ok(())
}

fn parse_bool(text: &str) -> Option<bool> {
    if text.eq_ignore_ascii_case("true") {
        Some(true)
    } else if text.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::{HostCall, HostTopic};
    use crate::reply::error;
    use crate::scope::Scope;

    const HOST: &str = "https://example.com";

    fn cookie(name: &str, domain: &str, path: &str) -> Cookie {
        Cookie {
            name: name.to_owned(),
            value: "one".to_owned(),
            same_site: SameSite::Default,
            creation_time: UnixDateTime::from_seconds_since_epoch(10),
            last_access_time: UnixDateTime::from_seconds_since_epoch(20),
            expiry_time: UnixDateTime::from_seconds_since_epoch(30),
            domain: domain.to_owned(),
            path: path.to_owned(),
            secure: false,
            http_only: false,
            host_only: false,
            persistent: false,
            partition_key: String::new(),
        }
    }

    struct Fixture {
        bench: TestBench,
        client: TestClient,
        actor: Rc<CookiesActor>,
    }

    impl Fixture {
        fn new(cookies: &[Cookie]) -> Self {
            let bench = TestBench::new();
            let client = bench.open(Scope::OneTab(TAB));
            let actor = CookiesActor::register(&client.context(), &client.inspected_tab(TAB));
            let fixture = Self { bench, client, actor };
            fixture.set_cookies(cookies);
            fixture
        }

        fn set_cookies(&self, cookies: &[Cookie]) {
            self.bench.host.set_call_result(HostCall::Cookies, Ok(json!(cookies)));
        }

        #[track_caller]
        fn request(&self, kind: &str, parameters: Value) -> Value {
            let mut packet = json!({ "to": self.actor.context.name(), "type": kind });
            for (name, value) in parameters.as_object().unwrap() {
                packet[name] = value.clone();
            }
            self.client.request(packet)
        }

        #[track_caller]
        fn edit(&self, cookie: &Cookie, field: &str, new_value: Value) -> Value {
            let items = serialize_cookie(&unique_key(cookie), cookie);
            let edit = json!({
                "host": HOST, "field": field, "oldValue": items[field], "newValue": new_value, "items": items,
            });
            self.request("editItem", json!({ "data": edit }))["errorString"].take()
        }

        /// What the actor changed since the last time.
        fn changes(&self) -> Vec<(HostCall, Value)> {
            let calls = self.bench.host.take_calls().into_iter();
            calls
                .filter(|call| call.0 != HostCall::Cookies)
                .map(|(call, _, arguments)| (call, arguments))
                .collect()
        }
    }

    #[test]
    fn the_resource_names_the_host_of_the_tab() {
        let fixture = Fixture::new(&[]);
        assert_eq!(
            Value::Object(fixture.actor.serialize_storage()).to_string(),
            json!({
                "actor": fixture.actor.context.name(),
                "browsingContextID": TAB,
                "innerWindowId": 1,
                "resourceId": "cookies-1",
                "hosts": { (HOST): [] },
                "resourceKey": "cookies",
                "traits": {
                    "supportsAddItem": true,
                    "supportsRemoveAll": true,
                    "supportsRemoveAllSessionCookies": true,
                    "supportsRemoveItem": true,
                },
            })
            .to_string()
        );
        let fields = fixture.request("getFields", json!({}));
        assert_eq!(
            fields["value"][0],
            json!({ "name": "uniqueKey", "editable": false, "private": true })
        );
        assert_eq!(fields["value"].as_array().unwrap().len(), 15);
    }

    #[test]
    fn cookies_come_sorted_with_all_members() {
        let mut first = cookie("alpha", "example.com", "/");
        first.persistent = true;
        first.http_only = true;
        first.same_site = SameSite::Lax;
        let cookies = [
            cookie("beta", "example.com", "/"),
            cookie("alpha", "example.com", "/nested"),
            first.clone(),
            cookie("other", "other.example", "/"),
        ];
        let fixture = Fixture::new(&cookies);
        let objects = fixture.request("getStoreObjects", json!({ "host": HOST, "names": null }));
        assert_eq!(objects["offset"], 0);
        assert_eq!(objects["total"], 3);
        let sep = UNIQUE_KEY_SEPARATOR;
        assert_eq!(
            objects["data"][0].to_string(),
            json!({
                "uniqueKey": format!("alpha{sep}example.com{sep}/{sep}"),
                "name": "alpha",
                "value": "one",
                "host": "example.com",
                "path": "/",
                "expires": 30_000,
                "size": 8,
                "isHttpOnly": true,
                "isSecure": false,
                "sameSite": "Lax",
                "lastAccessed": 20_000,
                "creationTime": 10_000,
                "updateTime": 10_000,
                "hostOnly": false,
                "partitionKey": "",
            })
            .to_string()
        );
        assert_eq!(objects["data"][1]["path"], "/nested");
        assert_eq!(objects["data"][2]["expires"], 0);
        assert_eq!(objects["data"][2]["sameSite"], "");

        let names = json!({ "host": HOST, "names": [unique_key(&first)] });
        assert_eq!(fixture.request("getStoreObjects", names)["total"], 1);
    }

    #[test]
    fn cookies_of_other_hosts_are_out_of_reach() {
        let other = cookie("other", "other.example", "/");
        let fixture = Fixture::new(&[cookie("own", "example.com", "/"), other.clone()]);
        let other_host = "https://other.example";
        assert_eq!(
            fixture.request("getStoreObjects", json!({ "host": other_host }))["total"],
            0
        );
        for host in [HOST, other_host] {
            let items = serialize_cookie(&unique_key(&other), &other);
            let edit =
                json!({ "host": host, "field": "host", "oldValue": "", "newValue": "example.com", "items": items });
            let reply = fixture.request("editItem", json!({ "data": edit }));
            assert_eq!(reply["errorString"], "The cookie is gone");
            fixture.request("removeItem", json!({ "host": host, "name": unique_key(&other) }));
            fixture.request("removeAll", json!({ "host": host, "domain": "other.example" }));
        }
        fixture.request("removeAll", json!({ "host": other_host }));
        fixture.request("removeAllSessionCookies", json!({ "host": other_host }));
        let reply = fixture.request("addItem", json!({ "guid": "new", "host": other_host }));
        assert!(reply["errorString"].is_string());
        assert_eq!(fixture.changes(), []);
    }

    #[test]
    fn a_cookie_cannot_move_to_another_host() {
        let own = cookie("own", "example.com", "/");
        let fixture = Fixture::new(std::slice::from_ref(&own));
        assert!(fixture.edit(&own, "host", json!("other.example")).is_string());
        assert_eq!(fixture.changes(), []);
        assert_eq!(fixture.edit(&own, "host", json!(".Example.com")), Value::Null);
        assert_eq!(fixture.changes()[0].1["cookie"]["domain"], "example.com");
    }

    #[test]
    fn edits_change_one_field() {
        let old = cookie("alpha", "example.com", "/");
        let mut partitioned = old.clone();
        partitioned.partition_key = "https://top.example".to_owned();
        let fixture = Fixture::new(&[old.clone(), partitioned.clone()]);
        let edit = |field: &str, new_value: Value, change: &dyn Fn(&mut Cookie)| {
            let mut expected = partitioned.clone();
            change(&mut expected);
            assert_eq!(fixture.edit(&partitioned, field, new_value), Value::Null);
            let arguments = json!({ "oldCookie": partitioned, "cookie": expected });
            assert_eq!(fixture.changes(), [(HostCall::SetCookie, arguments)]);
        };
        edit("name", json!("beta"), &|cookie| "beta".clone_into(&mut cookie.name));
        edit("value", json!(5), &|cookie| "5".clone_into(&mut cookie.value));
        edit("path", json!("/a"), &|cookie| "/a".clone_into(&mut cookie.path));
        edit("isSecure", json!(true), &|cookie| cookie.secure = true);
        edit("isHttpOnly", json!("TRUE"), &|cookie| cookie.http_only = true);
        let expires = |seconds: i64| {
            move |cookie: &mut Cookie| {
                cookie.persistent = true;
                cookie.expiry_time = UnixDateTime::from_seconds_since_epoch(seconds);
            }
        };
        edit("expires", json!(3_000_000), &expires(3000));
        edit("expires", json!("3000000"), &expires(3000));
        edit("expires", json!("Thu, 01 Jan 1970 00:50:00 GMT"), &expires(3000));
        edit("expires", json!("Session"), &|cookie| {
            cookie.expiry_time = session_cookie_expiry_time();
        });

        assert_eq!(
            fixture.edit(&old, "expires", json!("not a date")),
            "Cookie expiry date is invalid"
        );
        assert!(fixture.edit(&old, "isSecure", json!("perhaps")).is_string());
        assert!(fixture.edit(&old, "value", json!(null)).is_string());
        assert!(fixture.edit(&old, "size", json!(3)).is_string());
        assert_eq!(fixture.changes(), []);
        fixture
            .bench
            .host
            .set_call_result(HostCall::SetCookie, Err("Invalid cookie name"));
        assert_eq!(fixture.edit(&old, "name", json!("a\nb")), "Invalid cookie name");
    }

    #[test]
    fn an_edit_finds_its_cookie_without_a_key() {
        let old = cookie("alpha", "example.com", "/");
        let fixture = Fixture::new(std::slice::from_ref(&old));
        let edit = json!({
            "field": "name",
            "oldValue": "alpha",
            "newValue": "beta",
            "items": { "uniqueKey": "nonsense", "name": "beta", "host": "example.com", "path": "/" },
        });
        let reply = fixture.request("editItem", json!({ "data": edit }));
        assert_eq!(reply["errorString"], Value::Null);
        assert_eq!(fixture.changes()[0].1["oldCookie"]["name"], "alpha");
    }

    #[test]
    fn cookies_are_added_and_removed() {
        let mut persistent = cookie("persistent", "example.com", "/");
        persistent.persistent = true;
        let session = cookie("session", "example.com", "/");
        let fixture = Fixture::new(&[persistent.clone(), session.clone()]);

        let reply = fixture.request("addItem", json!({ "guid": "new", "host": HOST }));
        assert_eq!(reply["errorString"], Value::Null);
        let changes = fixture.changes();
        let added = &changes[0].1["cookie"];
        assert_eq!(
            [&added["name"], &added["value"], &added["domain"]],
            ["new", "value", "example.com"]
        );
        assert_eq!(
            [&added["secure"], &added["hostOnly"], &added["persistent"]],
            [true, true, false]
        );

        let deleted = |cookies: &[&Cookie]| [(HostCall::DeleteCookies, json!({ "cookies": cookies }))];
        let to = json!({ "from": fixture.actor.context.name() });
        // The client may leave the partition key out.
        let key = unique_key(&session);
        let key = key.strip_suffix(UNIQUE_KEY_SEPARATOR).unwrap();
        assert_eq!(fixture.request("removeItem", json!({ "host": HOST, "name": key })), to);
        assert_eq!(fixture.changes(), deleted(&[&session]));
        fixture.request("removeAllSessionCookies", json!({ "host": HOST, "domain": null }));
        assert_eq!(fixture.changes(), deleted(&[&session]));
        fixture.request("removeAll", json!({ "host": HOST, "domain": "example.com" }));
        assert_eq!(fixture.changes(), deleted(&[&persistent, &session]));
        fixture.request("removeAll", json!({ "host": HOST, "domain": "www.example.com" }));
        assert_eq!(fixture.changes(), []);
    }

    #[test]
    fn changes_are_told_apart() {
        let alpha = cookie("alpha", "example.com", "/");
        let beta = cookie("beta", "example.com", "/");
        let fixture = Fixture::new(std::slice::from_ref(&alpha));
        fixture.request("getStoreObjects", json!({ "host": HOST }));
        let change = |now: &[Cookie], changed: &Cookie| {
            fixture.set_cookies(now);
            fixture
                .bench
                .event(HostTopic::HostCookieChanges, &json!([changed]), &[]);
            fixture.client.take_packets()
        };
        let update = |kind: &str, cookie: &Cookie| {
            [json!({
                "type": "storesUpdate",
                "data": { (kind): { "cookies": { (HOST): [unique_key(cookie)] } } },
                "from": fixture.actor.context.name(),
            })]
        };
        let both = [alpha.clone(), beta.clone()];
        assert_eq!(change(&both, &beta), update("added", &beta));
        assert_eq!(change(&both, &alpha), update("changed", &alpha));
        assert_eq!(change(std::slice::from_ref(&beta), &alpha), update("deleted", &alpha));
        fixture.set_cookies(&both);
        fixture.bench.host.take_calls();
        for changed in [&alpha, &beta, &alpha] {
            fixture.actor.tell_of_changes_later(std::slice::from_ref(changed));
        }
        fixture.bench.pump();
        let packets = fixture.client.take_packets();
        assert_eq!(packets.len(), 1);
        assert_eq!(
            packets[0]["data"]["added"]["cookies"][HOST],
            json!([unique_key(&alpha)])
        );
        assert_eq!(
            packets[0]["data"]["changed"]["cookies"][HOST],
            json!([unique_key(&beta)])
        );
        assert_eq!(fixture.bench.host.take_calls().len(), 1);

        let none: [Value; 0] = [];
        assert_eq!(change(&[beta], &cookie("other", "other.example", "/")), none);
        // The tab already shows another page, which the client has not heard of.
        fixture.bench.host.set_url(TAB, "https://sub.example.com/");
        assert_eq!(change(&[], &alpha), none);
    }

    #[test]
    fn requests_without_their_parameters() {
        let fixture = Fixture::new(&[]);
        for (kind, parameters) in [
            ("getStoreObjects", json!({ "host": 1 })),
            ("editItem", json!({ "data": [] })),
            ("editItem", json!({ "data": { "field": "name" } })),
            ("addItem", json!({})),
            ("removeItem", json!({ "host": HOST })),
            ("removeAll", json!({})),
            ("removeAllSessionCookies", json!({})),
        ] {
            assert_eq!(fixture.request(kind, parameters)["error"], error::MISSING_PARAMETER);
        }
        let edit = json!({ "data": { "field": "name", "newValue": "a" } });
        assert!(fixture.request("editItem", edit)["errorString"].is_string());
        assert_eq!(
            fixture.request("nonsense", json!({}))["error"],
            error::UNRECOGNIZED_PACKET_TYPE
        );
        fixture.bench.host.set_url(TAB, "about:blank");
        let add = json!({ "guid": "a", "host": "about:blank" });
        assert!(fixture.request("addItem", add)["errorString"].is_string());
    }
}
