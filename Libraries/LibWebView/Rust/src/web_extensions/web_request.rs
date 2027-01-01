/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the webRequest API: the listeners that the pages of an extension added, which requests each
//! listener sees, and what a blocking listener answers.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest
//!
//! An extension sees a request only if it has the host permission for the request's URL, and never a request of the
//! pages of another extension.

use std::collections::BTreeMap;

use libhttp_rust::authentication::{find_a_challenge_for_credentials, parse_challenges};
use liburl_rust::Url;
use liburl_rust::url::{ExcludeFragment, ExtensionFlavor, default_port_for_scheme, is_extension_scheme};
use libwebcommon_rust::fetch::request_body::RequestBody;
use libwebcommon_rust::web_extensions::match_pattern::{MatchPattern, MatchPatternSet};
use serde_json::{Map, Value, json};

use super::extension_uuids::MAX_BLOCKING_LISTENERS_LENGTH;
use super::manifest::Manifest;
use super::parse_url;

/// The events of the API that the Hub fires.
pub const EVENTS: [&str; 9] = [
    "onBeforeRequest",
    "onBeforeSendHeaders",
    "onSendHeaders",
    "onHeadersReceived",
    "onAuthRequired",
    "onResponseStarted",
    "onBeforeRedirect",
    "onCompleted",
    "onErrorOccurred",
];

/// The event of the proxy API, whose listeners are kept with those of webRequest, as they see the same requests, and the
/// requests wait for them in the same way. Each of them blocks.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy/onRequest
pub const PROXY_EVENT: &str = "onProxyRequest";

/// The events whose listeners may block the request, and the events whose listeners may see the headers of the
/// request, or of the response.
const BLOCKING_EVENTS: [&str; 4] = [
    "onBeforeRequest",
    "onBeforeSendHeaders",
    "onHeadersReceived",
    "onAuthRequired",
];
const REQUEST_HEADERS_EVENTS: [&str; 3] = ["onBeforeSendHeaders", "onSendHeaders", PROXY_EVENT];
const RESPONSE_HEADERS_EVENTS: [&str; 5] = [
    "onHeadersReceived",
    "onAuthRequired",
    "onResponseStarted",
    "onBeforeRedirect",
    "onCompleted",
];

/// The bit of a type of `RESOURCE_TYPES` in the set of the types that a listener sees.
fn resource_type_bit(name: &str) -> Option<u32> {
    RESOURCE_TYPES
        .iter()
        .position(|known| *known == name)
        .map(|index| 1 << index)
}

/// The types of request, as Chromium and Firefox name them, that a filter may name.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/ResourceType
pub const RESOURCE_TYPES: [&str; 20] = [
    "beacon",
    "csp_report",
    "font",
    "image",
    "imageset",
    "json",
    "main_frame",
    "media",
    "object",
    "other",
    "ping",
    "script",
    "speculative",
    "stylesheet",
    "sub_frame",
    "web_manifest",
    "websocket",
    "xml_dtd",
    "xmlhttprequest",
    "xslt",
];

/// The most listeners that one document may have, and the most URL patterns of a filter.
const MAX_LISTENERS_PER_DOCUMENT: usize = 1024;
const MAX_FILTER_URLS: usize = 16 * 1024;
/// The most blocking listeners whose filters are kept for the next start.
const MAX_RECORDED_LISTENERS: usize = 64;

/// The longest user name and password that a blocking listener of onAuthRequired may give.
const MAX_CREDENTIAL_LENGTH: usize = 4 * 1024;

/// The longest URL that a blocking listener may redirect a request to.
const MAX_REDIRECT_URL_LENGTH: usize = 2 * 1024 * 1024;

/// The longest data: URL, in bytes as the listener gave it, whose body a blocking listener may answer a request with.
/// This stays below the part of an answer that the renderer sends.
pub const MAX_DATA_REDIRECT_URL_LENGTH: usize = 512 * 1024;

/// The types of request that a blocking listener may answer with the body of a data: URL. The body is the response for
/// the URL of the request, so no type whose response becomes a document or runs as a worker of that URL's origin is
/// here: "script" is also the type of worker scripts, and navigations to data: are refused as other browsers do.
pub const DATA_REDIRECT_TYPES: [&str; 6] = ["font", "image", "imageset", "media", "stylesheet", "xmlhttprequest"];

/// The most headers that a blocking listener may give a request or a response, and the longest name and value of one.
pub(super) const MAX_HEADER_COUNT: usize = 1000;
pub(super) const MAX_HEADER_NAME_LENGTH: usize = 1024;
pub(super) const MAX_HEADER_VALUE_LENGTH: usize = 64 * 1024;

/// The headers of a request that RequestServer manages itself, which a listener may not set.
pub(super) const MANAGED_REQUEST_HEADERS: [&str; 9] = [
    "connection",
    "content-length",
    "host",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
];

/// A header of a request or a response, as its name and value.
pub type Header = (Vec<u8>, Vec<u8>);

/// A document of the extension, by the two parts of its cross-process ID.
pub type DocumentKey = (u64, u64);

#[derive(Debug)]
struct Listener {
    event: String,
    urls: MatchPatternSet,
    /// The patterns of `urls` that may match the requests of web pages, as the extension gave them.
    url_patterns: Vec<String>,
    /// The patterns of `urls` for the extension's own files, as the extension gave them.
    own_file_patterns: Vec<String>,
    /// The types of `RESOURCE_TYPES` that the listener sees, one bit each, or all if there is no such list.
    types: Option<u32>,
    /// The tab and the window whose requests alone the listener sees, if the filter names them.
    tab_id: Option<i64>,
    window_id: Option<i64>,
    /// Whether the listener sees only the requests of private windows, or only those of the others, if the filter says.
    incognito: Option<bool>,
    blocking: bool,
    /// Whether the listener sees the headers of the request or the response that the event is for.
    with_headers: bool,
    /// Whether the listener of onBeforeRequest sees the body of the request.
    with_request_body: bool,
}

/// The tab and the window of a request, and whether it's of a private window.
#[derive(Clone, Copy)]
pub struct RequestPlace {
    pub tab_id: i64,
    pub window_id: i64,
    pub incognito: bool,
}

impl Listener {
    /// Whether the event of the request goes to the listener, of an extension that may see the request.
    fn matches(&self, event: &str, url: &Url, resource_type: &str, place: RequestPlace) -> bool {
        self.event == event
            && self.urls.matches(url)
            && self
                .types
                .is_none_or(|types| resource_type_bit(resource_type).is_some_and(|bit| types & bit != 0))
            && self.tab_id.is_none_or(|tab_id| tab_id == place.tab_id)
            && self.window_id.is_none_or(|window_id| window_id == place.window_id)
            && self.incognito.is_none_or(|incognito| incognito == place.incognito)
    }
}

/// A request that the extension may see, as RequestServer described it.
pub struct RequestInfo<'a> {
    pub web_request_id: u64,
    pub url: &'a str,
    pub method: &'a str,
    pub resource_type: &'a str,
    /// The URL of the document that the request is for, if there is one.
    pub document_url: Option<&'a str>,
    pub parent_document_url: Option<&'a str>,
    /// The headers of the request, for onBeforeSendHeaders.
    pub request_headers: &'a [Header],
    /// The status code and the headers of the response, for onHeadersReceived and the events after it.
    pub status_code: Option<u32>,
    pub status_line: &'a str,
    pub ip: &'a str,
    pub response_headers: &'a [Header],
    /// The headers that the server sent with a response that asks for authentication, if listeners of onHeadersReceived
    /// changed them, for onAuthRequired to name the challenge of the server.
    pub challenge_headers: Option<&'a [Header]>,
    /// Whether the response is one that the HTTP cache stored.
    pub from_cache: bool,
    /// The ID of the tab that the request is for, or -1.
    pub tab_id: i64,
    /// The ID of the window of that tab, or -1.
    pub window_id: i64,
    /// The frame that the request is for, 0 for a top-level one, and its parent, or -1.
    pub frame_id: i64,
    pub parent_frame_id: i64,
    /// The URL that the response redirects to, for onBeforeRedirect.
    pub redirect_url: Option<&'a str>,
    /// The body of the request, for onBeforeRequest, as request_body_json() gives it.
    pub request_body: Option<&'a Value>,
    /// The error that the request failed with, for onErrorOccurred.
    pub error: Option<&'a str>,
    /// Whether the request is one of a private session.
    pub incognito: bool,
}

/// The listeners of one document that a request goes to: those that block it, or those that only see it.
#[derive(Debug, PartialEq)]
pub struct Recipient {
    pub document: DocumentKey,
    pub blocking: bool,
    /// The arguments of the event, as JSON: the IDs of the listeners, and the details of the request.
    pub arguments_json: String,
}

/// The MIME type and the body of a data: URL.
pub type DataResponse = (String, Vec<u8>);

/// Decodes a data: URL that a listener redirects a request to, see parse_blocking_response().
pub type DecodeDataUrl<'a> = &'a dyn Fn(&Url) -> Option<DataResponse>;

/// The user name and the password that a blocking listener of onAuthRequired gives. They are secrets, so they are never
/// printed, and this copy is zeroed as it goes. NB: Zeroing is best effort: the JSON of the answer and the copies on
/// the way to RequestServer are not.
#[derive(Default, PartialEq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Credentials")
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        for string in [&mut self.username, &mut self.password] {
            // SAFETY: Zero bytes are valid UTF-8.
            for byte in unsafe { string.as_bytes_mut() } {
                // SAFETY: The byte is valid to write.
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
        }
    }
}

/// What a blocking listener asked for.
#[derive(Debug, Default, PartialEq)]
pub struct BlockingResponse {
    pub cancel: bool,
    pub redirect_url: Option<String>,
    /// The MIME type and the body of the data: URL that `redirect_url` is, which answer the request in its place.
    pub data_response: Option<DataResponse>,
    /// Why each data: URL that a listener gave for the redirect was passed over, for the extension to be told:
    /// "type" for a request that no data: URL answers, "length", "body" for a URL without one, or "decode".
    pub refused_data_redirects: Vec<&'static str>,
    /// The headers that replace those of the request, for onBeforeSendHeaders, or of the response, for
    /// onHeadersReceived.
    pub headers: Option<Vec<Header>>,
    /// The credentials that answer a request for authentication, for onAuthRequired.
    pub credentials: Option<Credentials>,
}

/// The webRequest listeners of the pages of an extension.
#[derive(Debug)]
pub struct WebRequestListeners {
    host_permissions: MatchPatternSet,
    /// The patterns of `host_permissions`, as the manifest gave them.
    host_permission_patterns: Vec<String>,
    /// Whether the extension has the webRequest permission, and the proxy permission.
    may_observe: bool,
    may_proxy: bool,
    may_block: bool,
    /// Whether the listeners of onAuthRequired may block, which webRequestAuthProvider also allows, as in other browsers.
    may_provide_auth: bool,
    /// Whether webRequest.filterResponseData() may filter the responses that the host permissions grant: with
    /// webRequestBlocking, and from manifest version 3 on also with webRequestFilterResponse, as in other browsers.
    may_filter_responses: bool,
    uuid: String,
    own_origin: String,
    listeners: BTreeMap<DocumentKey, BTreeMap<u64, Listener>>,
    /// The blocking listeners that the background page had when it last ran, until it added its own again.
    primed: Vec<Listener>,
}

/// The recorded listeners that hold requests while the background page starts.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimedListeners {
    All,
    /// Those that choose proxies, without which a request could go out directly.
    OfProxies,
}

/// The type of a request as RESOURCE_TYPES names it.
fn normalized_resource_type(resource_type: &str) -> &str {
    if RESOURCE_TYPES.contains(&resource_type) {
        resource_type
    } else {
        "other"
    }
}

fn origin_of(url: &Url) -> Option<String> {
    let host = url.serialized_host()?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

impl WebRequestListeners {
    /// The listeners of the extension with the manifest, the flavor and the UUID, if it has the webRequest or the proxy
    /// permission.
    pub fn new(manifest: &Manifest, flavor: ExtensionFlavor, uuid: &str) -> Option<Self> {
        if !manifest.permissions.has("webRequest") && !manifest.permissions.has("proxy") {
            return None;
        }
        let mut listeners = Self {
            host_permissions: MatchPatternSet::default(),
            host_permission_patterns: Vec::new(),
            may_observe: false,
            may_proxy: false,
            may_block: false,
            may_provide_auth: false,
            may_filter_responses: false,
            uuid: uuid.to_owned(),
            own_origin: format!("{}://{uuid}", flavor.scheme()),
            listeners: BTreeMap::new(),
            primed: Vec::new(),
        };
        listeners.permissions_did_change(manifest).then_some(listeners)
    }

    /// Takes the permissions of the manifest as they are now, as after the user granted or took away some, for the
    /// requests that start from now on. Returns false if the extension may no longer use webRequest.
    pub fn permissions_did_change(&mut self, manifest: &Manifest) -> bool {
        let permissions = &manifest.permissions;
        // NB: The manifest parser left out each host permission that is not a valid match pattern.
        let Ok(host_permissions) = MatchPatternSet::parse(permissions.hosts.iter().map(String::as_str)) else {
            return false;
        };
        self.host_permissions = host_permissions;
        self.host_permission_patterns = permissions.hosts.clone();
        self.may_observe = permissions.has("webRequest");
        self.may_proxy = permissions.has("proxy");
        self.may_block = permissions.has("webRequestBlocking");
        self.may_provide_auth = permissions.has("webRequestBlocking") || permissions.has("webRequestAuthProvider");
        self.may_filter_responses = self.may_observe
            && permissions.has("webRequestBlocking")
            && (manifest.manifest_version < 3 || permissions.has("webRequestFilterResponse"));
        // NB: A listener keeps no more than it would get if it were added now: one that may no longer block only sees
        //     the requests, and one of the last session that may no longer block holds none.
        let mut listeners = std::mem::take(&mut self.listeners);
        for listeners in listeners.values_mut() {
            listeners.retain(|_, listener| self.may_listen_to(&listener.event));
        }
        for listener in listeners.values_mut().flat_map(BTreeMap::values_mut) {
            listener.blocking &= self.may_block_event(&listener.event);
        }
        self.listeners = listeners;
        let primed = std::mem::take(&mut self.primed);
        self.primed = primed
            .into_iter()
            .filter(|listener| self.may_block_event(&listener.event))
            .collect();
        self.may_observe || self.may_proxy
    }

    /// Whether the permissions of the extension allow listeners of the event.
    fn may_listen_to(&self, event: &str) -> bool {
        if event == PROXY_EVENT {
            self.may_proxy
        } else {
            self.may_observe
        }
    }

    /// Whether the listeners of the event may block requests, and so be waited for.
    pub fn may_block_event(&self, event: &str) -> bool {
        if event == PROXY_EVENT {
            return self.may_proxy;
        }
        self.may_observe && (self.may_block || (event == "onAuthRequired" && self.may_provide_auth))
    }

    /// Runs webRequest.addListener() or webRequest.removeListener() for the document, with its arguments.
    pub fn handle(&mut self, document: DocumentKey, function: &str, arguments: &[Value]) -> Result<(), String> {
        if !self.may_observe {
            return Err("The extension does not have the webRequest permission".to_owned());
        }
        match (function, arguments) {
            ("addListener", [event, ..]) if event == PROXY_EVENT => Err("The event is not supported".to_owned()),
            ("addListener", [event, id, filter, extra_info_spec]) => {
                self.add_listener(document, event, id, filter, extra_info_spec)
            }
            ("removeListener", [id]) => {
                let id = id.as_u64().ok_or("The listener ID is not valid")?;
                if let Some(listeners) = self.listeners.get_mut(&document) {
                    listeners.remove(&id);
                }
                Ok(())
            }
            ("addListener" | "removeListener", _) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("webRequest.{function}() is not supported")),
        }
    }

    /// Runs proxy.addListener() or proxy.removeListener() for the document, with its arguments.
    pub fn handle_proxy(&mut self, document: DocumentKey, function: &str, arguments: &[Value]) -> Result<(), String> {
        if !self.may_proxy {
            return Err("The extension does not have the proxy permission".to_owned());
        }
        match (function, arguments) {
            ("addListener", [id, filter, extra_info_spec]) => {
                self.add_listener(document, &json!(PROXY_EVENT), id, filter, extra_info_spec)
            }
            ("removeListener", [id]) => {
                let id = id.as_u64().ok_or("The listener ID is not valid")?;
                if let Some(listeners) = self.listeners.get_mut(&document) {
                    listeners.remove(&id);
                }
                Ok(())
            }
            _ => Err(format!("proxy.{function}() is not supported")),
        }
    }

    fn add_listener(
        &mut self,
        document: DocumentKey,
        event: &Value,
        id: &Value,
        filter: &Value,
        extra_info_spec: &Value,
    ) -> Result<(), String> {
        let id = id.as_u64().ok_or("The listener ID is not valid")?;
        let listener = self.parse_listener(event, filter, extra_info_spec)?;
        let listeners = self.listeners.entry(document).or_default();
        if listeners.len() >= MAX_LISTENERS_PER_DOCUMENT && !listeners.contains_key(&id) {
            return Err("The page has too many listeners".to_owned());
        }
        listeners.insert(id, listener);
        Ok(())
    }

    fn parse_listener(&self, event: &Value, filter: &Value, extra_info_spec: &Value) -> Result<Listener, String> {
        let event = event
            .as_str()
            .filter(|event| EVENTS.contains(event) || *event == PROXY_EVENT)
            .ok_or("The event is not supported")?;
        let Value::Object(filter) = filter else {
            return Err("The filter is not an object".to_owned());
        };
        let Some(Value::Array(urls)) = filter.get("urls") else {
            return Err("The filter has no list of URLs".to_owned());
        };
        if urls.is_empty() {
            return Err("The filter has no URLs".to_owned());
        }
        if urls.len() > MAX_FILTER_URLS {
            return Err("The filter has too many URLs".to_owned());
        }
        let urls = urls
            .iter()
            .map(|url| url.as_str().ok_or_else(|| "A URL pattern is not a string".to_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        // NB: The processes of web pages are told of the patterns that may match requests only, as a pattern of another
        //     scheme is not one that they parse.
        let url_patterns = urls
            .iter()
            .filter(|pattern| MatchPatternSet::may_match_requests(pattern))
            .map(|pattern| (*pattern).to_owned())
            .collect();
        let own_file_patterns = urls
            .iter()
            .filter(|pattern| MatchPatternSet::names_extension_pages(pattern))
            .map(|pattern| (*pattern).to_owned())
            .collect();
        let urls = MatchPatternSet::parse_request_filter(urls, &self.uuid)?;
        let types = match filter.get("types") {
            None | Some(Value::Null) => None,
            // NB: A set of the known types, so a long list with repeats costs nothing to keep.
            Some(Value::Array(types)) => Some(types.iter().try_fold(0u32, |set, resource_type| {
                resource_type
                    .as_str()
                    .and_then(resource_type_bit)
                    .map(|bit| set | bit)
                    .ok_or_else(|| format!("{resource_type} is not a type of request"))
            })?),
            Some(_) => return Err("The types of the filter are not a list".to_owned()),
        };
        let integer = |key: &str| match filter.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_i64()
                .map(Some)
                .ok_or_else(|| format!("The {key} of the filter is not an integer")),
        };
        let tab_id = integer("tabId")?;
        let window_id = integer("windowId")?;
        let incognito = match filter.get("incognito") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(incognito)) => Some(*incognito),
            Some(_) => return Err("The incognito of the filter is not a boolean".to_owned()),
        };
        let mut blocking = false;
        let mut with_headers = false;
        let mut with_request_body = false;
        let mut async_blocking = false;
        match extra_info_spec {
            Value::Null => {}
            Value::Array(options) => {
                for option in options {
                    // NB: An option that does not apply to the event is left alone, as extensions pass the same
                    //     options to the listeners of several events.
                    match option.as_str() {
                        Some("blocking") => blocking |= BLOCKING_EVENTS.contains(&event),
                        Some("requestHeaders") => with_headers |= REQUEST_HEADERS_EVENTS.contains(&event),
                        Some("responseHeaders") => with_headers |= RESPONSE_HEADERS_EVENTS.contains(&event),
                        Some("requestBody") => with_request_body |= event == "onBeforeRequest",
                        // NB: An asyncBlocking listener of onAuthRequired answers through a callback, as in other
                        //     browsers, which its page passes on as any other answer.
                        Some("asyncBlocking") => async_blocking |= event == "onAuthRequired",
                        Some("extraHeaders") => {}
                        _ => return Err(format!("{option} is not an option of the listener")),
                    }
                }
            }
            _ => return Err("The options of the listener are not a list".to_owned()),
        }
        if blocking && async_blocking {
            return Err("The blocking and asyncBlocking options exclude each other".to_owned());
        }
        blocking |= async_blocking || event == PROXY_EVENT;
        if blocking && !self.may_block_event(event) {
            return Err("Blocking listeners need the webRequestBlocking permission".to_owned());
        }
        Ok(Listener {
            event: event.to_owned(),
            urls,
            url_patterns,
            own_file_patterns,
            types,
            tab_id,
            window_id,
            incognito,
            blocking,
            with_headers,
            with_request_body,
        })
    }

    /// The filters of the blocking listeners of the document, as JSON, for prime() to hold requests with at the next
    /// start. Too many, or too long, are kept as one filter of all URLs per event, which holds more requests, never
    /// fewer.
    pub fn blocking_listeners_of(&self, document: DocumentKey) -> String {
        let blocking: Vec<&Listener> = self
            .listeners
            .get(&document)
            .into_iter()
            .flat_map(BTreeMap::values)
            .filter(|listener| {
                listener.blocking && (!listener.url_patterns.is_empty() || !listener.own_file_patterns.is_empty())
            })
            .collect();
        let filter_of = |listener: &Listener| {
            let urls: Vec<&String> = listener
                .url_patterns
                .iter()
                .chain(&listener.own_file_patterns)
                .collect();
            let mut filter = json!({ "urls": urls });
            if let Some(types) = listener.types {
                let names: Vec<&str> = RESOURCE_TYPES
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| types & (1 << index) != 0)
                    .map(|(_, name)| *name)
                    .collect();
                filter["types"] = json!(names);
            }
            if let Some(incognito) = listener.incognito {
                filter["incognito"] = json!(incognito);
            }
            let mut recorded = json!({ "event": listener.event, "filter": filter });
            if listener.with_request_body {
                recorded["requestBody"] = json!(true);
            }
            recorded
        };
        if blocking.len() <= MAX_RECORDED_LISTENERS {
            let json = Value::Array(blocking.iter().map(|listener| filter_of(listener)).collect()).to_string();
            if json.len() <= MAX_BLOCKING_LISTENERS_LENGTH {
                return json;
            }
        }
        // NB: "<all_urls>" does not match the extension's own files, so a pattern of all of them is kept too.
        let own_files = format!("{}/*", self.own_origin);
        let mut events: Vec<(&str, bool, bool)> = blocking
            .iter()
            .map(|listener| {
                (
                    listener.event.as_str(),
                    !listener.own_file_patterns.is_empty(),
                    listener.with_request_body,
                )
            })
            .collect();
        events.sort_unstable();
        events.dedup_by(|next, kept| {
            let same_event = next.0 == kept.0;
            if same_event {
                kept.1 |= next.1;
                kept.2 |= next.2;
            }
            same_event
        });
        Value::Array(
            events
                .into_iter()
                .map(|(event, has_own_files, with_request_body)| {
                    let urls = if has_own_files {
                        vec!["<all_urls>", own_files.as_str()]
                    } else {
                        vec!["<all_urls>"]
                    };
                    let mut recorded = json!({ "event": event, "filter": { "urls": urls } });
                    if with_request_body {
                        recorded["requestBody"] = json!(true);
                    }
                    recorded
                })
                .collect(),
        )
        .to_string()
    }

    /// Holds the requests that the blocking listeners of the JSON of blocking_listeners_of() match, until
    /// clear_primed(), as other browsers do at start until the background page has added its listeners again. What
    /// is not valid, or no longer allowed, is left out.
    pub fn prime(&mut self, recorded: &str, which: PrimedListeners) {
        if recorded.len() > MAX_BLOCKING_LISTENERS_LENGTH {
            return;
        }
        let Ok(Value::Array(recorded)) = serde_json::from_str::<Value>(recorded) else {
            return;
        };
        let blocking = json!(["blocking"]);
        // NB: The body of a request that the listener holds is read as it starts, before the listener is added again.
        let blocking_with_request_body = json!(["blocking", "requestBody"]);
        let is_included = |listener: &Listener| which == PrimedListeners::All || listener.event == PROXY_EVENT;
        self.primed.retain(|listener| !is_included(listener));
        let primed: Vec<Listener> = recorded
            .iter()
            .take(MAX_RECORDED_LISTENERS)
            .filter_map(|entry| {
                let options = if entry.get("requestBody") == Some(&Value::Bool(true)) {
                    &blocking_with_request_body
                } else {
                    &blocking
                };
                let listener = self
                    .parse_listener(entry.get("event")?, entry.get("filter")?, options)
                    .ok()?;
                (listener.blocking && is_included(&listener)).then_some(listener)
            })
            .collect();
        self.primed.extend(primed);
    }

    /// Whether the extension may see the requests for the URL: those that its host permissions grant, and those for its
    /// own files, which it may guard from the pages that probe for them.
    fn may_see_requests_for(&self, url: &Url) -> bool {
        self.host_permissions.grants_host_of(url) || origin_of(url).as_deref() == Some(self.own_origin.as_str())
    }

    /// Whether the extension may see the document that a request is for: one of its own, or one that its host
    /// permissions grant.
    // FIXME: Let an extension that the user allows to access files see the requests of file: documents.
    fn may_see_document(&self, document_url: &Url) -> bool {
        origin_of(document_url).as_deref() == Some(self.own_origin.as_str())
            || (document_url.scheme() != "file" && self.host_permissions.grants_host_of(document_url))
    }

    /// Whether a blocking listener of the extension may answer the request with the body of a data: URL: one of
    /// `DATA_REDIRECT_TYPES`, whose URL its host permissions grant, and whose document it may see. A request for a file
    /// of the extension is not one, as the Hub serves those itself and follows no redirect of them.
    pub fn may_answer_with_data_url(&self, request_url: &str, resource_type: &str, document_url: Option<&str>) -> bool {
        DATA_REDIRECT_TYPES.contains(&resource_type)
            && parse_url(request_url).is_some_and(|url| self.host_permissions.grants_host_of(&url))
            && document_url
                .and_then(parse_url)
                .is_some_and(|document_url| self.may_see_document(&document_url))
    }

    /// Whether webRequest.filterResponseData() may filter the response to the request to the URL, of the type, of the
    /// document.
    pub fn may_filter_response(&self, url: &str, resource_type: &str, document_url: Option<&str>) -> bool {
        // NB: The filter follows the same rule as the listener that attached it, so that both end together.
        self.may_filter_responses
            && parse_url(url).is_some_and(|url| {
                self.host_permissions.grants_host_of(&url)
                    && self.may_see_request(
                        "onBeforeRequest",
                        &url,
                        document_url.and_then(parse_url).as_ref(),
                        normalized_resource_type(resource_type),
                    )
            })
    }

    /// Stops holding requests for the recorded listeners. Returns whether it held any.
    pub fn clear_primed(&mut self) -> bool {
        !std::mem::take(&mut self.primed).is_empty()
    }

    /// Stops holding requests for the recorded listeners but those that choose proxies, as the background page failed to
    /// start. Returns whether it held any.
    pub fn clear_primed_except_proxies(&mut self) -> bool {
        let had_any = !self.primed.is_empty();
        self.primed.retain(|listener| listener.event == PROXY_EVENT);
        had_any
    }

    /// Whether a blocking listener of the last session matches the event of the request, which then waits.
    pub fn holds_at_start(&self, event: &str, url: &str, resource_type: &str, incognito: bool) -> bool {
        if self.primed.is_empty() {
            return false;
        }
        let Some(url) = parse_url(url) else {
            return false;
        };
        if !self.may_see_requests_for(&url) {
            return false;
        }
        let resource_type = normalized_resource_type(resource_type);
        self.primed.iter().any(|listener| {
            listener.event == event
                && listener.urls.matches(&url)
                && listener
                    .types
                    .is_none_or(|types| resource_type_bit(resource_type).is_some_and(|bit| types & bit != 0))
                && listener
                    .incognito
                    .is_none_or(|listener_incognito| listener_incognito == incognito)
        })
    }

    /// Whether a listener of the last session that chooses proxies still holds requests.
    pub fn awaits_proxies(&self) -> bool {
        self.primed.iter().any(|listener| listener.event == PROXY_EVENT)
    }

    /// Forgets the listeners of each document that is not one of the documents, which are those of the extension that
    /// are still active. Returns whether it forgot any.
    pub fn retain_documents(&mut self, documents: &[DocumentKey]) -> bool {
        let count_before = self.listeners.len();
        self.listeners.retain(|document, _| documents.contains(document));
        self.listeners.len() != count_before
    }

    /// Whether a page of the extension has a listener of any event.
    pub fn has_any_listeners(&self) -> bool {
        self.listeners.values().any(|listeners| !listeners.is_empty())
    }

    /// Whether a page of the extension has a listener of the event.
    pub fn has_listeners(&self, event: &str) -> bool {
        self.all_listeners().any(|listener| listener.event == event)
    }

    /// The listeners of the pages, and those of the last session that still hold requests.
    fn all_listeners(&self) -> impl Iterator<Item = &Listener> {
        self.listeners.values().flat_map(BTreeMap::values).chain(&self.primed)
    }

    /// The match patterns of the URLs whose requests a listener of a page of the extension may see, or of more URLs.
    /// NB: A listener sees a request only if its patterns match the URL and the host permissions grant its host, so
    ///     either list covers them, and the patterns of the listeners name fewer URLs unless one matches every web URL.
    pub fn observed_url_patterns(&self) -> Vec<String> {
        self.url_patterns_of(|listener| listener.event != PROXY_EVENT)
    }

    /// The match patterns of the URLs whose proxies a listener of a page of the extension, or one of the last session
    /// that holds requests, chooses, or of more URLs.
    pub fn proxy_url_patterns(&self) -> Vec<String> {
        self.url_patterns_of(|listener| listener.event == PROXY_EVENT)
    }

    fn url_patterns_of(&self, is_included: impl Fn(&Listener) -> bool) -> Vec<String> {
        let listeners = || self.all_listeners().filter(|listener| is_included(listener));
        if listeners().any(|listener| listener.urls.matches_all_web_urls()) {
            return self
                .host_permission_patterns
                .iter()
                .map(|pattern| MatchPattern::with_every_path(pattern))
                .collect();
        }
        let mut patterns: Vec<String> = listeners()
            .flat_map(|listener| listener.url_patterns.iter().cloned())
            .collect();
        patterns.sort();
        patterns.dedup();
        patterns
    }

    /// The match patterns of the URLs of the requests whose body a listener of a page of the extension, or one of the
    /// last session that holds requests, reads, or of more URLs, as observed_url_patterns().
    pub fn request_body_url_patterns(&self) -> Vec<String> {
        self.url_patterns_of(|listener| listener.with_request_body)
    }

    /// Whether the extension may see the request to the URL, of the document, of the type as RESOURCE_TYPES names it.
    fn may_see_request(&self, event: &str, url: &Url, document_url: Option<&Url>, resource_type: &str) -> bool {
        if !self.may_see_requests_for(url) {
            return false;
        }
        // INTEROP: An extension chooses the proxies of every request that its host permissions grant, whichever document
        //          makes it, as in other browsers. A request would otherwise go around the proxy.
        if event == PROXY_EVENT {
            return true;
        }
        let Some(document_url) = document_url else {
            return true;
        };
        let is_own_document = origin_of(document_url).as_deref() == Some(self.own_origin.as_str());
        // Requests of the pages of another extension are its own business.
        if is_extension_scheme(document_url.scheme()) && !is_own_document {
            return false;
        }
        // INTEROP: An extension sees a request only if it may also see the document that the request is for, as other
        //          browsers do for requests that are not top-level navigations. A top-level navigation is shown without
        //          the document that started it.
        // NB: A request for a file of the extension is its own business whatever document makes it, so that a page
        //     cannot hide its probes in a document that the extension may not see, such as an about:srcdoc frame.
        self.may_see_document(document_url)
            || resource_type == "main_frame"
            || origin_of(url).as_deref() == Some(self.own_origin.as_str())
    }

    /// Whether a blocking listener of the extension may still answer the event of a request that waits for it, after
    /// its permissions changed.
    pub fn may_block_request(&self, event: &str, url: &str, resource_type: &str, document_url: Option<&str>) -> bool {
        let Some(url) = parse_url(url) else {
            return false;
        };
        let document_url = document_url.and_then(parse_url);
        self.may_block_event(event)
            && self.may_see_request(
                event,
                &url,
                document_url.as_ref(),
                normalized_resource_type(resource_type),
            )
    }

    /// Whether the event of the request goes to any listener.
    pub fn has_recipients(
        &self,
        event: &str,
        url: &str,
        resource_type: &str,
        document_url: Option<&str>,
        place: RequestPlace,
    ) -> bool {
        let Some(url) = parse_url(url) else {
            return false;
        };
        let document_url = document_url.and_then(parse_url);
        let resource_type = normalized_resource_type(resource_type);
        self.may_see_request(event, &url, document_url.as_ref(), resource_type)
            && self
                .listeners
                .values()
                .flat_map(BTreeMap::values)
                .any(|listener| listener.matches(event, &url, resource_type, place))
    }

    /// The listeners that the event of the request goes to, by document.
    pub fn recipients(&self, event: &str, request: &RequestInfo) -> Vec<Recipient> {
        let Some(url) = parse_url(request.url) else {
            return Vec::new();
        };
        let document_url = request.document_url.and_then(parse_url);
        // NB: RequestServer passes on the type that the process of the page names.
        let resource_type = normalized_resource_type(request.resource_type);
        if !self.may_see_request(event, &url, document_url.as_ref(), resource_type) {
            return Vec::new();
        }
        let initiator = document_url.as_ref().and_then(origin_of);
        let may_see_document = document_url
            .as_ref()
            .is_some_and(|document_url| self.may_see_document(document_url));

        let mut details = Map::new();
        details.insert("requestId".to_owned(), json!(request.web_request_id.to_string()));
        details.insert("url".to_owned(), json!(request.url));
        details.insert("method".to_owned(), json!(request.method));
        details.insert("type".to_owned(), json!(resource_type));
        details.insert("tabId".to_owned(), json!(request.tab_id));
        details.insert("frameId".to_owned(), json!(request.frame_id));
        details.insert("parentFrameId".to_owned(), json!(request.parent_frame_id));
        details.insert("incognito".to_owned(), json!(request.incognito));
        let time_stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |duration| duration.as_secs_f64() * 1000.0);
        details.insert("timeStamp".to_owned(), json!(time_stamp));
        // INTEROP: Firefox names the document of a request with documentUrl and originUrl, and Chromium names its
        //          origin with initiator. Extensions read whichever their browser has. A top-level navigation has no
        //          document yet, only the one that started it.
        if may_see_document && let Some(document_url) = request.document_url {
            if resource_type == "sub_frame" {
                if let Some(parent) = request.parent_document_url
                    && parse_url(parent).is_some_and(|url| self.may_see_document(&url))
                {
                    details.insert("documentUrl".to_owned(), json!(parent));
                }
            } else if resource_type != "main_frame" {
                details.insert("documentUrl".to_owned(), json!(document_url));
            }
            details.insert("originUrl".to_owned(), json!(document_url));
            if let Some(initiator) = &initiator {
                details.insert("initiator".to_owned(), json!(initiator));
            }
        }
        let has_response_headers = RESPONSE_HEADERS_EVENTS.contains(&event);
        if has_response_headers && let Some(status_code) = request.status_code {
            details.insert("statusCode".to_owned(), json!(status_code));
            let status_line = if request.status_line.is_empty() {
                json!(format!("HTTP/1.1 {status_code}"))
            } else {
                json!(request.status_line)
            };
            details.insert("statusLine".to_owned(), status_line);
        }
        if (has_response_headers || event == "onErrorOccurred") && !request.ip.is_empty() {
            details.insert("ip".to_owned(), json!(request.ip));
        }
        if matches!(
            event,
            "onHeadersReceived"
                | "onResponseStarted"
                | "onBeforeRedirect"
                | "onCompleted"
                | "onErrorOccurred"
                | PROXY_EVENT
        ) {
            details.insert("fromCache".to_owned(), json!(request.from_cache));
        }
        match event {
            "onBeforeRedirect" => {
                details.insert(
                    "redirectUrl".to_owned(),
                    json!(request.redirect_url.unwrap_or_default()),
                );
            }
            "onErrorOccurred" => {
                details.insert("error".to_owned(), json!(request.error.unwrap_or_default()));
            }
            "onAuthRequired" => {
                let is_proxy = request.status_code == Some(407);
                let (scheme, realm) =
                    challenge_of(request.challenge_headers.unwrap_or(request.response_headers), is_proxy);
                details.insert("scheme".to_owned(), json!(scheme));
                if let Some(realm) = realm {
                    details.insert("realm".to_owned(), json!(realm));
                }
                details.insert("isProxy".to_owned(), json!(is_proxy));
                // FIXME: Name the proxy that asks, for proxy authentication.
                let port = url
                    .port()
                    .or_else(|| default_port_for_scheme(url.scheme()))
                    .unwrap_or(0);
                details.insert(
                    "challenger".to_owned(),
                    json!({ "host": url.serialized_host().unwrap_or_default(), "port": port }),
                );
            }
            _ => {}
        }
        let details_without_headers = Value::Object(details.clone());
        if REQUEST_HEADERS_EVENTS.contains(&event) {
            details.insert("requestHeaders".to_owned(), headers_json(request.request_headers));
        } else if has_response_headers {
            details.insert("responseHeaders".to_owned(), headers_json(request.response_headers));
        }
        let details_with_headers = Value::Object(details);
        // NB: The body of a request goes only to the listeners that asked for it, of an extension that may also see
        //     the document that made the request, if there is one, as it is that document's data.
        let details_with_request_body = request
            .request_body
            .filter(|_| event == "onBeforeRequest" && (document_url.is_none() || may_see_document))
            .map(|request_body| {
                let mut details = details_without_headers.clone();
                if let Value::Object(details) = &mut details {
                    details.insert("requestBody".to_owned(), request_body.clone());
                }
                details
            });

        let place = RequestPlace {
            tab_id: request.tab_id,
            window_id: request.window_id,
            incognito: request.incognito,
        };
        let mut recipients = Vec::new();
        for (document, listeners) in &self.listeners {
            // NB: The last of the listeners that answer decides, so those of a document get the event together, with the
            //     IDs of those that see the headers.
            if event == PROXY_EVENT {
                let matching = || {
                    listeners
                        .iter()
                        .filter(|(_, listener)| listener.matches(event, &url, resource_type, place))
                };
                let ids: Vec<u64> = matching().map(|(id, _)| *id).collect();
                let ids_with_headers: Vec<u64> = matching()
                    .filter(|(_, listener)| listener.with_headers)
                    .map(|(id, _)| *id)
                    .collect();
                if !ids.is_empty() {
                    let details = if ids_with_headers.is_empty() {
                        &details_without_headers
                    } else {
                        &details_with_headers
                    };
                    recipients.push(Recipient {
                        document: *document,
                        blocking: true,
                        arguments_json: json!([ids, details, ids_with_headers]).to_string(),
                    });
                }
                continue;
            }
            for (blocking, with_headers, with_request_body) in [
                (true, true, false),
                (true, false, true),
                (true, false, false),
                (false, true, false),
                (false, false, true),
                (false, false, false),
            ] {
                let ids: Vec<u64> = listeners
                    .iter()
                    .filter(|(_, listener)| {
                        listener.blocking == blocking
                            && listener.with_headers == with_headers
                            && (listener.with_request_body && details_with_request_body.is_some()) == with_request_body
                            && listener.matches(event, &url, resource_type, place)
                    })
                    .map(|(id, _)| *id)
                    .collect();
                if !ids.is_empty() {
                    let details = match (with_headers, &details_with_request_body) {
                        (true, _) => &details_with_headers,
                        (false, Some(details)) if with_request_body => details,
                        _ => &details_without_headers,
                    };
                    recipients.push(Recipient {
                        document: *document,
                        blocking,
                        arguments_json: json!([ids, details]).to_string(),
                    });
                }
            }
        }
        recipients
    }
}

/// The scheme, in lowercase, and the realm of the challenge of a response that asks for authentication. For a 401, that
/// is the challenge that credentials answer, if there is one, and otherwise the first.
fn challenge_of(headers: &[Header], is_proxy: bool) -> (String, Option<String>) {
    let header_name: &[u8] = if is_proxy {
        b"proxy-authenticate"
    } else {
        b"www-authenticate"
    };
    let values = || {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(header_name))
            .map(|(_, value)| value.as_slice())
    };
    // FIXME: Pick the challenge of a proxy that credentials answer, once they answer a 407.
    let answered_challenge = if is_proxy {
        None
    } else {
        find_a_challenge_for_credentials(values())
    };
    answered_challenge
        .or_else(|| values().flat_map(parse_challenges).next())
        .map_or((String::new(), None), |challenge| {
            (
                String::from_utf8_lossy(&challenge.scheme).to_ascii_lowercase(),
                challenge
                    .realm()
                    .map(|realm| String::from_utf8_lossy(realm).into_owned()),
            )
        })
}

/// The requestBody of the details of onBeforeRequest, with the bytes of a body that is not a form in base64, which the
/// pages of the extension decode to an ArrayBuffer.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onBeforeRequest#requestbody
pub fn request_body_json(request_body: &RequestBody) -> Value {
    match request_body {
        RequestBody::FormData(pairs) => {
            let mut form_data = Map::new();
            for (name, value) in pairs {
                if let Value::Array(values) = form_data.entry(name.clone()).or_insert_with(|| json!([])) {
                    values.push(json!(value));
                }
            }
            json!({ "formData": form_data })
        }
        RequestBody::Raw { bytes, original_size } => {
            let mut chunk =
                json!({ "bytes": ak::base64::encode_to_string(bytes, ak::base64::Alphabet::Standard, false) });
            // INTEROP: A body over the limit is cut, and says so, as other browsers do.
            if *original_size > bytes.len() as u64
                && let Value::Object(chunk) = &mut chunk
            {
                chunk.insert("truncated".to_owned(), json!(true));
                chunk.insert("originalSize".to_owned(), json!(original_size));
            }
            json!({ "raw": [chunk] })
        }
        RequestBody::Error(error) => json!({ "error": error }),
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/HttpHeaders
fn headers_json(headers: &[Header]) -> Value {
    Value::Array(
        headers
            .iter()
            .map(|(name, value)| match std::str::from_utf8(value) {
                Ok(value) => json!({ "name": String::from_utf8_lossy(name), "value": value }),
                Err(_) => json!({ "name": String::from_utf8_lossy(name), "binaryValue": value }),
            })
            .collect(),
    )
}

// https://httpwg.org/specs/rfc9110.html#tokens
pub(super) fn is_token(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(byte))
}

// https://httpwg.org/specs/rfc9110.html#fields.values
pub(super) fn is_field_value(bytes: &[u8]) -> bool {
    !bytes.iter().any(|byte| matches!(byte, b'\r' | b'\n' | b'\0'))
}

/// The headers that a blocking listener gives, if they are all valid.
fn parse_headers(value: &Value) -> Option<Vec<Header>> {
    let Value::Array(headers) = value else {
        return None;
    };
    if headers.len() > MAX_HEADER_COUNT {
        return None;
    }
    headers
        .iter()
        .map(|header| {
            let name = header.get("name")?.as_str()?.as_bytes().to_vec();
            let value = match (header.get("value"), header.get("binaryValue")) {
                (Some(Value::String(value)), _) => value.as_bytes().to_vec(),
                (None, Some(Value::Array(bytes))) => bytes
                    .iter()
                    .map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                    .collect::<Option<Vec<u8>>>()?,
                _ => return None,
            };
            (name.len() <= MAX_HEADER_NAME_LENGTH
                && is_token(&name)
                && value.len() <= MAX_HEADER_VALUE_LENGTH
                && is_field_value(&value))
            .then_some((name, value))
        })
        .collect()
}

/// The credentials of an answer to onAuthRequired, if both are strings that RequestServer can give the network.
fn parse_credentials(value: &Value) -> Option<Credentials> {
    let is_valid = |string: &str| string.len() <= MAX_CREDENTIAL_LENGTH && !string.contains('\0');
    let username = value.get("username")?.as_str().filter(|username| is_valid(username))?;
    let password = value.get("password")?.as_str().filter(|password| is_valid(password))?;
    Some(Credentials {
        username: username.to_owned(),
        password: password.to_owned(),
    })
}

/// What the JSON of the answer of a document's blocking listeners to the event of the request asks for. A cancel
/// overrides the rest. Each other part lists what each listener gave for it, in the order of the listeners, and the
/// first that is valid counts. A redirect, for onBeforeRequest and onHeadersReceived, is to an http or https URL other
/// than that of the request, to a URL that `may_redirect_to_extension_url` allows, or, if there is `decode_data_url`,
/// to a data: URL of at most `MAX_DATA_REDIRECT_URL_LENGTH` that it decodes to the MIME type and the body that answer the
/// request. The headers replace those of the
/// request, for onBeforeSendHeaders, or of the response, for onHeadersReceived, and a list with one header that is not
/// valid is not. The credentials answer onAuthRequired.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/BlockingResponse
pub fn parse_blocking_response(
    json: &str,
    event: &str,
    request_url: &str,
    may_redirect_to_extension_url: &dyn Fn(&Url) -> bool,
    decode_data_url: Option<DecodeDataUrl>,
) -> BlockingResponse {
    let Ok(Value::Object(response)) = serde_json::from_str::<Value>(json) else {
        return BlockingResponse::default();
    };
    if response.get("cancel") == Some(&Value::Bool(true)) {
        return BlockingResponse {
            cancel: true,
            ..BlockingResponse::default()
        };
    }
    let candidates = |name: &str| {
        response
            .get(name)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let mut refused_data_redirects = Vec::new();
    let (redirect_url, data_response) = candidates("redirectUrl")
        .iter()
        .filter(|_| matches!(event, "onBeforeRequest" | "onHeadersReceived"))
        .filter_map(Value::as_str)
        .filter(|url| url.len() <= MAX_REDIRECT_URL_LENGTH)
        .filter_map(|given| Some((given.len(), parse_url(given)?)))
        .find_map(|(given_length, url)| match url.scheme() {
            "http" | "https" => (url.as_str() != request_url).then_some((url, None)),
            // FIXME: A main_frame request redirected to an extension page loads nothing, as navigations do not follow
            //        such a redirect yet.
            scheme if is_extension_scheme(scheme) => may_redirect_to_extension_url(&url).then_some((url, None)),
            "data" => {
                // NB: The length is that of the URL as the listener gave it, and the body is what follows the first
                //     comma before the fragment.
                let refusal = match decode_data_url {
                    None => "type",
                    Some(_) if given_length > MAX_DATA_REDIRECT_URL_LENGTH => "length",
                    Some(_) if !url.serialize(ExcludeFragment::Yes).contains(',') => "body",
                    Some(decode) => match decode(&url) {
                        Some(data_response) => return Some((url, Some(data_response))),
                        None => "decode",
                    },
                };
                refused_data_redirects.push(refusal);
                None
            }
            _ => None,
        })
        .map_or((None, None), |(url, data_response)| {
            (Some(url.as_str().to_owned()), data_response)
        });
    let headers = match event {
        "onBeforeSendHeaders" => candidates("requestHeaders")
            .iter()
            .find_map(parse_headers)
            .map(|headers| {
                // NB: RequestServer sets these itself, and a request with others than it set is not what it sends.
                headers
                    .into_iter()
                    .filter(|(name, _)| {
                        !MANAGED_REQUEST_HEADERS
                            .iter()
                            .any(|managed| name.eq_ignore_ascii_case(managed.as_bytes()))
                    })
                    .collect()
            }),
        "onHeadersReceived" => candidates("responseHeaders").iter().find_map(parse_headers),
        _ => None,
    };
    let credentials = candidates("authCredentials")
        .iter()
        .filter(|_| event == "onAuthRequired")
        .find_map(parse_credentials);
    BlockingResponse {
        cancel: false,
        redirect_url,
        data_response,
        refused_data_redirects,
        headers,
        credentials,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "00000000-0000-4000-8000-0000000000aa";
    const DOCUMENT: DocumentKey = (1, 2);

    fn listeners(permissions: &[&str]) -> WebRequestListeners {
        let mut manifest = Manifest::default();
        for permission in permissions {
            if permission.contains(':') || *permission == "<all_urls>" {
                manifest.permissions.hosts.push((*permission).to_owned());
            } else {
                manifest.permissions.api.push((*permission).to_owned());
            }
        }
        WebRequestListeners::new(&manifest, ExtensionFlavor::Firefox, UUID).unwrap()
    }

    #[test]
    fn response_filters_need_blocking_and_the_host_permission() {
        let url = "https://a.org/x.js";
        assert!(
            listeners(&["webRequest", "webRequestBlocking", "*://a.org/*"]).may_filter_response(
                url,
                "xmlhttprequest",
                None
            )
        );
        assert!(!listeners(&["webRequest", "*://a.org/*"]).may_filter_response(url, "xmlhttprequest", None));
        // NB: The document of the request must be one that the extension may see, as for its listeners.
        let blocking = listeners(&["webRequest", "webRequestBlocking", "*://a.org/*"]);
        assert!(blocking.may_filter_response(url, "xmlhttprequest", Some("https://a.org/page")));
        assert!(!blocking.may_filter_response(url, "xmlhttprequest", Some("https://c.org/page")));
        assert!(blocking.may_filter_response(url, "main_frame", Some("https://c.org/page")));
        assert!(
            !listeners(&["webRequest", "webRequestBlocking", "*://b.org/*"]).may_filter_response(
                url,
                "xmlhttprequest",
                None
            )
        );

        let mv3 = |permissions: &[&str]| {
            let mut manifest = Manifest::default();
            manifest.manifest_version = 3;
            manifest.permissions.api = permissions.iter().map(|&permission| permission.to_owned()).collect();
            manifest.permissions.hosts.push("<all_urls>".to_owned());
            WebRequestListeners::new(&manifest, ExtensionFlavor::Firefox, UUID).unwrap()
        };
        assert!(!mv3(&["webRequest", "webRequestBlocking"]).may_filter_response(url, "xmlhttprequest", None));
        assert!(
            mv3(&["webRequest", "webRequestBlocking", "webRequestFilterResponse"]).may_filter_response(
                url,
                "xmlhttprequest",
                None
            )
        );
    }

    fn add(listeners: &mut WebRequestListeners, arguments: &str) -> Result<(), String> {
        let Value::Array(arguments) = serde_json::from_str(arguments).unwrap() else {
            panic!("the arguments are not a list");
        };
        listeners.handle(DOCUMENT, "addListener", &arguments)
    }

    fn request<'a>(url: &'a str, resource_type: &'a str, document_url: Option<&'a str>) -> RequestInfo<'a> {
        RequestInfo {
            web_request_id: 7,
            url,
            method: "GET",
            resource_type,
            document_url,
            parent_document_url: None,
            request_headers: &[],
            status_code: None,
            status_line: "",
            ip: "",
            from_cache: false,
            response_headers: &[],
            challenge_headers: None,
            tab_id: 3,
            window_id: 7,
            frame_id: 0,
            parent_frame_id: -1,
            redirect_url: None,
            error: None,
            request_body: None,
            incognito: false,
        }
    }

    fn recipient_ids(listeners: &WebRequestListeners, request: &RequestInfo) -> Vec<(bool, Value)> {
        let recipients = listeners.recipients("onBeforeRequest", request);
        let place = RequestPlace {
            tab_id: request.tab_id,
            window_id: request.window_id,
            incognito: request.incognito,
        };
        let has_recipients = listeners.has_recipients(
            "onBeforeRequest",
            request.url,
            request.resource_type,
            request.document_url,
            place,
        );
        assert_eq!(has_recipients, !recipients.is_empty());
        recipients
            .into_iter()
            .map(|recipient| {
                let arguments: Value = serde_json::from_str(&recipient.arguments_json).unwrap();
                (recipient.blocking, arguments[0].clone())
            })
            .collect()
    }

    #[test]
    fn listeners_see_only_requests_of_the_tab_and_the_window_of_their_filters() {
        let mut listeners = listeners(&["webRequest", "<all_urls>"]);
        for arguments in [
            r#"["onBeforeRequest",1,{"urls":["<all_urls>"],"tabId":3},null]"#,
            r#"["onBeforeRequest",2,{"urls":["<all_urls>"],"tabId":4},null]"#,
            r#"["onBeforeRequest",3,{"urls":["<all_urls>"],"windowId":7,"incognito":false},null]"#,
            r#"["onBeforeRequest",4,{"urls":["<all_urls>"],"tabId":3,"windowId":8},null]"#,
            r#"["onBeforeRequest",5,{"urls":["<all_urls>"],"incognito":true},null]"#,
        ] {
            assert!(add(&mut listeners, arguments).is_ok());
        }
        let page = request("https://a.example.com/", "main_frame", None);
        assert_eq!(recipient_ids(&listeners, &page), [(false, json!([1, 3]))]);
        let private_page = RequestInfo {
            incognito: true,
            ..request("https://a.example.com/", "main_frame", None)
        };
        assert_eq!(recipient_ids(&listeners, &private_page), [(false, json!([1, 5]))]);
        for arguments in [
            r#"["onBeforeRequest",6,{"urls":["<all_urls>"],"tabId":"3"},null]"#,
            r#"["onBeforeRequest",6,{"urls":["<all_urls>"],"windowId":1.5},null]"#,
            r#"["onBeforeRequest",6,{"urls":["<all_urls>"],"incognito":1},null]"#,
        ] {
            assert!(add(&mut listeners, arguments).is_err());
        }
    }

    #[test]
    fn listeners_see_only_requests_that_their_filters_and_host_permissions_match() {
        let mut listeners = listeners(&["webRequest", "webRequestBlocking", "https://*.example.com/*"]);
        assert!(
            add(
                &mut listeners,
                r#"["onBeforeRequest",1,{"urls":["<all_urls>"]},["blocking"]]"#
            )
            .is_ok()
        );
        assert!(
            add(
                &mut listeners,
                r#"["onBeforeRequest",2,{"urls":["*://*/*.js"],"types":["script","script"]},null]"#
            )
            .is_ok()
        );
        assert!(
            add(
                &mut listeners,
                r#"["onBeforeRequest",3,{"urls":["*://*/*.js"],"types":["font","media","font"]},null]"#
            )
            .is_ok()
        );
        assert!(
            add(
                &mut listeners,
                r#"["onBeforeRequest",4,{"urls":["*://*/*.js"],"types":[]},null]"#
            )
            .is_ok()
        );

        let script = request(
            "https://a.example.com/x.js",
            "script",
            Some("https://b.example.com/page"),
        );
        assert_eq!(
            recipient_ids(&listeners, &script),
            [(true, json!([1])), (false, json!([2]))]
        );
        let details: Value =
            serde_json::from_str(&listeners.recipients("onBeforeRequest", &script)[0].arguments_json).unwrap();
        assert_eq!(details[1]["requestId"], "7");
        assert_eq!(details[1]["tabId"], 3);
        assert_eq!(details[1]["initiator"], "https://b.example.com");
        assert_eq!(details[1]["documentUrl"], "https://b.example.com/page");
        assert_eq!(details[1]["originUrl"], "https://b.example.com/page");

        // A request of a document that the extension may not see.
        let of_other_document = request("https://a.example.com/x.js", "script", Some("https://page.org/"));
        assert!(recipient_ids(&listeners, &of_other_document).is_empty());
        // A top-level navigation, which shows the document that started it only if the extension may see it.
        let navigation = request("https://a.example.com/", "main_frame", Some("https://page.org/"));
        let details: Value =
            serde_json::from_str(&listeners.recipients("onBeforeRequest", &navigation)[0].arguments_json).unwrap();
        assert!(details[1].get("originUrl").is_none());
        assert!(details[1].get("initiator").is_none());
        let navigation = request(
            "https://a.example.com/",
            "main_frame",
            Some("https://b.example.com/page"),
        );
        let details: Value =
            serde_json::from_str(&listeners.recipients("onBeforeRequest", &navigation)[0].arguments_json).unwrap();
        assert!(details[1].get("documentUrl").is_none());
        assert_eq!(details[1]["originUrl"], "https://b.example.com/page");
        let subframe = RequestInfo {
            parent_document_url: Some("https://page.org/"),
            ..request(
                "https://a.example.com/",
                "sub_frame",
                Some("https://b.example.com/page"),
            )
        };
        let details: Value =
            serde_json::from_str(&listeners.recipients("onBeforeRequest", &subframe)[0].arguments_json).unwrap();
        assert!(details[1].get("documentUrl").is_none());
        assert_eq!(details[1]["originUrl"], "https://b.example.com/page");
        assert_eq!(details[1]["initiator"], "https://b.example.com");
        // A type that the API does not have.
        let unknown_type = request("https://a.example.com/x.js", "nothing", None);
        let details: Value =
            serde_json::from_str(&listeners.recipients("onBeforeRequest", &unknown_type)[0].arguments_json).unwrap();
        assert_eq!(details[1]["type"], "other");

        let image = request("https://a.example.com/x.js", "image", None);
        assert_eq!(recipient_ids(&listeners, &image), [(true, json!([1]))]);
        let font = request("https://a.example.com/x.js", "font", None);
        assert_eq!(
            recipient_ids(&listeners, &font),
            [(true, json!([1])), (false, json!([3]))]
        );
        // No host permission.
        let other_host = request("https://other.org/x.js", "script", None);
        assert!(recipient_ids(&listeners, &other_host).is_empty());
        // A request of the pages of another extension.
        let other_extension = request(
            "https://a.example.com/x.js",
            "script",
            Some("moz-extension://00000000-0000-4000-8000-0000000000bb/page.html"),
        );
        assert!(recipient_ids(&listeners, &other_extension).is_empty());
        let own_extension = request(
            "https://a.example.com/x.js",
            "image",
            Some("moz-extension://00000000-0000-4000-8000-0000000000aa/page.html"),
        );
        assert_eq!(recipient_ids(&listeners, &own_extension), [(true, json!([1]))]);

        assert!(listeners.handle(DOCUMENT, "removeListener", &[json!(1)]).is_ok());
        assert!(recipient_ids(&listeners, &image).is_empty());
        assert!(!listeners.retain_documents(&[DOCUMENT]));
        assert!(!recipient_ids(&listeners, &script).is_empty());
        assert!(listeners.retain_documents(&[]));
        assert!(!listeners.retain_documents(&[]));
        assert!(recipient_ids(&listeners, &script).is_empty());
    }

    #[test]
    fn listeners_see_requests_for_their_own_files_from_any_document() {
        let mut listeners = listeners(&["webRequest", "webRequestBlocking", "<all_urls>"]);
        let own_files = format!(r#"["onBeforeRequest",1,{{"urls":["moz-extension://{UUID}/war/*"]}},["blocking"]]"#);
        assert!(add(&mut listeners, &own_files).is_ok());
        let url = format!("moz-extension://{UUID}/war/probe.js");
        for document_url in [
            "about:srcdoc",
            "about:blank",
            "data:text/html,x",
            "blob:https://page.org/1234",
        ] {
            let probe = request(&url, "script", Some(document_url));
            assert_eq!(
                recipient_ids(&listeners, &probe),
                [(true, json!([1]))],
                "{document_url}"
            );
            let details: Value =
                serde_json::from_str(&listeners.recipients("onBeforeRequest", &probe)[0].arguments_json).unwrap();
            assert!(details[1].get("documentUrl").is_none());
            assert!(details[1].get("originUrl").is_none());
        }
    }

    #[test]
    fn listeners_that_are_not_valid_are_refused() {
        let mut blocking = listeners(&["webRequest", "webRequestBlocking", "<all_urls>"]);
        for arguments in [
            r#"["onNothing",1,{"urls":["<all_urls>"]},null]"#,
            r#"["onBeforeRequest",-1,{"urls":["<all_urls>"]},null]"#,
            r#"["onBeforeRequest",1,{},null]"#,
            r#"["onBeforeRequest",1,{"urls":[]},null]"#,
            r#"["onBeforeRequest",1,{"urls":["not a pattern"]},null]"#,
            r#"["onBeforeRequest",1,{"urls":["<all_urls>"],"types":["nothing"]},null]"#,
            r#"["onBeforeRequest",1,{"urls":["<all_urls>"]},["nothing"]]"#,
            r#"["onBeforeRequest",1,{"urls":["<all_urls>"]}]"#,
        ] {
            assert!(add(&mut blocking, arguments).is_err(), "{arguments}");
        }
        let mut observing = listeners(&["webRequest", "<all_urls>"]);
        assert_eq!(
            add(
                &mut observing,
                r#"["onBeforeRequest",1,{"urls":["<all_urls>"]},["blocking"]]"#
            ),
            Err("Blocking listeners need the webRequestBlocking permission".to_owned())
        );
        assert!(WebRequestListeners::new(&Manifest::default(), ExtensionFlavor::Firefox, UUID).is_none());
    }

    fn parse(json: &str, event: &str) -> BlockingResponse {
        parse_with_data_urls(json, event, false)
    }

    fn parse_with_data_urls(json: &str, event: &str, may_redirect_to_data_url: bool) -> BlockingResponse {
        let may_redirect = |url: &Url| url.as_str() == "moz-extension://00000000-0000-4000-8000-0000000000aa/war.js";
        // NB: The decoder of the Hub calls into C++, which these tests do not link. This one takes "data:<type>,<body>".
        let decode = |url: &Url| {
            let (mime_type, body) = url.as_str().strip_prefix("data:")?.split_once(',')?;
            (mime_type != "undecodable").then(|| (mime_type.to_owned(), body.as_bytes().to_vec()))
        };
        let decode_data_url: Option<DecodeDataUrl> = may_redirect_to_data_url.then_some(&decode);
        parse_blocking_response(json, event, "https://example.com/", &may_redirect, decode_data_url)
    }

    #[test]
    fn blocking_responses_answer_with_data_urls_only_where_allowed() {
        let response = parse_with_data_urls(
            r#"{"redirectUrl":["data:application/json,{}"]}"#,
            "onBeforeRequest",
            true,
        );
        assert_eq!(response.redirect_url.as_deref(), Some("data:application/json,{}"));
        assert_eq!(
            response.data_response,
            Some(("application/json".to_owned(), b"{}".to_vec()))
        );
        assert_eq!(
            parse_with_data_urls(r#"{"redirectUrl":["data:text/plain,x"]}"#, "onHeadersReceived", true).data_response,
            Some(("text/plain".to_owned(), b"x".to_vec()))
        );
        // A data: URL that is too long, has no body before its fragment, or does not decode, is passed over for the
        // next valid one, with the reason.
        let too_long = format!("data:text/plain,{}", "x".repeat(MAX_DATA_REDIRECT_URL_LENGTH));
        for (redirect_url, reason) in [
            ("data:no-comma", "body"),
            ("data:text/plain#x,y", "body"),
            ("data:undecodable,x", "decode"),
            (too_long.as_str(), "length"),
        ] {
            let response = parse_with_data_urls(
                &format!(r#"{{"redirectUrl":["{redirect_url}","https://a.org/"]}}"#),
                "onBeforeRequest",
                true,
            );
            assert_eq!(response.redirect_url.as_deref(), Some("https://a.org/"));
            assert_eq!(response.data_response, None);
            assert_eq!(response.refused_data_redirects, [reason]);
        }
        assert_eq!(
            parse(r#"{"redirectUrl":["data:application/json,{}"]}"#, "onBeforeRequest"),
            BlockingResponse {
                refused_data_redirects: vec!["type"],
                ..BlockingResponse::default()
            }
        );
        assert_eq!(
            parse_with_data_urls(r#"{"redirectUrl":["data:text/plain,x"]}"#, "onBeforeSendHeaders", true),
            BlockingResponse::default()
        );
    }

    #[test]
    fn listeners_answer_with_data_urls_only_for_sub_resources_of_documents_that_they_see() {
        let listeners = listeners(&["webRequest", "webRequestBlocking", "*://*.a.org/*"]);
        let page = Some("https://page.a.org/");
        assert!(listeners.may_answer_with_data_url("https://x.a.org/", "xmlhttprequest", page));
        assert!(listeners.may_answer_with_data_url("https://x.a.org/", "image", page));
        let own_file = "moz-extension://00000000-0000-4000-8000-0000000000aa/war.json";
        assert!(!listeners.may_answer_with_data_url(own_file, "xmlhttprequest", page));
        let own_page = Some("moz-extension://00000000-0000-4000-8000-0000000000aa/page.html");
        assert!(listeners.may_answer_with_data_url("https://x.a.org/", "xmlhttprequest", own_page));
        for resource_type in ["main_frame", "sub_frame", "object", "script", "websocket", "other"] {
            assert!(
                !listeners.may_answer_with_data_url("https://x.a.org/", resource_type, page),
                "{resource_type}"
            );
        }
        // Both the URL and the document must be the extension's to see.
        assert!(!listeners.may_answer_with_data_url("https://b.org/", "xmlhttprequest", page));
        assert!(!listeners.may_answer_with_data_url("https://x.a.org/", "xmlhttprequest", Some("https://b.org/")));
        assert!(!listeners.may_answer_with_data_url("https://x.a.org/", "xmlhttprequest", Some("file:///a.org/x")));
        assert!(!listeners.may_answer_with_data_url("https://x.a.org/", "xmlhttprequest", None));
        let other_extension = Some("moz-extension://00000000-0000-4000-8000-0000000000bb/page.html");
        assert!(!listeners.may_answer_with_data_url("https://x.a.org/", "xmlhttprequest", other_extension));
    }

    #[test]
    fn blocking_responses_cancel_or_redirect_to_web_urls() {
        assert_eq!(
            parse(r#"{"cancel":true,"redirectUrl":["https://a.org/"]}"#, "onBeforeRequest"),
            BlockingResponse {
                cancel: true,
                ..BlockingResponse::default()
            }
        );
        assert_eq!(
            parse(r#"{"redirectUrl":["https://a.org/x"]}"#, "onBeforeRequest").redirect_url,
            Some("https://a.org/x".to_owned())
        );
        let extension_url = "moz-extension://00000000-0000-4000-8000-0000000000aa/war.js";
        assert_eq!(
            parse(
                &format!(r#"{{"redirectUrl":["{extension_url}"]}}"#),
                "onHeadersReceived"
            )
            .redirect_url,
            Some(extension_url.to_owned())
        );
        for response in [
            r#"{"redirectUrl":["https://example.com/"]}"#,
            r#"{"redirectUrl":["javascript:alert(1)"]}"#,
            r#"{"redirectUrl":["file:///etc/passwd"]}"#,
            r#"{"redirectUrl":["relative"]}"#,
            r#"{"redirectUrl":["moz-extension://00000000-0000-4000-8000-0000000000aa/private.js"]}"#,
            r#"{"cancel":1}"#,
            "null",
            "[",
        ] {
            assert_eq!(
                parse(response, "onBeforeRequest"),
                BlockingResponse::default(),
                "{response}"
            );
        }
        // onBeforeSendHeaders does not redirect.
        assert_eq!(
            parse(r#"{"redirectUrl":["https://a.org/x"]}"#, "onBeforeSendHeaders"),
            BlockingResponse::default()
        );
    }

    #[test]
    fn blocking_responses_replace_valid_headers() {
        assert_eq!(
            parse(
                r#"{"requestHeaders":[[{"name":"X-A","value":"1"},{"name":"Host","value":"evil"},{"name":"X-B","binaryValue":[255]}]]}"#,
                "onBeforeSendHeaders"
            )
            .headers,
            Some(vec![
                (b"X-A".to_vec(), b"1".to_vec()),
                (b"X-B".to_vec(), vec![255])
            ])
        );
        assert_eq!(
            parse(
                r#"{"responseHeaders":[[{"name":"Content-Security-Policy","value":"script-src 'none'"}]]}"#,
                "onHeadersReceived"
            )
            .headers,
            Some(vec![(
                b"Content-Security-Policy".to_vec(),
                b"script-src 'none'".to_vec()
            )])
        );
        for headers in [
            r#"[{"name":"X A","value":"1"}]"#,
            r#"[{"name":"X-A","value":"1\r\nX-B: 2"}]"#,
            r#"[{"name":"X-A","binaryValue":[256]}]"#,
            r#"[{"name":"X-A"}]"#,
            r#"{"name":"X-A","value":"1"}"#,
        ] {
            let json = format!(r#"{{"responseHeaders":[{headers}]}}"#);
            assert_eq!(parse(&json, "onHeadersReceived").headers, None, "{headers}");
        }
        // The first listener whose headers are valid replaces the headers, and the first that redirects to a valid URL
        // redirects the request.
        assert_eq!(
            parse(
                r#"{"responseHeaders":[[{"name":"X A","value":"1"}],[{"name":"X-B","value":"2"}],[]]}"#,
                "onHeadersReceived"
            )
            .headers,
            Some(vec![(b"X-B".to_vec(), b"2".to_vec())])
        );
        assert_eq!(
            parse(
                r#"{"redirectUrl":["relative","https://a.org/y","https://a.org/z"]}"#,
                "onBeforeRequest"
            )
            .redirect_url,
            Some("https://a.org/y".to_owned())
        );
        // Each event replaces only its own headers.
        assert_eq!(
            parse(r#"{"responseHeaders":[[]]}"#, "onBeforeSendHeaders").headers,
            None
        );
    }

    #[test]
    fn listeners_stop_blocking_with_the_permission() {
        let mut manifest = Manifest::default();
        manifest.permissions.api = vec![
            "webRequest".to_owned(),
            "webRequestBlocking".to_owned(),
            "webRequestAuthProvider".to_owned(),
        ];
        manifest.permissions.hosts = vec!["<all_urls>".to_owned()];
        let mut listeners = WebRequestListeners::new(&manifest, ExtensionFlavor::Firefox, UUID).unwrap();
        for arguments in [
            json!(["onBeforeRequest", 1, { "urls": ["<all_urls>"] }, ["blocking"]]),
            json!(["onAuthRequired", 2, { "urls": ["<all_urls>"] }, ["blocking"]]),
        ] {
            let Value::Array(arguments) = arguments else {
                unreachable!()
            };
            listeners.handle(DOCUMENT, "addListener", &arguments).unwrap();
        }
        let recorded = listeners.blocking_listeners_of(DOCUMENT);
        listeners.prime(&recorded, PrimedListeners::All);
        manifest.permissions.api.retain(|name| name != "webRequestBlocking");
        assert!(listeners.permissions_did_change(&manifest));
        assert!(!listeners.may_block_event("onBeforeRequest"));
        assert!(listeners.may_block_event("onAuthRequired"));
        assert!(listeners.blocking_listeners_of(DOCUMENT).contains("onAuthRequired"));
        assert!(!listeners.blocking_listeners_of(DOCUMENT).contains("onBeforeRequest"));
        assert!(!listeners.holds_at_start("onBeforeRequest", "https://a.org/", "script", false));
        manifest.permissions.api.retain(|name| name != "webRequestAuthProvider");
        assert!(listeners.permissions_did_change(&manifest));
        assert_eq!(listeners.blocking_listeners_of(DOCUMENT), "[]");
        assert!(!listeners.clear_primed());
    }

    #[test]
    fn listeners_with_headers_see_them() {
        let mut listeners = listeners(&["webRequest", "<all_urls>"]);
        assert!(
            add(
                &mut listeners,
                r#"["onHeadersReceived",1,{"urls":["<all_urls>"]},["responseHeaders"]]"#
            )
            .is_ok()
        );
        assert!(
            add(
                &mut listeners,
                r#"["onHeadersReceived",2,{"urls":["<all_urls>"]},null]"#
            )
            .is_ok()
        );
        let headers = [(b"Content-Type".to_vec(), b"text/html".to_vec())];
        let mut info = request("https://a.org/", "main_frame", None);
        info.status_code = Some(200);
        info.response_headers = &headers;
        let recipients = listeners.recipients("onHeadersReceived", &info);
        assert_eq!(recipients.len(), 2);
        let with: Value = serde_json::from_str(&recipients[0].arguments_json).unwrap();
        assert_eq!(with[0], json!([1]));
        assert_eq!(with[1]["statusCode"], 200);
        assert_eq!(
            with[1]["responseHeaders"],
            json!([{ "name": "Content-Type", "value": "text/html" }])
        );
        let without: Value = serde_json::from_str(&recipients[1].arguments_json).unwrap();
        assert_eq!(without[0], json!([2]));
        assert!(without[1].get("responseHeaders").is_none());
    }

    #[test]
    fn urls_whose_requests_listeners_may_see() {
        let mut narrow = listeners(&["webRequest", "<all_urls>"]);
        assert!(narrow.observed_url_patterns().is_empty());
        assert!(
            add(
                &mut narrow,
                r#"["onBeforeRequest",1,{"urls":["*://b.example.com/*","*://a.example.com/*"]},null]"#
            )
            .is_ok()
        );
        assert!(
            add(
                &mut narrow,
                r#"["onCompleted",2,{"urls":["*://a.example.com/*"]},null]"#
            )
            .is_ok()
        );
        assert_eq!(
            narrow.observed_url_patterns(),
            ["*://a.example.com/*", "*://b.example.com/*"]
        );
        // The patterns of schemes whose requests no listener sees are not among them.
        assert!(
            add(
                &mut narrow,
                r#"["onCompleted",3,{"urls":["*://c.example.com/*","data:*","moz-extension://*/*"]},null]"#
            )
            .is_ok()
        );
        assert_eq!(
            narrow.observed_url_patterns(),
            ["*://a.example.com/*", "*://b.example.com/*", "*://c.example.com/*"]
        );
        // A listener of every URL sees the requests of the URLs of the host permissions.
        let mut wide = listeners(&["webRequest", "*://*.example.org/*", "https://example.net/only/*"]);
        assert!(add(&mut wide, r#"["onBeforeRequest",1,{"urls":["<all_urls>"]},null]"#).is_ok());
        assert_eq!(
            wide.observed_url_patterns(),
            ["*://*.example.org/*", "https://example.net/*"]
        );
    }

    #[test]
    fn host_permissions_grant_every_path_of_their_hosts() {
        let mut listeners = listeners(&["webRequest", "https://a.example.com/only/*"]);
        assert!(add(&mut listeners, r#"["onBeforeRequest",1,{"urls":["<all_urls>"]},null]"#).is_ok());
        let request_of_other_path = request(
            "https://a.example.com/other/x.js",
            "script",
            Some("https://a.example.com/page.html"),
        );
        let recipients = listeners.recipients("onBeforeRequest", &request_of_other_path);
        assert_eq!(recipients.len(), 1);
        let arguments: Value = serde_json::from_str(&recipients[0].arguments_json).unwrap();
        assert_eq!(arguments[1]["documentUrl"], json!("https://a.example.com/page.html"));
        let of_other_host = request("https://b.example.com/only/x.js", "script", None);
        assert!(recipient_ids(&listeners, &of_other_host).is_empty());
        let for_other_host = request(
            "https://a.example.com/only/x.js",
            "script",
            Some("https://b.example.com/only/"),
        );
        assert!(recipient_ids(&listeners, &for_other_host).is_empty());
    }

    #[test]
    fn documents_that_no_extension_may_see_or_that_pages_make_up() {
        // A request of a file: document, which no extension may see yet, even with a host permission for all URLs.
        let mut all_urls = listeners(&["webRequest", "<all_urls>"]);
        assert!(add(&mut all_urls, r#"["onBeforeRequest",1,{"urls":["<all_urls>"]},null]"#).is_ok());
        let of_file = request(
            "https://a.example.com/x.png",
            "image",
            Some("file:///home/user/page.html"),
        );
        assert!(recipient_ids(&all_urls, &of_file).is_empty());
        let from_file = request(
            "https://a.example.com/",
            "main_frame",
            Some("file:///home/user/page.html"),
        );
        let details: Value =
            serde_json::from_str(&all_urls.recipients("onBeforeRequest", &from_file)[0].arguments_json).unwrap();
        assert!(details[1].get("originUrl").is_none());
        // A document URL that the process of a page names, which may be anything.
        for document_url in ["moz-extension:opaque", "moz-extension://", "", "not a URL", "https://"] {
            let of_odd_document = request("https://a.example.com/x.png", "image", Some(document_url));
            for recipient in all_urls.recipients("onBeforeRequest", &of_odd_document) {
                let details: Value = serde_json::from_str(&recipient.arguments_json).unwrap();
                assert!(details[1].get("documentUrl").is_none());
            }
        }
    }

    #[test]
    fn blocking_listeners_of_auth_requests_need_a_permission_and_answer_with_credentials() {
        let blocking = r#"["onAuthRequired",1,{"urls":["<all_urls>"]},["blocking"]]"#;
        assert!(add(&mut listeners(&["webRequest", "<all_urls>"]), blocking).is_err());
        let async_blocking = r#"["onAuthRequired",1,{"urls":["<all_urls>"]},["asyncBlocking"]]"#;
        assert!(add(&mut listeners(&["webRequest", "<all_urls>"]), async_blocking).is_err());
        let both = r#"["onAuthRequired",1,{"urls":["<all_urls>"]},["blocking","asyncBlocking"]]"#;
        assert!(
            add(
                &mut listeners(&["webRequest", "webRequestBlocking", "<all_urls>"]),
                both
            )
            .is_err()
        );
        let mut auth_provider = listeners(&["webRequest", "webRequestAuthProvider", "<all_urls>"]);
        assert!(add(&mut auth_provider, blocking).is_ok());
        assert!(
            add(
                &mut auth_provider,
                r#"["onHeadersReceived",2,{"urls":["<all_urls>"]},["blocking"]]"#
            )
            .is_err()
        );
        let mut info = request("https://a.org/", "xmlhttprequest", None);
        info.status_code = Some(401);
        let recipients = auth_provider.recipients("onAuthRequired", &info);
        assert_eq!(recipients.len(), 1);
        assert!(recipients[0].blocking);
        // NB: An extension without the host permission for the URL of the request never sees it.
        let mut other_host = listeners(&["webRequest", "webRequestBlocking", "*://b.org/*"]);
        assert!(
            add(
                &mut other_host,
                r#"["onAuthRequired",1,{"urls":["<all_urls>"]},["blocking"]]"#
            )
            .is_ok()
        );
        assert!(other_host.recipients("onAuthRequired", &info).is_empty());

        let credentials = |username: &str, password: &str| {
            Some(Credentials {
                username: username.to_owned(),
                password: password.to_owned(),
            })
        };
        let auth = |json: &str| parse(json, "onAuthRequired");
        assert_eq!(
            auth(r#"{"authCredentials":[{"username":"a","password":"b"},{"username":"c","password":"d"}]}"#)
                .credentials,
            credentials("a", "b")
        );
        // The first valid credentials count, and a cancel overrides them.
        assert_eq!(
            auth(r#"{"authCredentials":[{"username":"a"},{"username":"a\u0000","password":""},{"username":"","password":"p"}]}"#)
                .credentials,
            credentials("", "p")
        );
        let cancel = auth(r#"{"cancel":true,"authCredentials":[{"username":"a","password":"b"}]}"#);
        assert!(cancel.cancel && cancel.credentials.is_none());
        let long = "x".repeat(MAX_CREDENTIAL_LENGTH + 1);
        let too_long = format!(r#"{{"authCredentials":[{{"username":"{long}","password":"b"}}]}}"#);
        assert_eq!(auth(&too_long).credentials, None);
        // Only onAuthRequired takes credentials, and they are never printed.
        let other = r#"{"authCredentials":[{"username":"a","password":"b"}]}"#;
        assert_eq!(parse(other, "onHeadersReceived").credentials, None);
        assert_eq!(format!("{:?}", auth(other).credentials), "Some(Credentials)");
    }

    #[test]
    fn listeners_of_auth_requests_only_see_them() {
        let mut listeners = listeners(&["webRequest", "webRequestBlocking", "<all_urls>"]);
        assert!(
            add(
                &mut listeners,
                r#"["onAuthRequired",1,{"urls":["<all_urls>"]},["blocking"]]"#
            )
            .is_ok()
        );
        assert!(
            add(
                &mut listeners,
                r#"["onAuthRequired",1,{"urls":["<all_urls>"]},["asyncBlocking","responseHeaders"]]"#
            )
            .is_ok()
        );
        let headers = [(
            b"WWW-Authenticate".to_vec(),
            br#"Basic charset="UTF-8, or not", realm="Some \"realm\"", Bearer realm="other""#.to_vec(),
        )];
        let mut info = request("https://a.org:8443/", "main_frame", None);
        info.status_code = Some(401);
        info.response_headers = &headers;
        let recipients = listeners.recipients("onAuthRequired", &info);
        assert_eq!(recipients.len(), 1);
        assert!(recipients[0].blocking);
        let arguments: Value = serde_json::from_str(&recipients[0].arguments_json).unwrap();
        assert_eq!(arguments[1]["scheme"], "basic");
        assert_eq!(arguments[1]["realm"], r#"Some "realm""#);
        assert_eq!(arguments[1]["isProxy"], false);
        assert_eq!(arguments[1]["challenger"], json!({ "host": "a.org", "port": 8443 }));
        assert_eq!(arguments[1]["statusCode"], 401);
        assert_eq!(arguments[1]["responseHeaders"][0]["name"], "WWW-Authenticate");

        let mut info = request("https://a.org/", "main_frame", None);
        info.status_code = Some(407);
        let arguments: Value =
            serde_json::from_str(&listeners.recipients("onAuthRequired", &info)[0].arguments_json).unwrap();
        assert_eq!(arguments[1]["scheme"], "");
        assert!(arguments[1].get("realm").is_none());
        assert_eq!(arguments[1]["isProxy"], true);
        assert_eq!(arguments[1]["challenger"]["port"], 443);
    }

    #[test]
    fn auth_requests_name_the_challenge_that_credentials_answer() {
        let header = |name: &str, value: &str| (name.as_bytes().to_vec(), value.as_bytes().to_vec());
        let named = |scheme: &str, realm: Option<&str>| (scheme.to_owned(), realm.map(str::to_owned));
        let www_authenticate = |value: &str| [header("WWW-Authenticate", value)];

        assert_eq!(
            challenge_of(&www_authenticate(r#"Negotiate, Basic realm="x""#), false),
            named("basic", Some("x"))
        );
        assert_eq!(
            challenge_of(
                &[
                    header("WWW-Authenticate", "Negotiate"),
                    header("www-authenticate", r#"Basic realm="x""#)
                ],
                false
            ),
            named("basic", Some("x"))
        );
        assert_eq!(
            challenge_of(
                &www_authenticate(r#"Digest realm="d", nonce="1", Basic realm="b""#),
                false
            ),
            named("basic", Some("b"))
        );
        assert_eq!(
            challenge_of(&www_authenticate(r#"Basic realm="one", Basic realm="two""#), false),
            named("basic", Some("one"))
        );
        assert_eq!(
            challenge_of(&www_authenticate(r#"Digest realm="d", nonce="1""#), false),
            named("digest", Some("d"))
        );
        assert_eq!(
            challenge_of(&[header("Proxy-Authenticate", r#"Negotiate, Basic realm="p""#)], true),
            named("negotiate", None)
        );
        assert_eq!(challenge_of(&[], false), named("", None));
    }

    #[test]
    fn blocking_listeners_of_the_last_session_hold_requests_until_cleared() {
        let mut last_session = listeners(&["webRequest", "webRequestBlocking", "https://*.a.org/*"]);
        add(
            &mut last_session,
            r#"["onBeforeRequest",1,{"urls":["https://*/*"],"types":["script"]},["blocking"]]"#,
        )
        .unwrap();
        add(&mut last_session, r#"["onCompleted",2,{"urls":["<all_urls>"]},null]"#).unwrap();
        let recorded = last_session.blocking_listeners_of(DOCUMENT);
        assert_eq!(
            recorded,
            r#"[{"event":"onBeforeRequest","filter":{"urls":["https://*/*"],"types":["script"]}}]"#
        );

        let mut started = listeners(&["webRequest", "webRequestBlocking", "https://*.a.org/*"]);
        assert!(!started.has_listeners("onBeforeRequest"));
        started.prime(&recorded, PrimedListeners::All);
        assert!(started.has_listeners("onBeforeRequest"));
        assert_eq!(started.observed_url_patterns(), vec!["https://*/*".to_owned()]);
        assert!(started.holds_at_start("onBeforeRequest", "https://x.a.org/s.js", "script", false));
        assert!(!started.holds_at_start("onBeforeRequest", "https://x.a.org/i.png", "image", false));
        assert!(!started.holds_at_start("onBeforeRequest", "https://b.org/s.js", "script", false));
        assert!(!started.holds_at_start("onHeadersReceived", "https://x.a.org/s.js", "script", false));
        assert!(started.clear_primed());
        assert!(!started.clear_primed());
        assert!(!started.holds_at_start("onBeforeRequest", "https://x.a.org/s.js", "script", false));

        // NB: The body of a request that a listener of the last session holds is read for it as the request starts.
        add(
            &mut last_session,
            r#"["onBeforeRequest",3,{"urls":["https://*.a.org/form"]},["blocking","requestBody"]]"#,
        )
        .unwrap();
        let recorded_with_body = last_session.blocking_listeners_of(DOCUMENT);
        assert_eq!(
            recorded_with_body,
            r#"[{"event":"onBeforeRequest","filter":{"urls":["https://*/*"],"types":["script"]}},{"event":"onBeforeRequest","filter":{"urls":["https://*.a.org/form"]},"requestBody":true}]"#
        );
        assert!(started.request_body_url_patterns().is_empty());
        started.prime(&recorded_with_body, PrimedListeners::All);
        assert_eq!(started.request_body_url_patterns(), ["https://*.a.org/form"]);
        assert!(started.clear_primed());
        assert!(started.request_body_url_patterns().is_empty());
        assert!(last_session.handle(DOCUMENT, "removeListener", &[json!(3)]).is_ok());

        // NB: Without webRequestBlocking now, nothing of the last session holds requests, nor does what is not valid.
        let mut without_blocking = listeners(&["webRequest", "https://*.a.org/*"]);
        without_blocking.prime(&recorded, PrimedListeners::All);
        assert!(!without_blocking.clear_primed());
        started.prime(
            r#"[{"event":"onNothing","filter":{"urls":["<all_urls>"]}},7]"#,
            PrimedListeners::All,
        );
        assert!(!started.clear_primed());

        // NB: Too many listeners are kept as one filter of all URLs per event.
        for id in 0..=MAX_RECORDED_LISTENERS as u64 {
            add(
                &mut last_session,
                &format!(
                    r#"["onHeadersReceived",{},{{"urls":["https://{id}.a.org/*"]}},["blocking"]]"#,
                    id + 10
                ),
            )
            .unwrap();
        }
        assert_eq!(
            last_session.blocking_listeners_of(DOCUMENT),
            r#"[{"event":"onBeforeRequest","filter":{"urls":["<all_urls>"]}},{"event":"onHeadersReceived","filter":{"urls":["<all_urls>"]}}]"#
        );
    }

    #[test]
    fn blocking_listeners_of_the_last_session_keep_their_privacy() {
        let mut last_session = listeners(&["webRequest", "webRequestBlocking", "https://*.a.org/*"]);
        add(
            &mut last_session,
            r#"["onBeforeRequest",1,{"urls":["https://*.a.org/p"],"incognito":true},["blocking"]]"#,
        )
        .unwrap();
        add(
            &mut last_session,
            r#"["onBeforeRequest",2,{"urls":["https://*.a.org/n"],"incognito":false},["blocking"]]"#,
        )
        .unwrap();
        let recorded = last_session.blocking_listeners_of(DOCUMENT);
        assert_eq!(
            recorded,
            r#"[{"event":"onBeforeRequest","filter":{"urls":["https://*.a.org/p"],"incognito":true}},{"event":"onBeforeRequest","filter":{"urls":["https://*.a.org/n"],"incognito":false}}]"#
        );
        let mut started = listeners(&["webRequest", "webRequestBlocking", "https://*.a.org/*"]);
        started.prime(&recorded, PrimedListeners::All);
        assert!(started.holds_at_start("onBeforeRequest", "https://x.a.org/p", "script", true));
        assert!(!started.holds_at_start("onBeforeRequest", "https://x.a.org/p", "script", false));
        assert!(started.holds_at_start("onBeforeRequest", "https://x.a.org/n", "script", false));
        assert!(!started.holds_at_start("onBeforeRequest", "https://x.a.org/n", "script", true));
    }

    #[test]
    fn blocking_listeners_for_own_files_hold_requests_at_start() {
        let own_file = format!("moz-extension://{UUID}/war/probe.js");
        let mut last_session = listeners(&["webRequest", "webRequestBlocking"]);
        add(
            &mut last_session,
            &format!(r#"["onBeforeRequest",1,{{"urls":["moz-extension://{UUID}/war/*"]}},["blocking"]]"#),
        )
        .unwrap();
        let recorded = last_session.blocking_listeners_of(DOCUMENT);
        let mut started = listeners(&["webRequest", "webRequestBlocking"]);
        started.prime(&recorded, PrimedListeners::All);
        assert!(started.holds_at_start("onBeforeRequest", &own_file, "script", false));
        assert!(!started.holds_at_start(
            "onBeforeRequest",
            &format!("moz-extension://{UUID}/other.js"),
            "script",
            false
        ));

        // NB: Too many listeners keep a pattern of all of the extension's files.
        for id in 0..=MAX_RECORDED_LISTENERS as u64 {
            add(
                &mut last_session,
                &format!(
                    r#"["onBeforeRequest",{},{{"urls":["https://{id}.a.org/*"]}},["blocking"]]"#,
                    id + 10
                ),
            )
            .unwrap();
        }
        let recorded = last_session.blocking_listeners_of(DOCUMENT);
        assert_eq!(
            recorded,
            format!(r#"[{{"event":"onBeforeRequest","filter":{{"urls":["<all_urls>","moz-extension://{UUID}/*"]}}}}]"#)
        );
        let mut started = listeners(&["webRequest", "webRequestBlocking"]);
        started.prime(&recorded, PrimedListeners::All);
        assert!(started.holds_at_start("onBeforeRequest", &own_file, "script", false));
    }

    #[test]
    fn only_listeners_that_ask_see_the_request_body() {
        let mut listeners = listeners(&["webRequest", "*://a.example.com/*"]);
        assert!(listeners.request_body_url_patterns().is_empty());
        for arguments in [
            r#"["onBeforeRequest",1,{"urls":["*://a.example.com/form"]},["requestBody"]]"#,
            r#"["onBeforeRequest",2,{"urls":["<all_urls>"]},null]"#,
            r#"["onSendHeaders",3,{"urls":["<all_urls>"]},["requestBody"]]"#,
        ] {
            assert!(add(&mut listeners, arguments).is_ok());
        }
        assert_eq!(listeners.request_body_url_patterns(), ["*://a.example.com/form"]);

        let body = request_body_json(&RequestBody::FormData(vec![
            ("a".into(), "1".into()),
            ("a".into(), "2".into()),
        ]));
        assert_eq!(body, json!({ "formData": { "a": ["1", "2"] } }));
        let details_of = |request: &RequestInfo| -> Vec<(Value, Option<Value>)> {
            listeners
                .recipients("onBeforeRequest", request)
                .into_iter()
                .map(|recipient| {
                    let arguments: Value = serde_json::from_str(&recipient.arguments_json).unwrap();
                    (arguments[0].clone(), arguments[1].get("requestBody").cloned())
                })
                .collect()
        };
        let mut post = request(
            "https://a.example.com/form",
            "main_frame",
            Some("https://a.example.com/"),
        );
        post.request_body = Some(&body);
        assert_eq!(
            details_of(&post),
            [(json!([1]), Some(body.clone())), (json!([2]), None)]
        );
        // NB: The body is the data of the document that sent it, which the extension may not see.
        post.document_url = Some("https://b.example.com/");
        assert_eq!(details_of(&post), [(json!([1, 2]), None)]);
        post.document_url = None;
        assert_eq!(
            details_of(&post),
            [(json!([1]), Some(body.clone())), (json!([2]), None)]
        );

        assert!(listeners.handle(DOCUMENT, "removeListener", &[json!(1)]).is_ok());
        assert!(listeners.request_body_url_patterns().is_empty());
        assert!(
            add(
                &mut listeners,
                r#"["onBeforeRequest",4,{"urls":["<all_urls>"]},["requestBody"]]"#
            )
            .is_ok()
        );
        assert_eq!(listeners.request_body_url_patterns(), ["*://a.example.com/*"]);
        listeners.retain_documents(&[]);
        assert!(listeners.request_body_url_patterns().is_empty());
    }

    #[test]
    fn raw_request_bodies_say_whether_they_were_cut() {
        assert_eq!(
            request_body_json(&RequestBody::Raw {
                bytes: vec![1, 2],
                original_size: 2,
            }),
            json!({ "raw": [{ "bytes": "AQI=" }] })
        );
        assert_eq!(
            request_body_json(&RequestBody::Raw {
                bytes: vec![1, 2],
                original_size: 9,
            }),
            json!({ "raw": [{ "bytes": "AQI=", "truncated": true, "originalSize": 9 }] })
        );
        assert_eq!(
            request_body_json(&RequestBody::Error("Form data is too large")),
            json!({ "error": "Form data is too large" })
        );
    }
}
