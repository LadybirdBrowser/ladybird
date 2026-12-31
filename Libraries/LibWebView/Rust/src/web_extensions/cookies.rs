/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the cookies API. The Hub's cookie jar keeps the cookies; this decides which of them an extension
//! sees, reads the details of a call, and says how the Hub sets or removes a cookie for it.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies

use libhttp_rust::cookie::{cookie_contains_invalid_control_character, path_matches};
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use serde_json::{Map, Value, json};

use super::manifest::Manifest;
use super::parse_url;
use super::tabs::{details, optional_bool, optional_string};

/// The ID of the store of the cookies of the session that is not private, as other browsers name it.
pub const DEFAULT_STORE_ID: &str = "firefox-default";

/// The ID of the store of the cookies of private sessions, which only extensions that run in private windows may use.
pub const PRIVATE_STORE_ID: &str = "firefox-private";

/// A window or download always uses the cookie store of its session.
pub(super) fn check_store(store: &str, is_private: bool, has_cookies_permission: bool) -> Result<(), String> {
    if !has_cookies_permission {
        return Err(format!("No permission for cookieStoreId: {store}"));
    }
    match store {
        DEFAULT_STORE_ID if is_private => {
            Err("Illegal to set non-private cookieStoreId in a private window".to_owned())
        }
        PRIVATE_STORE_ID if !is_private => {
            Err("Illegal to set private cookieStoreId in a non-private window".to_owned())
        }
        DEFAULT_STORE_ID | PRIVATE_STORE_ID => Ok(()),
        _ if store.starts_with("firefox-container-") => Err("Contextual identities are currently disabled".to_owned()),
        _ => Err(format!("Illegal cookieStoreId: {store}")),
    }
}

/// The most cookies that getAll() gives. It rejects a call that matches more.
// FIXME: Give every matching cookie, once the answer can come in parts.
pub const MAX_GET_ALL_COOKIES: usize = 10_000;

/// The longest name and value of a cookie together, in bytes, as the cookie jar takes them.
const MAX_NAME_AND_VALUE_LENGTH: usize = 4096;

/// The longest domain and path of a cookie, in bytes, as the cookie jar takes them.
const MAX_ATTRIBUTE_LENGTH: usize = 1024;

/// The longest that a cookie lives, as the cookie jar caps it.
const MAX_COOKIE_AGE_MS: f64 = (libhttp_rust::cookie::MAXIMUM_COOKIE_AGE_IN_SECONDS * 1000) as f64;

/// A cookie of the cookie jar, as the Hub describes it in JSON.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JarCookie {
    pub name: String,
    pub value: String,
    /// The domain without a leading ".".
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// The name of the API: "no_restriction", "lax", "strict" or "unspecified".
    pub same_site: &'static str,
    /// In milliseconds since the epoch, or none for a session cookie.
    pub expiry_ms: Option<f64>,
    pub creation_ms: f64,
    /// The serialized top-level site of a cookie set in a third-party context, or empty.
    pub partition_key: String,
    /// Whether the cookie is in the jar of the private session.
    pub is_private: bool,
}

const SAME_SITE_NAMES: [&str; 4] = ["no_restriction", "lax", "strict", "unspecified"];

impl JarCookie {
    /// Reads a cookie that the Hub describes, or none if the JSON is not one.
    pub fn from_json(json: &Value) -> Option<Self> {
        let string = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_owned);
        let boolean = |key: &str| json.get(key).and_then(Value::as_bool);
        let same_site = json.get("sameSite").and_then(Value::as_str)?;
        Some(Self {
            name: string("name")?,
            value: string("value")?,
            domain: string("domain")?,
            host_only: boolean("hostOnly")?,
            path: string("path")?,
            secure: boolean("secure")?,
            http_only: boolean("httpOnly")?,
            same_site: SAME_SITE_NAMES.into_iter().find(|name| *name == same_site)?,
            expiry_ms: json.get("expiry").and_then(Value::as_f64),
            creation_ms: json.get("creation").and_then(Value::as_f64)?,
            partition_key: string("partitionKey")?,
            is_private: boolean("private").unwrap_or(false),
        })
    }

    /// Reads the cookies that the Hub describes as a JSON list, leaving out those that expired.
    pub fn list_from_json(json: &str, now_ms: f64) -> Vec<Self> {
        let Ok(Value::Array(list)) = serde_json::from_str::<Value>(json) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(Self::from_json)
            .filter(|cookie| cookie.expiry_ms.is_none_or(|expiry| expiry >= now_ms))
            .collect()
    }

    /// What names the cookie in the jar, as JSON, which the Hub reads to remove it.
    pub fn key_json(&self) -> Value {
        json!({
            "name": self.name,
            "domain": self.domain,
            "hostOnly": self.host_only,
            "path": self.path,
            "partitionKey": self.partition_key,
            "private": self.is_private,
        })
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/PartitionKey
    // NB: The jar keeps a cookie in the partition of a top-level site only if it was set in a context of another site,
    //     or in one with an ancestor of another site, so a partitioned cookie always has a cross-site ancestor.
    fn partition_key_json(&self) -> Value {
        if self.partition_key.is_empty() {
            return Value::Null;
        }
        json!({ "topLevelSite": self.partition_key, "hasCrossSiteAncestor": true })
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/Cookie
    // NB: As other browsers do, the cookie is there with its value also if it is HttpOnly.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("name".to_owned(), json!(self.name));
        object.insert("value".to_owned(), json!(self.value));
        let domain = if self.host_only {
            self.domain.clone()
        } else {
            format!(".{}", self.domain)
        };
        object.insert("domain".to_owned(), json!(domain));
        object.insert("hostOnly".to_owned(), json!(self.host_only));
        object.insert("path".to_owned(), json!(self.path));
        object.insert("secure".to_owned(), json!(self.secure));
        object.insert("httpOnly".to_owned(), json!(self.http_only));
        object.insert("sameSite".to_owned(), json!(self.same_site));
        object.insert("session".to_owned(), json!(self.expiry_ms.is_none()));
        // NB: The browser has no first-party isolation.
        object.insert("firstPartyDomain".to_owned(), json!(""));
        object.insert("partitionKey".to_owned(), self.partition_key_json());
        if let Some(expiry) = self.expiry_ms {
            object.insert("expirationDate".to_owned(), json!(expiry / 1000.0));
        }
        object.insert("storeId".to_owned(), json!(store_id(self.is_private)));
        Value::Object(object)
    }
}

/// What the cookie jar of the Hub decides for a URL, so that the API follows the rules of the jar.
pub struct JarRules<'a> {
    /// The serialized site of the URL, as the jar partitions by it, if it has one.
    pub site_of: &'a dyn Fn(&str) -> Option<String>,
    /// Whether a request to the URL goes over a connection that the jar counts as secure.
    pub is_secure: &'a dyn Fn(&str) -> bool,
    /// Whether the host gets the cookies of the domain that are not host-only.
    pub domain_matches: &'a dyn Fn(&str, &str) -> bool,
}

/// The cookies that an extension with the cookies permission may see and change: those that its host permissions grant.
#[derive(Debug)]
pub struct CookieAccess {
    hosts: MatchPatternSet,
    /// Whether the extension runs in private windows, and so may use the private store.
    pub private_browsing_allowed: bool,
}

impl CookieAccess {
    /// What the extension with the manifest may do with cookies, if it has the cookies permission.
    pub fn new(manifest: &Manifest) -> Option<Self> {
        if !manifest.permissions.has("cookies") {
            return None;
        }
        // NB: The manifest parser left out each host permission that is not a valid match pattern.
        let hosts = MatchPatternSet::parse(manifest.permissions.hosts.iter().map(String::as_str)).unwrap_or_default();
        Some(Self {
            hosts,
            private_browsing_allowed: false,
        })
    }

    fn sees(&self, cookie: &JarCookie, rules: &JarRules) -> bool {
        let http_is_secure = (rules.is_secure)(&format!("http://{}/", cookie.domain));
        self.hosts.grants_cookie_of(
            &cookie.domain,
            cookie.host_only,
            cookie.secure,
            http_is_secure,
            rules.domain_matches,
        )
    }

    /// The arguments of cookies.onChanged for a change of the cookie, as JSON, if the extension sees it. `cause` is
    /// one of the causes of the API.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/onChanged
    pub fn changed_event(&self, cookie: &JarCookie, removed: bool, cause: &str, rules: &JarRules) -> Option<String> {
        if !self.sees(cookie, rules) || (cookie.is_private && !self.private_browsing_allowed) {
            return None;
        }
        Some(json!([{ "removed": removed, "cookie": cookie.to_json(), "cause": cause }]).to_string())
    }
}

/// What the Hub does for a call of the cookies API.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The call resolves with the value.
    Result(Value),
    /// The Hub sets the cookie in the jar, as a Set-Cookie header of a response from the URL would, then answers with
    /// set_result().
    Set(CookieToSet),
    /// The Hub removes the cookie from the jar, and the call resolves with the value.
    Remove { cookie: JarCookie, result: Value },
}

/// A cookie that an extension sets, as the fields of a parsed Set-Cookie header of a response from `url`.
#[derive(Debug, Default, PartialEq)]
pub struct CookieToSet {
    pub url: String,
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: Option<String>,
    pub secure: bool,
    pub http_only: bool,
    /// The SameSite attribute, in the names of Set-Cookie: "None", "Lax", "Strict", or none.
    pub same_site: Option<&'static str>,
    /// In milliseconds since the epoch, or none for a session cookie.
    pub expiry_ms: Option<f64>,
    /// The top-level site whose partition the cookie goes to, as the jar serializes it, if it is partitioned.
    pub partition_site: Option<String>,
    /// Whether the cookie goes to the jar of the private session.
    pub is_private: bool,
}

impl CookieToSet {
    /// The cookie as JSON, which the Hub reads.
    pub fn to_json(&self) -> Value {
        json!({
            "url": self.url,
            "name": self.name,
            "value": self.value,
            "domain": self.domain,
            "path": self.path,
            "secure": self.secure,
            "httpOnly": self.http_only,
            "sameSite": self.same_site,
            "expiry": self.expiry_ms,
            "partitionSite": self.partition_site,
            "private": self.is_private,
        })
    }

    /// Reads the JSON of to_json() again.
    pub fn from_json(json: &str) -> Option<Self> {
        let json: Value = serde_json::from_str(json).ok()?;
        let string = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_owned);
        let boolean = |key: &str| json.get(key).and_then(Value::as_bool).unwrap_or(false);
        Some(Self {
            url: string("url")?,
            name: string("name")?,
            value: string("value")?,
            domain: string("domain"),
            path: string("path"),
            secure: boolean("secure"),
            http_only: boolean("httpOnly"),
            same_site: json
                .get("sameSite")
                .and_then(Value::as_str)
                .and_then(|name| ["None", "Lax", "Strict"].into_iter().find(|known| *known == name)),
            expiry_ms: json.get("expiry").and_then(Value::as_f64),
            partition_site: string("partitionSite"),
            is_private: boolean("private"),
        })
    }
}

/// Which partitions a call looks at.
#[derive(Debug, PartialEq)]
enum Partition {
    Unpartitioned,
    Any,
    Site {
        site: String,
        has_cross_site_ancestor: Option<bool>,
    },
}

/// The store that a call names, if it is one that the extension may use.
enum Store {
    Default,
    Private,
    /// A store that does not exist, which a query finds nothing in.
    Missing(String),
}

impl Store {
    fn is_private(&self) -> bool {
        matches!(self, Self::Private)
    }
}

pub(super) fn store_id(is_private: bool) -> &'static str {
    if is_private { PRIVATE_STORE_ID } else { DEFAULT_STORE_ID }
}

/// The cookie stores that there are, with the tabs that use them, and the store of the calling page.
pub struct Stores<'a> {
    pub tab_ids: &'a [u64],
    /// The tabs of the private session, if there is one, and with it the private store.
    pub private_tab_ids: Option<&'a [u64]>,
    /// Whether the page that calls is in a private session, whose store is the private one.
    pub caller_is_private: bool,
}

const INVALID_PARTITION_KEY: &str = "Invalid value for 'partitionKey' attribute";

/// Checks that the details have only the properties, as other browsers check them against their schema.
fn expect_properties(details: &Map<String, Value>, properties: &[&str]) -> Result<(), String> {
    match details.keys().find(|key| !properties.contains(&key.as_str())) {
        Some(key) => Err(format!(
            "Unexpected property \"{}\"",
            key.chars().take(64).collect::<String>()
        )),
        None => Ok(()),
    }
}

fn required_string<'a>(details: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    optional_string(details, key)?.ok_or_else(|| format!("Property \"{key}\" is required"))
}

fn store(details: &Map<String, Value>, access: &CookieAccess, stores: &Stores) -> Result<Store, String> {
    let is_private = match optional_string(details, "storeId")? {
        None => stores.caller_is_private,
        Some(DEFAULT_STORE_ID) => false,
        Some(PRIVATE_STORE_ID) => true,
        Some(other) => return Ok(Store::Missing(other.chars().take(64).collect())),
    };
    if !is_private {
        return Ok(Store::Default);
    }
    // NB: As other browsers answer an extension that may not run in private windows.
    if !access.private_browsing_allowed {
        return Err("Extension disallowed access to the private cookies storeId.".to_owned());
    }
    // NB: The private store is there only while a private session is.
    if stores.private_tab_ids.is_none() {
        return Ok(Store::Missing(PRIVATE_STORE_ID.to_owned()));
    }
    Ok(Store::Private)
}

/// Whether a call may look at every partition, as getAll() may with a partition key without a top-level site.
#[derive(Clone, Copy, PartialEq)]
enum EveryPartition {
    Allowed,
    NotAllowed,
}

/// The partitions that the details name.
fn partition(
    details: &Map<String, Value>,
    every_partition: EveryPartition,
    rules: &JarRules,
) -> Result<Partition, String> {
    let key = match details.get("partitionKey") {
        None | Some(Value::Null) => return Ok(Partition::Unpartitioned),
        Some(Value::Object(key)) => key,
        Some(_) => return Err(INVALID_PARTITION_KEY.to_owned()),
    };
    expect_properties(key, &["topLevelSite", "hasCrossSiteAncestor"])?;
    let top_level_site = optional_string(key, "topLevelSite")?;
    let has_cross_site_ancestor = optional_bool(key, "hasCrossSiteAncestor")?;
    match top_level_site {
        // NB: An empty site names the unpartitioned cookies, which have no cross-site ancestor.
        None if has_cross_site_ancestor.is_some() => Err(INVALID_PARTITION_KEY.to_owned()),
        Some("") if has_cross_site_ancestor == Some(true) => Err(INVALID_PARTITION_KEY.to_owned()),
        None if every_partition == EveryPartition::Allowed => Ok(Partition::Any),
        None | Some("") => Ok(Partition::Unpartitioned),
        Some(top_level_site) => {
            let site = (rules.site_of)(top_level_site).ok_or(INVALID_PARTITION_KEY)?;
            Ok(Partition::Site {
                site,
                has_cross_site_ancestor,
            })
        }
    }
}

/// The URL that a query restricts the cookies to: those that a request to it would send.
struct QueryUrl {
    host: String,
    path: String,
    is_secure: bool,
    /// The serialized site of the URL, as the jar partitions by it.
    site: Option<String>,
}

impl QueryUrl {
    fn parse(text: &str, rules: &JarRules) -> Option<Self> {
        let url = parse_url(text)?;
        let host = url
            .serialized_host()
            .filter(|host| !host.is_empty())?
            .to_ascii_lowercase();
        Some(Self {
            host,
            path: url.serialize_path().to_owned(),
            is_secure: (rules.is_secure)(url.as_str()),
            site: (rules.site_of)(url.as_str()),
        })
    }

    fn matches(&self, cookie: &JarCookie, rules: &JarRules) -> bool {
        let domain_matches = if cookie.host_only {
            self.host == cookie.domain
        } else {
            (rules.domain_matches)(&self.host, &cookie.domain)
        };
        domain_matches && (!cookie.secure || self.is_secure) && path_matches(&self.path, &cookie.path)
    }
}

/// What a query looks for.
#[derive(Default)]
struct Query<'a> {
    url: Option<QueryUrl>,
    name: Option<&'a str>,
    /// Without a leading ".", in lowercase, as the jar keeps domains.
    domain: Option<String>,
    path: Option<&'a str>,
    secure: Option<bool>,
    session: Option<bool>,
    partition: Option<Partition>,
    /// Whether the query can find nothing, as for a store or a first-party domain that no cookie has.
    finds_nothing: bool,
    /// Whether the query looks in the private store.
    is_private: bool,
}

impl Query<'_> {
    fn matches(&self, cookie: &JarCookie, rules: &JarRules) -> bool {
        if self.is_private != cookie.is_private
            || self.url.as_ref().is_some_and(|url| !url.matches(cookie, rules))
            || self.name.is_some_and(|name| name != cookie.name)
            || self.path.is_some_and(|path| path != cookie.path)
            || self.secure.is_some_and(|secure| secure != cookie.secure)
            || self
                .session
                .is_some_and(|session| session != cookie.expiry_ms.is_none())
        {
            return false;
        }
        // NB: As other browsers do, a domain names itself and its subdomains.
        if let Some(domain) = &self.domain
            && *domain != cookie.domain
            && !cookie.domain.ends_with(&format!(".{domain}"))
        {
            return false;
        }
        match &self.partition {
            None | Some(Partition::Unpartitioned) => cookie.partition_key.is_empty(),
            Some(Partition::Any) => true,
            Some(Partition::Site {
                site,
                has_cross_site_ancestor,
            }) => {
                // NB: A partitioned cookie of the jar always has a cross-site ancestor. Its partition is that of its
                //     URL's own site only for a context with a cross-site ancestor, so a query for that partition
                //     without one finds nothing, while for a URL of another site, that it has one goes without saying.
                let is_cross_site = self.url.as_ref().is_some_and(|url| url.site.as_ref() != Some(site));
                *site == cookie.partition_key && (*has_cross_site_ancestor != Some(false) || is_cross_site)
            }
        }
    }
}

/// The cookies that the extension sees which the query finds, in the order that a request sends them in: those with
/// longer paths first, then those made earlier.
fn find<'a>(access: &CookieAccess, query: &Query, cookies: &'a [JarCookie], rules: &JarRules) -> Vec<&'a JarCookie> {
    if query.finds_nothing {
        return Vec::new();
    }
    let mut found: Vec<&JarCookie> = cookies
        .iter()
        .filter(|cookie| access.sees(cookie, rules) && query.matches(cookie, rules))
        .collect();
    found.sort_by(|a, b| {
        b.path
            .len()
            .cmp(&a.path.len())
            .then(a.creation_ms.total_cmp(&b.creation_ms))
    });
    found
}

/// The query of get() and remove(), for the cookie with the name that a request to the URL would send.
fn query_of_one<'a>(
    access: &CookieAccess,
    details: &'a Map<String, Value>,
    stores: &Stores,
    rules: &JarRules,
) -> Result<Query<'a>, String> {
    expect_properties(details, &["url", "name", "storeId", "firstPartyDomain", "partitionKey"])?;
    let url = required_string(details, "url")?;
    let name = required_string(details, "name")?;
    let store = store(details, access, stores)?;
    let first_party_domain = optional_string(details, "firstPartyDomain")?;
    let partition = partition(details, EveryPartition::NotAllowed, rules)?;
    let url = QueryUrl::parse(url, rules);
    Ok(Query {
        finds_nothing: url.is_none()
            || matches!(store, Store::Missing(_))
            || first_party_domain.is_some_and(|domain| !domain.is_empty()),
        is_private: store.is_private(),
        url,
        name: Some(name),
        partition: Some(partition),
        ..Query::default()
    })
}

fn get_all(
    access: &CookieAccess,
    details: &Map<String, Value>,
    cookies: &[JarCookie],
    stores: &Stores,
    rules: &JarRules,
) -> Result<Value, String> {
    expect_properties(
        details,
        &[
            "url",
            "name",
            "domain",
            "path",
            "secure",
            "session",
            "storeId",
            "firstPartyDomain",
            "partitionKey",
        ],
    )?;
    let store = store(details, access, stores)?;
    let url = optional_string(details, "url")?;
    let first_party_domain = optional_string(details, "firstPartyDomain")?;
    let query_url = url.and_then(|url| QueryUrl::parse(url, rules));
    let domain = optional_string(details, "domain")?.map(|domain| {
        let domain = domain.to_ascii_lowercase();
        domain.strip_prefix('.').map(str::to_owned).unwrap_or(domain)
    });
    let query = Query {
        finds_nothing: (url.is_some() && query_url.is_none())
            || matches!(store, Store::Missing(_))
            || first_party_domain.is_some_and(|domain| !domain.is_empty()),
        url: query_url,
        name: optional_string(details, "name")?,
        domain,
        path: optional_string(details, "path")?,
        secure: optional_bool(details, "secure")?,
        session: optional_bool(details, "session")?,
        partition: Some(partition(details, EveryPartition::Allowed, rules)?),
        is_private: store.is_private(),
    };
    let found = find(access, &query, cookies, rules);
    if found.len() > MAX_GET_ALL_COOKIES {
        return Err(format!(
            "More than {MAX_GET_ALL_COOKIES} cookies match, which is more than getAll() gives"
        ));
    }
    Ok(Value::Array(found.into_iter().map(JarCookie::to_json).collect()))
}

/// Whether the name or value has a character that a Set-Cookie header cannot carry in it, or a space at either end,
/// which other browsers refuse too. A name may not have "=" either.
fn has_invalid_character(text: &str, is_name: bool) -> bool {
    cookie_contains_invalid_control_character(text)
        || text.contains(';')
        || (is_name && text.contains('='))
        // NB: A Set-Cookie header loses the spaces and tabs at either end, so the cookie would not be the one asked for.
        || text.starts_with([' ', '\t'])
        || text.ends_with([' ', '\t'])
}

fn cookie_to_set(
    access: &CookieAccess,
    details: &Map<String, Value>,
    stores: &Stores,
    now_ms: f64,
    rules: &JarRules,
) -> Result<CookieToSet, String> {
    expect_properties(
        details,
        &[
            "url",
            "name",
            "value",
            "domain",
            "path",
            "secure",
            "httpOnly",
            "sameSite",
            "expirationDate",
            "storeId",
            "firstPartyDomain",
            "partitionKey",
        ],
    )?;
    let url_text = required_string(details, "url")?;
    let store = store(details, access, stores)?;
    if let Store::Missing(id) = &store {
        return Err(format!("Invalid cookie store id: \"{id}\""));
    }
    let first_party_domain = optional_string(details, "firstPartyDomain")?.unwrap_or("");
    let partition = partition(details, EveryPartition::NotAllowed, rules)?;
    if !first_party_domain.is_empty() && partition != Partition::Unpartitioned {
        return Err("Partitioned cookies cannot have a 'firstPartyDomain' attribute.".to_owned());
    }
    if !first_party_domain.is_empty() {
        return Err("First-party isolation is not supported".to_owned());
    }
    let url = parse_url(url_text).ok_or("The URL is not valid")?;
    // NB: As other browsers do, an extension sets cookies only for the http and https URLs that it has access to.
    if !matches!(url.scheme(), "http" | "https") || !access.hosts.grants_host_of(&url) {
        return Err("Permission denied to set the cookie".to_owned());
    }
    let name = optional_string(details, "name")?.unwrap_or("");
    let value = optional_string(details, "value")?.unwrap_or("");
    if name.len() + value.len() > MAX_NAME_AND_VALUE_LENGTH {
        return Err(format!(
            "The name and value are longer than {MAX_NAME_AND_VALUE_LENGTH} bytes"
        ));
    }
    if has_invalid_character(name, true) || has_invalid_character(value, false) {
        return Err("The name or value has a character that a cookie cannot have".to_owned());
    }
    let attribute = |key: &str| -> Result<Option<&str>, String> {
        let text = optional_string(details, key)?;
        if text.is_some_and(|text| text.len() > MAX_ATTRIBUTE_LENGTH || has_invalid_character(text, false)) {
            return Err(format!("The {key} is not valid"));
        }
        Ok(text)
    };
    // NB: As a Set-Cookie header does, a leading "." of the domain does not count, and a path that does not start
    //     with "/" is the default path of the URL.
    let domain = attribute("domain")?.map(libhttp_rust::cookie::cookie_domain_of_attribute);
    let path = attribute("path")?
        .filter(|path| path.starts_with('/'))
        .map(str::to_owned);
    let same_site = match optional_string(details, "sameSite")? {
        None | Some("unspecified") => None,
        Some("no_restriction") => Some("None"),
        Some("lax") => Some("Lax"),
        Some("strict") => Some("Strict"),
        Some(_) => return Err("sameSite is not one of its values".to_owned()),
    };
    let expiry_ms = match details.get("expirationDate") {
        None | Some(Value::Null) => None,
        Some(Value::Number(seconds)) => {
            let seconds = seconds.as_f64().ok_or("expirationDate is not a number")?;
            // NB: As the jar does for a Set-Cookie header, a cookie lives no longer than the longest age.
            Some((seconds * 1000.0).clamp(0.0, now_ms + MAX_COOKIE_AGE_MS).floor())
        }
        Some(_) => return Err("expirationDate is not a number".to_owned()),
    };
    let partition_site = match partition {
        // NB: partition() gives set() no query of every partition.
        Partition::Unpartitioned | Partition::Any => None,
        Partition::Site {
            site,
            has_cross_site_ancestor,
        } => {
            // NB: The jar keeps a cookie of a URL in the partition of the URL's own site only for a context with a
            //     cross-site ancestor.
            if has_cross_site_ancestor != Some(true) && (rules.site_of)(url.as_str()).as_ref() == Some(&site) {
                return Err(INVALID_PARTITION_KEY.to_owned());
            }
            Some(site)
        }
    };
    let secure = optional_bool(details, "secure")?.unwrap_or(false);
    // NB: The extension sees a Secure cookie of a host that it may reach over http only, where the jar counts http to
    //     that host as secure. So that it is not told that a cookie it set could not be, it may not set one there.
    if secure {
        // NB: As for a Set-Cookie header, the jar takes an empty domain as none, so that the cookie is of the host only.
        let domain_attribute = domain.clone().filter(|domain| !domain.is_empty());
        let host_only = domain_attribute.is_none();
        let cookie_domain = domain_attribute
            .or_else(|| url.serialized_host().map(str::to_ascii_lowercase))
            .unwrap_or_default();
        let http_is_secure = (rules.is_secure)(&format!("http://{cookie_domain}/"));
        if !access
            .hosts
            .grants_cookie_of(&cookie_domain, host_only, true, http_is_secure, rules.domain_matches)
        {
            return Err("Permission denied to set the cookie".to_owned());
        }
    }
    Ok(CookieToSet {
        url: url.as_str().to_owned(),
        name: name.to_owned(),
        value: value.to_owned(),
        domain,
        path,
        secure,
        http_only: optional_bool(details, "httpOnly")?.unwrap_or(false),
        same_site,
        expiry_ms,
        partition_site,
        is_private: store.is_private(),
    })
}

/// Runs the function of the cookies API with the arguments, for an extension with the access, on the cookies of the
/// jars that are not expired, in the stores that there are.
pub fn handle(
    access: &CookieAccess,
    function: &str,
    arguments: &[Value],
    cookies: &[JarCookie],
    stores: &Stores,
    now_ms: f64,
    rules: &JarRules,
) -> Result<Outcome, String> {
    match function {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/get
        "get" => {
            let query = query_of_one(access, details(arguments)?, stores, rules)?;
            let found = find(access, &query, cookies, rules);
            Ok(Outcome::Result(
                found.first().map_or(Value::Null, |cookie| cookie.to_json()),
            ))
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/getAll
        "getAll" => get_all(access, details(arguments)?, cookies, stores, rules).map(Outcome::Result),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/set
        "set" => cookie_to_set(access, details(arguments)?, stores, now_ms, rules).map(Outcome::Set),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/remove
        "remove" => {
            let details = details(arguments)?;
            let query = query_of_one(access, details, stores, rules)?;
            let Some(cookie) = find(access, &query, cookies, rules)
                .first()
                .map(|cookie| (*cookie).clone())
            else {
                return Ok(Outcome::Result(Value::Null));
            };
            let result = json!({
                "url": details.get("url"),
                "name": cookie.name,
                "storeId": store_id(cookie.is_private),
                "firstPartyDomain": "",
                "partitionKey": cookie.partition_key_json(),
            });
            Ok(Outcome::Remove { cookie, result })
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies/getAllCookieStores
        // NB: As other browsers do, a store is there only if a tab uses it.
        "getAllCookieStores" => {
            if !arguments.is_empty() {
                return Err("Wrong number of arguments".to_owned());
            }
            let mut list = Vec::new();
            if !stores.tab_ids.is_empty() {
                list.push(json!({ "id": DEFAULT_STORE_ID, "tabIds": stores.tab_ids, "incognito": false }));
            }
            if access.private_browsing_allowed
                && let Some(tab_ids) = stores.private_tab_ids.filter(|tab_ids| !tab_ids.is_empty())
            {
                list.push(json!({ "id": PRIVATE_STORE_ID, "tabIds": tab_ids, "incognito": true }));
            }
            Ok(Outcome::Result(Value::Array(list)))
        }
        _ => Err(format!("cookies.{function}() is not supported")),
    }
}

/// The answer to set() once the Hub set the cookie in the jar, given the cookie that the jar took, if it did not ignore
/// it: that cookie, or null if it expired already and so only removed the cookie that it would replace, or an error if
/// the jar ignored it.
pub fn set_result(
    access: &CookieAccess,
    set: &CookieToSet,
    stored: Option<&JarCookie>,
    now_ms: f64,
    rules: &JarRules,
) -> Result<Value, String> {
    // NB: The jar ignores a cookie that a Set-Cookie header could not set, such as one for another domain or a public
    //     suffix, a Secure one from an insecure URL, or one whose name has a prefix whose rules it does not follow.
    let Some(stored) = stored.filter(|cookie| access.sees(cookie, rules)) else {
        return Err(format!(
            "The cookie {} could not be set",
            set.name.chars().take(64).collect::<String>()
        ));
    };
    if stored.expiry_ms.is_some_and(|expiry| expiry < now_ms) {
        return Ok(Value::Null);
    }
    Ok(stored.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_000_000_000_000.0;

    fn access(hosts: &[&str]) -> CookieAccess {
        CookieAccess {
            hosts: MatchPatternSet::parse(hosts.iter().copied()).unwrap(),
            private_browsing_allowed: false,
        }
    }

    fn site_of(url: &str) -> Option<String> {
        let url = parse_url(url)?;
        let host = url.serialized_host()?;
        let labels: Vec<&str> = host.split('.').collect();
        let site = labels[labels.len().saturating_sub(2)..].join(".");
        Some(format!("{}://{site}", url.scheme()))
    }

    // NB: apps.example.net stands for a public suffix here.
    fn domain_matches(host: &str, domain: &str) -> bool {
        libhttp_rust::cookie::domain_matches(host, domain)
            && !(domain == "example.net" && host.ends_with("apps.example.net"))
    }

    // NB: As the jar does, a connection to the local machine counts as secure.
    fn is_secure(url: &str) -> bool {
        parse_url(url).is_some_and(|url| {
            url.scheme() == "https"
                || url
                    .serialized_host()
                    .is_some_and(|host| host == "localhost" || host.ends_with(".localhost"))
        })
    }

    const RULES: JarRules = JarRules {
        site_of: &site_of,
        is_secure: &is_secure,
        domain_matches: &domain_matches,
    };

    fn cookie(name: &str, domain: &str, host_only: bool, path: &str) -> JarCookie {
        JarCookie {
            name: name.to_owned(),
            value: "v".to_owned(),
            domain: domain.to_owned(),
            host_only,
            path: path.to_owned(),
            same_site: "unspecified",
            creation_ms: NOW,
            ..JarCookie::default()
        }
    }

    const STORES: Stores = Stores {
        tab_ids: &[1, 2],
        private_tab_ids: None,
        caller_is_private: false,
    };

    fn call(access: &CookieAccess, function: &str, details: Value, cookies: &[JarCookie]) -> Result<Outcome, String> {
        handle(access, function, &[details], cookies, &STORES, NOW, &RULES)
    }

    #[test]
    fn only_an_extension_that_runs_in_private_windows_uses_the_private_store() {
        let mut allowed = access(&["<all_urls>"]);
        allowed.private_browsing_allowed = true;
        let cookies = [
            cookie("default", "a.example.com", true, "/"),
            JarCookie {
                is_private: true,
                ..cookie("private", "a.example.com", true, "/")
            },
        ];
        let open = Stores {
            private_tab_ids: Some(&[3]),
            ..STORES
        };
        let get_all = |access: &CookieAccess, stores: &Stores, details: Value| {
            names(handle(access, "getAll", &[details], &cookies, stores, NOW, &RULES))
        };
        assert_eq!(get_all(&allowed, &open, json!({})), ["default"]);
        assert_eq!(
            get_all(&allowed, &open, json!({ "storeId": "firefox-private" })),
            ["private"]
        );
        // NB: The default store of a page in a private session is the private one.
        let from_private_page = Stores {
            caller_is_private: true,
            ..open
        };
        assert_eq!(get_all(&allowed, &from_private_page, json!({})), ["private"]);
        assert!(get_all(&allowed, &STORES, json!({ "storeId": "firefox-private" })).is_empty());
        assert_eq!(
            handle(
                &access(&["<all_urls>"]),
                "getAll",
                &[json!({ "storeId": "firefox-private" })],
                &cookies,
                &open,
                NOW,
                &RULES
            ),
            Err("Extension disallowed access to the private cookies storeId.".to_owned())
        );
        let Ok(Outcome::Result(stores)) = handle(&allowed, "getAllCookieStores", &[], &cookies, &open, NOW, &RULES)
        else {
            panic!("getAllCookieStores() failed");
        };
        assert_eq!(
            stores,
            json!([
                { "id": DEFAULT_STORE_ID, "tabIds": [1, 2], "incognito": false },
                { "id": PRIVATE_STORE_ID, "tabIds": [3], "incognito": true }
            ])
        );
        let set = |stores: &Stores| match handle(
            &allowed,
            "set",
            &[json!({ "url": "https://a.example.com/", "storeId": "firefox-private" })],
            &[],
            stores,
            NOW,
            &RULES,
        ) {
            Ok(Outcome::Set(cookie)) => Ok(cookie.is_private),
            Ok(outcome) => panic!("not a cookie to set: {outcome:?}"),
            Err(error) => Err(error),
        };
        assert_eq!(set(&open), Ok(true));
        assert!(set(&STORES).is_err());
        assert!(
            allowed
                .changed_event(&cookies[1], false, "explicit", &RULES)
                .is_some_and(|event| event.contains(PRIVATE_STORE_ID))
        );
        assert!(
            access(&["<all_urls>"])
                .changed_event(&cookies[1], false, "explicit", &RULES)
                .is_none()
        );
    }

    fn names(outcome: Result<Outcome, String>) -> Vec<String> {
        let Ok(Outcome::Result(Value::Array(list))) = outcome else {
            panic!("not a list: {outcome:?}");
        };
        list.iter()
            .map(|cookie| cookie["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_host_under_a_public_suffix_gets_no_cookies_of_a_domain_above_it() {
        let cookies = [
            cookie("above", "example.net", false, "/"),
            cookie("own", "a.apps.example.net", false, "/"),
        ];
        for hosts in ["*://a.apps.example.net/*", "*://*.apps.example.net/*"] {
            assert_eq!(names(call(&access(&[hosts]), "getAll", json!({}), &cookies)), ["own"]);
        }
        let details = json!({ "url": "https://a.apps.example.net/" });
        assert_eq!(
            names(call(&access(&["<all_urls>"]), "getAll", details, &cookies)),
            ["own"]
        );
    }

    #[test]
    fn host_access_decides_which_cookies_an_extension_sees() {
        let cookies = [
            cookie("host", "a.example.com", true, "/"),
            cookie("domain", "example.com", false, "/"),
            cookie("other", "other.org", true, "/"),
            JarCookie {
                secure: true,
                ..cookie("secure", "a.example.com", true, "/")
            },
        ];
        let everything = json!({});
        assert_eq!(
            names(call(
                &access(&["*://a.example.com/*"]),
                "getAll",
                everything.clone(),
                &cookies
            )),
            ["host", "domain", "secure"]
        );
        // NB: A domain cookie goes to the subdomains that a pattern names, but a host-only one only to its host.
        assert_eq!(
            names(call(
                &access(&["https://*.b.example.com/*"]),
                "getAll",
                everything.clone(),
                &cookies
            )),
            ["domain"]
        );
        assert_eq!(
            names(call(
                &access(&["http://a.example.com:8080/*"]),
                "getAll",
                everything.clone(),
                &cookies
            )),
            ["host", "domain"]
        );
        assert!(names(call(&access(&[]), "getAll", everything.clone(), &cookies)).is_empty());
        assert_eq!(
            names(call(&access(&["<all_urls>"]), "getAll", everything, &cookies)).len(),
            4
        );
        let unseen = access(&["*://a.example.com/*"]);
        let event = unseen.changed_event(&cookies[2], false, "explicit", &RULES);
        assert!(event.is_none());
        let event: Value =
            serde_json::from_str(&unseen.changed_event(&cookies[0], true, "overwrite", &RULES).unwrap()).unwrap();
        assert_eq!(event[0]["cause"], "overwrite");
        assert_eq!(event[0]["removed"], true);
        assert_eq!(event[0]["cookie"]["name"], "host");
    }

    #[test]
    fn queries_match_as_requests_and_filters_do() {
        let all = access(&["<all_urls>"]);
        let cookies = [
            cookie("root", "example.com", false, "/"),
            JarCookie {
                creation_ms: NOW - 1.0,
                ..cookie("deep", "a.example.com", true, "/dir")
            },
            JarCookie {
                secure: true,
                ..cookie("secure", "a.example.com", true, "/")
            },
            JarCookie {
                expiry_ms: Some(NOW + 1000.0),
                ..cookie("lasting", "b.example.com", true, "/")
            },
            JarCookie {
                partition_key: "https://top.org".to_owned(),
                ..cookie("partitioned", "a.example.com", true, "/")
            },
        ];
        let get_all = |details: Value| names(call(&all, "getAll", details, &cookies));
        assert_eq!(
            get_all(json!({ "url": "http://a.example.com/dir/x" })),
            ["deep", "root"]
        );
        assert_eq!(get_all(json!({ "url": "https://a.example.com/" })), ["root", "secure"]);
        assert_eq!(get_all(json!({ "domain": ".A.example.com" })), ["deep", "secure"]);
        assert_eq!(get_all(json!({ "session": false })), ["lasting"]);
        assert_eq!(get_all(json!({ "path": "/dir" })), ["deep"]);
        assert_eq!(get_all(json!({ "secure": true })), ["secure"]);
        assert_eq!(get_all(json!({ "partitionKey": {} })).len(), 5);
        assert_eq!(
            get_all(json!({ "partitionKey": { "topLevelSite": "https://www.top.org/" } })),
            ["partitioned"]
        );
        assert!(get_all(json!({ "firstPartyDomain": "a.example.com" })).is_empty());
        assert!(get_all(json!({ "storeId": "firefox-container-1" })).is_empty());
        assert!(get_all(json!({ "url": "not a URL" })).is_empty());
        assert_eq!(
            call(&all, "getAll", json!({ "storeId": "firefox-private" }), &cookies),
            Err("Extension disallowed access to the private cookies storeId.".to_owned())
        );
        assert!(call(&all, "getAll", json!({ "bogus": 1 }), &cookies).is_err());
        assert!(
            call(
                &all,
                "getAll",
                json!({ "partitionKey": { "hasCrossSiteAncestor": true } }),
                &cookies
            )
            .is_err()
        );

        let Ok(Outcome::Result(found)) = call(
            &all,
            "get",
            json!({ "url": "http://a.example.com/dir", "name": "root" }),
            &cookies,
        ) else {
            panic!("get() failed");
        };
        assert_eq!(
            (
                found["domain"].clone(),
                found["hostOnly"].clone(),
                found["session"].clone()
            ),
            (json!(".example.com"), json!(false), json!(true))
        );
        assert_eq!(found["partitionKey"], Value::Null);
        assert!(call(&all, "get", json!({ "url": "http://a.example.com/" }), &cookies).is_err());
        let Ok(Outcome::Result(found)) = call(
            &all,
            "get",
            json!({ "url": "https://a.example.com/", "name": "partitioned", "partitionKey": { "topLevelSite": "https://top.org" } }),
            &cookies,
        ) else {
            panic!("get() failed");
        };
        assert_eq!(
            found["partitionKey"],
            json!({ "topLevelSite": "https://top.org", "hasCrossSiteAncestor": true })
        );

        let Ok(Outcome::Remove { cookie, result }) = call(
            &all,
            "remove",
            json!({ "url": "http://a.example.com/dir/", "name": "deep" }),
            &cookies,
        ) else {
            panic!("remove() failed");
        };
        assert_eq!(cookie.path, "/dir");
        assert_eq!(result["storeId"], DEFAULT_STORE_ID);
        assert_eq!(
            call(
                &all,
                "remove",
                json!({ "url": "http://c.example.com/", "name": "deep" }),
                &cookies
            ),
            Ok(Outcome::Result(Value::Null))
        );
        assert_eq!(
            call(&all, "getAllCookieStores", Value::Null, &cookies).map(|_| ()),
            Err("Wrong number of arguments".to_owned())
        );
    }

    fn set(access: &CookieAccess, details: Value) -> Result<CookieToSet, String> {
        match call(access, "set", details, &[])? {
            Outcome::Set(cookie) => Ok(cookie),
            outcome => panic!("not a cookie to set: {outcome:?}"),
        }
    }

    #[test]
    fn set_checks_the_cookie_before_the_jar_does() {
        let some = access(&["*://a.example.com/*"]);
        let cookie = set(
            &some,
            json!({ "url": "https://a.example.com/x/y", "name": "n", "value": "v", "domain": ".A.example.com", "path": "rel", "sameSite": "no_restriction", "secure": true, "expirationDate": 1e12 }),
        )
        .unwrap();
        assert_eq!(cookie.domain.as_deref(), Some("a.example.com"));
        assert_eq!(cookie.path, None);
        assert_eq!(cookie.same_site, Some("None"));
        assert_eq!(cookie.expiry_ms, Some(NOW + MAX_COOKIE_AGE_MS));
        // NB: A lone "." stays, so that the jar refuses it as it does in a Set-Cookie header.
        let cookie = set(
            &some,
            json!({ "url": "https://a.example.com/", "name": "n", "domain": "." }),
        )
        .unwrap();
        assert_eq!(cookie.domain.as_deref(), Some("."));
        let cookie = set(
            &some,
            json!({ "url": "https://a.example.com/", "name": "n", "domain": "", "secure": true }),
        )
        .unwrap();
        assert_eq!(cookie.domain.as_deref(), Some(""));
        assert_eq!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "name": "n", "partitionKey": { "topLevelSite": "", "hasCrossSiteAncestor": true } })
            )
            .map(|_| ()),
            Err(INVALID_PARTITION_KEY.to_owned())
        );
        let cookie = set(
            &some,
            json!({ "url": "https://a.example.com/", "name": "n", "partitionKey": { "topLevelSite": "", "hasCrossSiteAncestor": false } }),
        )
        .unwrap();
        assert_eq!(cookie.partition_site, None);
        assert!(set(&some, json!({ "url": "https://b.example.com/", "name": "n" })).is_err());
        assert!(set(&some, json!({ "url": "ftp://a.example.com/", "name": "n" })).is_err());
        assert!(set(&some, json!({ "url": "https://a.example.com/", "name": "a=b" })).is_err());
        assert!(set(&some, json!({ "url": "https://a.example.com/", "value": "a;b" })).is_err());
        assert!(set(&some, json!({ "url": "https://a.example.com/", "value": " v" })).is_err());
        assert!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "value": "x".repeat(4097) })
            )
            .is_err()
        );
        assert!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "name": "n", "path": "/".repeat(1025) })
            )
            .is_err()
        );
        assert!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "name": "n", "sameSite": "bogus" })
            )
            .is_err()
        );
        assert!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "name": "n", "firstPartyDomain": "a" })
            )
            .is_err()
        );
        assert_eq!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "name": "n", "storeId": "x" })
            ),
            Err("Invalid cookie store id: \"x\"".to_owned())
        );
        let partitioned = set(
            &some,
            json!({ "url": "https://a.example.com/", "name": "n", "partitionKey": { "topLevelSite": "https://www.top.org/" } }),
        )
        .unwrap();
        assert_eq!(partitioned.partition_site.as_deref(), Some("https://top.org"));
        assert_eq!(
            set(
                &some,
                json!({ "url": "https://a.example.com/", "name": "n", "partitionKey": { "topLevelSite": "https://example.com" } })
            ),
            Err(INVALID_PARTITION_KEY.to_owned())
        );
    }

    #[test]
    fn set_tells_whether_the_jar_took_the_cookie() {
        let some = access(&["*://a.example.com/*"]);
        let to_set = set(
            &some,
            json!({ "url": "http://a.example.com/", "name": "n", "value": "new", "httpOnly": true }),
        )
        .unwrap();
        assert!(set_result(&some, &to_set, None, NOW, &RULES).is_err());
        let mut stored = cookie("n", "a.example.com", true, "/");
        stored.value = "new".to_owned();
        stored.http_only = true;
        // NB: A cookie that the jar kept for another domain is one that the extension may not see.
        let elsewhere = cookie("n", "b.example.com", true, "/");
        assert!(set_result(&some, &to_set, Some(&elsewhere), NOW, &RULES).is_err());
        let result = set_result(&some, &to_set, Some(&stored), NOW, &RULES).unwrap();
        assert_eq!(
            (result["value"].clone(), result["httpOnly"].clone()),
            (json!("new"), json!(true))
        );
        let expired = set(
            &some,
            json!({ "url": "http://a.example.com/", "name": "n", "expirationDate": 1 }),
        )
        .unwrap();
        assert!(set_result(&some, &expired, None, NOW, &RULES).is_err());
        let gone = JarCookie {
            expiry_ms: Some(1000.0),
            ..stored
        };
        assert_eq!(set_result(&some, &expired, Some(&gone), NOW, &RULES), Ok(Value::Null));
    }

    #[test]
    fn secure_cookies_of_the_local_machine_go_over_http_too() {
        let cookies = [JarCookie {
            secure: true,
            ..cookie("secure", "localhost", true, "/")
        }];
        let local = access(&["http://localhost/*"]);
        assert_eq!(
            names(call(&local, "getAll", json!({ "url": "http://localhost/" }), &cookies)),
            ["secure"]
        );
        let remote = JarCookie {
            secure: true,
            ..cookie("secure", "a.example.com", true, "/")
        };
        assert!(
            names(call(
                &access(&["http://a.example.com/*"]),
                "getAll",
                json!({}),
                &[remote]
            ))
            .is_empty()
        );
    }
}
