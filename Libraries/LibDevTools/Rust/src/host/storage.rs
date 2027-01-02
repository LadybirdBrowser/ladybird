/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cookies, web storage and IndexedDB.
//!
//! The methods for cookies and web storage only reach what belongs to the host of the page that the tab shows at the
//! time. A client names hosts and cookies itself, and gets no others by that.

use ak::time::UnixDateTime;
use libhttp_rust::cookie::{SameSite, domain_matches};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};

use super::{Browser, HostCall, HostRequest, HostTopic, InspectedTab, Subscription, time};
use crate::json::Object;
use crate::session::TAB_NOT_AVAILABLE;
use crate::storage_helpers::{storage_host_for_url, storage_host_name};

pub(crate) const HOST_NOT_AVAILABLE: &str = "Storage host is not available";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// "Default", "None", "Strict" or "Lax".
    #[serde(serialize_with = "serialize_same_site", deserialize_with = "deserialize_same_site")]
    pub same_site: SameSite,
    /// All times are in nanoseconds since the epoch.
    #[serde(with = "time")]
    pub creation_time: UnixDateTime,
    #[serde(with = "time")]
    pub last_access_time: UnixDateTime,
    #[serde(with = "time")]
    pub expiry_time: UnixDateTime,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub persistent: bool,
    /// The top-level site that a cookie of a third party belongs to. It is empty for a cookie of a first party, and
    /// part of what tells cookies apart.
    pub partition_key: String,
}

impl Cookie {
    /// Whether the cookie is sent to the storage host, such as "https://example.com".
    pub fn matches_storage_host(&self, storage_host: &str) -> bool {
        storage_host_name(storage_host).is_some_and(|host| {
            if self.host_only {
                self.domain == host
            } else {
                domain_matches(&host, &self.domain)
            }
        })
    }
}

fn serialize_same_site<S: Serializer>(same_site: &SameSite, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(same_site.as_str())
}

fn deserialize_same_site<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SameSite, D::Error> {
    String::deserialize(deserializer).map(|same_site| SameSite::from_string(&same_site))
}

/// `"localStorage"` or `"sessionStorage"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageEndpoint {
    LocalStorage,
    SessionStorage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageItem {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageChangeType {
    Added,
    Changed,
    Deleted,
    Cleared,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageChange {
    pub endpoint: StorageEndpoint,
    pub host: String,
    #[serde(rename = "type")]
    pub change_type: StorageChangeType,
    /// Missing if all items were cleared.
    pub key: Option<String>,
}

impl InspectedTab {
    /// The storage host of the page that the tab shows now, such as "https://example.com".
    ///
    /// NB: This asks the host, as `url()` may still be that of the page before.
    pub fn storage_host(&self) -> Option<String> {
        Browser::new(self.session.clone())
            .tab_list()
            .ok()?
            .iter()
            .find(|tab| tab.id == self.id())
            .and_then(|tab| storage_host_for_url(&tab.url))
    }

    fn check_storage_host(&self, host: &str) -> Result<(), String> {
        if self.storage_host().as_deref() == Some(host) {
            Ok(())
        } else {
            Err(HOST_NOT_AVAILABLE.to_owned())
        }
    }

    /// The cookies that are sent to the host of the tab.
    pub fn cookies(&self) -> Vec<Cookie> {
        let cookies = self.call(HostCall::Cookies, &json!({})).unwrap_or_default();
        self.retain_own_cookies(cookies)
    }

    /// Stores a cookie, in place of the old one if there is one. Both have to belong to the host of the tab.
    pub fn set_cookie(&self, old_cookie: Option<&Cookie>, cookie: &Cookie) -> Result<(), String> {
        let host = self.storage_host().ok_or(TAB_NOT_AVAILABLE)?;
        if !old_cookie
            .into_iter()
            .chain([cookie])
            .all(|it| it.matches_storage_host(&host))
        {
            return Err("The cookie is for another site".to_owned());
        }
        self.call(
            HostCall::SetCookie,
            &json!({ "oldCookie": old_cookie, "cookie": cookie }),
        )
    }

    /// Deletes those of the cookies that belong to the host of the tab.
    pub fn delete_cookies(&self, cookies: Vec<Cookie>) {
        let cookies = self.retain_own_cookies(cookies);
        if !cookies.is_empty() {
            self.tell(HostCall::DeleteCookies, &json!({ "cookies": cookies }));
        }
    }

    /// Tells of the cookies of the host of the tab that changed. A deleted one has expired.
    pub fn listen_for_host_cookie_changes(&self, on_change: impl Fn(Vec<Cookie>) + 'static) -> Subscription {
        let tab = self.clone();
        self.subscribe(HostTopic::HostCookieChanges, &json!({}), move |cookies| {
            on_change(tab.retain_own_cookies(cookies));
        })
    }

    fn retain_own_cookies(&self, mut cookies: Vec<Cookie>) -> Vec<Cookie> {
        let host = self.storage_host();
        cookies.retain(|cookie| host.as_deref().is_some_and(|host| cookie.matches_storage_host(host)));
        cookies
    }

    pub fn inspect_storage(
        &self,
        endpoint: StorageEndpoint,
        on_answer: impl FnOnce(Result<Vec<StorageItem>, String>) + 'static,
    ) {
        self.request(HostRequest::InspectStorage, &json!({ "endpoint": endpoint }), on_answer);
    }

    /// Gives the value that the item had before.
    pub fn set_storage_item(
        &self,
        endpoint: StorageEndpoint,
        host: &str,
        key: &str,
        value: &str,
    ) -> Result<Option<String>, String> {
        self.check_storage_host(host)?;
        self.call(
            HostCall::SetStorageItem,
            &json!({ "endpoint": endpoint, "host": host, "key": key, "value": value }),
        )
    }

    /// Gives the value that the item had before.
    pub fn remove_storage_item(
        &self,
        endpoint: StorageEndpoint,
        host: &str,
        key: &str,
    ) -> Result<Option<String>, String> {
        self.check_storage_host(host)?;
        self.call(
            HostCall::RemoveStorageItem,
            &json!({ "endpoint": endpoint, "host": host, "key": key }),
        )
    }

    pub fn clear_storage(&self, endpoint: StorageEndpoint, host: &str) -> Result<(), String> {
        self.check_storage_host(host)?;
        self.call(HostCall::ClearStorage, &json!({ "endpoint": endpoint, "host": host }))
    }

    /// Tells of changes to both endpoints, whatever host they are for.
    pub fn listen_for_storage_changes(&self, on_change: impl Fn(StorageChange) + 'static) -> Subscription {
        self.subscribe(HostTopic::StorageChanges, &json!({}), on_change)
    }

    /// Gives an object with an array of databases for each host.
    pub fn inspect_indexed_database_storage(&self, on_answer: impl FnOnce(Result<Object, String>) + 'static) {
        self.request(HostRequest::InspectIndexedDatabaseStorage, &json!({}), on_answer);
    }

    pub fn inspect_indexed_database_objects(
        &self,
        host: &str,
        names: Option<&Vec<Value>>,
        options: &Object,
        on_answer: impl FnOnce(Result<Object, String>) + 'static,
    ) {
        self.request(
            HostRequest::InspectIndexedDatabaseObjects,
            &json!({ "host": host, "names": names, "options": options }),
            on_answer,
        );
    }

    pub fn delete_indexed_database(
        &self,
        host: &str,
        name: &str,
        on_answer: impl FnOnce(Result<Object, String>) + 'static,
    ) {
        self.request(
            HostRequest::DeleteIndexedDatabase,
            &json!({ "host": host, "name": name }),
            on_answer,
        );
    }

    pub fn clear_indexed_database_object_store(
        &self,
        host: &str,
        name: &str,
        on_answer: impl FnOnce(Result<Object, String>) + 'static,
    ) {
        self.request(
            HostRequest::ClearIndexedDatabaseObjectStore,
            &json!({ "host": host, "name": name }),
            on_answer,
        );
    }

    pub fn delete_indexed_database_record(
        &self,
        host: &str,
        name: &str,
        on_answer: impl FnOnce(Result<Object, String>) + 'static,
    ) {
        self.request(
            HostRequest::DeleteIndexedDatabaseRecord,
            &json!({ "host": host, "name": name }),
            on_answer,
        );
    }

    pub fn listen_for_indexed_database_changes(&self, on_change: impl Fn(Object) + 'static) -> Subscription {
        self.subscribe(HostTopic::IndexedDatabaseChanges, &json!({}), on_change)
    }
}
