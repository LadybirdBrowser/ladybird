/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the webNavigation API of extensions: the listeners of its events, with the URL filters that pick
//! the navigations they see, the details of each event, and the frames of a tab.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation

use std::collections::BTreeMap;
use std::net::IpAddr;

use liburl_rust::Url;
use liburl_rust::url::{ExcludeFragment, default_port_for_scheme};
use serde_json::{Map, Value, json};

use super::parse_url;
use super::tabs::optional_string;
use super::web_request::DocumentKey;

/// The events of the API.
pub const EVENTS: [&str; 9] = [
    "onBeforeNavigate",
    "onCommitted",
    "onDOMContentLoaded",
    "onCompleted",
    "onErrorOccurred",
    "onCreatedNavigationTarget",
    "onReferenceFragmentUpdated",
    "onTabReplaced",
    "onHistoryStateUpdated",
];

/// How many listeners a document may have, and how many URL filters a listener.
const MAX_LISTENERS_PER_DOCUMENT: usize = 1024;
const MAX_URL_FILTERS: usize = 1024;
/// How long, in bytes, a regular expression of a URL filter may be, and how many URL filters with regular expressions
/// the listeners of a document may have, with how many bytes of them in all.
const MAX_PATTERN_LENGTH: usize = 2048;
const MAX_URL_FILTERS_WITH_PATTERNS_PER_DOCUMENT: usize = 1024;
const MAX_PATTERN_BYTES_PER_DOCUMENT: usize = 256 * 1024;

/// A condition of a URL filter, which all of the filter's conditions must meet.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/events/UrlFilter
#[derive(Debug)]
enum Condition {
    Contains(Part, String),
    Equals(Part, String),
    Prefix(Part, String),
    Suffix(Part, String),
    Schemes(Vec<String>),
    /// Ports, and ranges of them.
    Ports(Vec<(u16, u16)>),
    /// Blocks of IP addresses, one of which a host that is an IP address must be in.
    CidrBlocks(Vec<CidrBlock>),
    /// A regular expression, of the length, which the extension's own page matches with the JavaScript regular
    /// expressions of its realm, after the Hub decided that the other conditions are met. It can only narrow what the
    /// listener sees. The page keeps the patterns of its listeners, so the Hub keeps only their length.
    Matches(RegExpPart, usize),
}

/// The string that a regular expression of a URL filter is matched against.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RegExpPart {
    /// The URL without its fragment, for urlMatches.
    Url,
    /// The URL without its query and fragment, for originAndPathMatches.
    OriginAndPath,
}

/// The part of a URL that a condition is about.
#[derive(Clone, Copy, Debug)]
enum Part {
    Host,
    Path,
    Query,
    /// The URL without its fragment.
    Url,
}

type UrlFilter = Vec<Condition>;

/// A block of IP addresses, as "192.168.0.0/16" or "fe80::/10".
#[derive(Debug)]
struct CidrBlock {
    address: IpAddr,
    prefix_length: u32,
}

impl CidrBlock {
    fn parse(text: &str) -> Option<Self> {
        let (address, prefix_length) = text.split_once('/')?;
        let address: IpAddr = address.parse().ok()?;
        let prefix_length: u32 = prefix_length.parse().ok()?;
        let bits = if address.is_ipv4() { 32 } else { 128 };
        (prefix_length <= bits).then_some(Self { address, prefix_length })
    }

    fn contains(&self, address: IpAddr) -> bool {
        let (block, address, bits) = match (self.address, address) {
            (IpAddr::V4(block), IpAddr::V4(address)) => (u32::from(block) as u128, u32::from(address) as u128, 32),
            (IpAddr::V6(block), IpAddr::V6(address)) => (u128::from(block), u128::from(address), 128),
            _ => return false,
        };
        let shift = bits - self.prefix_length;
        shift >= 128 || (block >> shift) == (address >> shift)
    }
}

/// The IP address that the URL's host is, if it is one.
fn ip_address_of_host(url: &Url) -> Option<IpAddr> {
    let host = url.serialized_host()?;
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    host.parse().ok()
}

#[derive(Debug)]
struct Listener {
    event: &'static str,
    /// The URL filters, one of which a navigation's URL must match, if there are any.
    urls: Option<Vec<UrlFilter>>,
}

impl Listener {
    /// Whether the listener sees the event of a navigation to the URL, which is none if it does not parse.
    fn sees(&self, event: &str, url: Option<&Url>) -> bool {
        self.event == event
            && self
                .urls
                .as_ref()
                .is_none_or(|filters| url.is_some_and(|url| filters.iter().any(|filter| matches(filter, url))))
    }
}

/// The part of a URL that a condition with the name is about, and the kind of the condition, as "Contains".
fn part_and_kind(name: &str) -> Option<(Part, &str)> {
    for (prefix, part) in [
        ("host", Part::Host),
        ("path", Part::Path),
        ("query", Part::Query),
        ("url", Part::Url),
    ] {
        if let Some(kind) = name.strip_prefix(prefix) {
            return Some((part, kind));
        }
    }
    None
}

fn parse_url_filter(filter: &Value) -> Result<UrlFilter, String> {
    let Value::Object(filter) = filter else {
        return Err("A URL filter is not an object".to_owned());
    };
    let mut conditions = Vec::new();
    for (name, value) in filter {
        let condition = match (name.as_str(), value) {
            ("schemes", Value::Array(schemes)) => Condition::Schemes(
                schemes
                    .iter()
                    .map(|scheme| {
                        scheme
                            .as_str()
                            .map(str::to_ascii_lowercase)
                            .ok_or("A scheme is not a string")
                    })
                    .collect::<Result<_, _>>()?,
            ),
            ("ports", Value::Array(ports)) => Condition::Ports(
                ports
                    .iter()
                    .map(|port| {
                        let as_port = |value: &Value| value.as_u64().and_then(|port| u16::try_from(port).ok());
                        match port {
                            Value::Array(range) if range.len() == 2 => as_port(&range[0]).zip(as_port(&range[1])),
                            _ => as_port(port).map(|port| (port, port)),
                        }
                        .ok_or("A port is not valid")
                    })
                    .collect::<Result<_, _>>()?,
            ),
            ("urlMatches" | "originAndPathMatches", Value::String(pattern)) => {
                if pattern.len() > MAX_PATTERN_LENGTH {
                    return Err(format!("The {name} of a URL filter is too long"));
                }
                let part = if name == "urlMatches" {
                    RegExpPart::Url
                } else {
                    RegExpPart::OriginAndPath
                };
                Condition::Matches(part, pattern.len())
            }
            // NB: The browser has no IP addresses of hosts that are names, so only hosts that are IP addresses match.
            ("cidrBlocks", Value::Array(blocks)) => Condition::CidrBlocks(
                blocks
                    .iter()
                    .map(|block| {
                        block
                            .as_str()
                            .and_then(CidrBlock::parse)
                            .ok_or("A CIDR block is not valid")
                    })
                    .collect::<Result<_, _>>()?,
            ),
            (name, Value::String(text)) => {
                let Some((part, kind)) = part_and_kind(name) else {
                    return Err(format!("{name} is not a condition of a URL filter"));
                };
                // NB: Hosts are compared in lowercase, as URLs give them.
                let text = match part {
                    Part::Host => text.to_ascii_lowercase(),
                    _ => text.clone(),
                };
                match kind {
                    "Contains" => Condition::Contains(part, text),
                    "Equals" => Condition::Equals(part, text),
                    "Prefix" => Condition::Prefix(part, text),
                    "Suffix" => Condition::Suffix(part, text),
                    _ => return Err(format!("{name} is not a condition of a URL filter")),
                }
            }
            (name, _) => return Err(format!("The {name} of a URL filter is not valid")),
        };
        conditions.push(condition);
    }
    Ok(conditions)
}

fn matches(filter: &UrlFilter, url: &Url) -> bool {
    filter.iter().all(|condition| {
        let part = |part: Part| match part {
            Part::Host => url.serialized_host().unwrap_or_default(),
            Part::Path => url.serialize_path(),
            Part::Query => url.query().unwrap_or_default(),
            Part::Url => url.serialize(ExcludeFragment::Yes),
        };
        match condition {
            // NB: hostContains sees the host with a dot before it, so that ".example.com" matches example.com.
            Condition::Contains(Part::Host, text) => format!(".{}", part(Part::Host)).contains(text.as_str()),
            Condition::Contains(name, text) => part(*name).contains(text.as_str()),
            Condition::Equals(name, text) => part(*name) == text,
            Condition::Prefix(name, text) => part(*name).starts_with(text.as_str()),
            Condition::Suffix(name, text) => part(*name).ends_with(text.as_str()),
            Condition::Schemes(schemes) => schemes.iter().any(|scheme| scheme == url.scheme()),
            Condition::Ports(ports) => url
                .port()
                .or_else(|| default_port_for_scheme(url.scheme()))
                .is_some_and(|port| ports.iter().any(|&(low, high)| (low..=high).contains(&port))),
            Condition::CidrBlocks(blocks) => {
                ip_address_of_host(url).is_some_and(|address| blocks.iter().any(|block| block.contains(address)))
            }
            // NB: A URL without an origin and a path, as about:blank, has nothing for originAndPathMatches to match, as
            //     other browsers do.
            Condition::Matches(RegExpPart::OriginAndPath, _) => !url.has_opaque_path(),
            Condition::Matches(RegExpPart::Url, _) => true,
        }
    })
}

/// The number of bytes of the regular expressions of the filter, if it has any.
fn pattern_bytes_of(filter: &UrlFilter) -> Option<usize> {
    filter
        .iter()
        .filter_map(|condition| match condition {
            Condition::Matches(_, length) => Some(*length),
            _ => None,
        })
        .reduce(|total, length| total + length)
}

/// How many URL filters with regular expressions the listeners have, and how many bytes of them.
fn pattern_usage<'a>(filters: impl Iterator<Item = &'a UrlFilter>) -> (usize, usize) {
    filters
        .filter_map(pattern_bytes_of)
        .fold((0, 0), |(count, bytes), length| (count + 1, bytes + length))
}

/// A navigation, or a change of a frame's document, that an event tells of.
pub struct NavigationInfo<'a> {
    pub tab_id: u64,
    pub frame_id: u64,
    /// The ID of the frame's parent, or -1 for the frame of the tab's top-level document.
    pub parent_frame_id: i64,
    pub document_id: Option<&'a str>,
    pub parent_document_id: Option<&'a str>,
    pub url: &'a str,
    /// What made the navigation, and how, for onCommitted, onReferenceFragmentUpdated and onHistoryStateUpdated.
    pub transition: Option<(&'a str, &'a [&'a str])>,
    /// Why the navigation failed, for onErrorOccurred.
    pub error: Option<&'a str>,
    /// The tab and the frame that opened the tab, for onCreatedNavigationTarget.
    pub source: Option<(u64, u64)>,
}

// A top-level frame always has ID 0, including while its first load is starting.
fn frame_type(frame_id: u64) -> &'static str {
    if frame_id == 0 { "outermost_frame" } else { "sub_frame" }
}

/// The webNavigation listeners of the pages of an extension.
#[derive(Debug, Default)]
pub struct WebNavigationListeners {
    listeners: BTreeMap<DocumentKey, BTreeMap<u64, Listener>>,
}

impl WebNavigationListeners {
    /// Runs webNavigation.addListener() or webNavigation.removeListener() for the document, with its arguments.
    pub fn handle(&mut self, document: DocumentKey, function: &str, arguments: &[Value]) -> Result<(), String> {
        match (function, arguments) {
            ("addListener", [event, id, filter]) => {
                let event = EVENTS
                    .iter()
                    .find(|name| event.as_str() == Some(name))
                    .ok_or("The event is not supported")?;
                let id = id.as_u64().ok_or("The listener ID is not valid")?;
                let urls = match filter {
                    Value::Null => None,
                    Value::Object(filter) => match filter.get("url") {
                        Some(Value::Array(urls)) if urls.len() > MAX_URL_FILTERS => {
                            return Err("The filter has too many URL filters".to_owned());
                        }
                        Some(Value::Array(urls)) => {
                            Some(urls.iter().map(parse_url_filter).collect::<Result<Vec<_>, _>>()?)
                        }
                        // INTEROP: A filter without URL filters lets the listener see every navigation, as one that is
                        //          not given does.
                        None => None,
                        _ => return Err("The filter has no list of URL filters".to_owned()),
                    },
                    _ => return Err("The filter is not an object".to_owned()),
                };
                let listeners = self.listeners.entry(document).or_default();
                if listeners.len() >= MAX_LISTENERS_PER_DOCUMENT && !listeners.contains_key(&id) {
                    return Err("The page has too many listeners".to_owned());
                }
                // NB: Each URL filter with regular expressions that matches a navigation is named in its event, so
                //     their number per document bounds what an event sends.
                let (count, bytes) = pattern_usage(
                    listeners
                        .iter()
                        .filter(|(other, _)| **other != id)
                        .filter_map(|(_, listener)| listener.urls.as_ref())
                        .chain(urls.iter())
                        .flatten(),
                );
                if count > MAX_URL_FILTERS_WITH_PATTERNS_PER_DOCUMENT || bytes > MAX_PATTERN_BYTES_PER_DOCUMENT {
                    return Err("The page has too many regular expressions in URL filters".to_owned());
                }
                listeners.insert(id, Listener { event, urls });
                Ok(())
            }
            ("removeListener", [id]) => {
                let id = id.as_u64().ok_or("The listener ID is not valid")?;
                if let Some(listeners) = self.listeners.get_mut(&document) {
                    listeners.remove(&id);
                }
                Ok(())
            }
            ("addListener" | "removeListener", _) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("webNavigation.{function}() is not supported")),
        }
    }

    /// Forgets the listeners of each document that is not one of the documents, which are those of the extension that
    /// are still active.
    pub fn retain_documents(&mut self, documents: &[DocumentKey]) {
        self.listeners.retain(|document, _| documents.contains(document));
    }

    /// The documents whose listeners see the event of the navigation, with the event's arguments as JSON: the IDs of
    /// the listeners, and the details of the navigation.
    pub fn recipients(&self, event: &str, navigation: &NavigationInfo) -> Vec<(DocumentKey, String)> {
        let url = parse_url(navigation.url);
        let mut details = Map::new();
        details.insert("tabId".to_owned(), json!(navigation.tab_id));
        details.insert("url".to_owned(), json!(navigation.url));
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onCreatedNavigationTarget
        // NB: The event tells of the tab that opened the tab, and not of a frame of the new tab.
        if let Some((source_tab_id, source_frame_id)) = navigation.source {
            details.insert("sourceTabId".to_owned(), json!(source_tab_id));
            details.insert("sourceFrameId".to_owned(), json!(source_frame_id));
            // NB: Extensions get no IDs of processes.
            details.insert("sourceProcessId".to_owned(), json!(-1));
        } else {
            details.insert("frameId".to_owned(), json!(navigation.frame_id));
            details.insert("frameType".to_owned(), json!(frame_type(navigation.frame_id)));
            details.insert("documentLifecycle".to_owned(), json!("active"));
            details.insert("parentFrameId".to_owned(), json!(navigation.parent_frame_id));
            if let Some(id) = navigation.document_id {
                details.insert("documentId".to_owned(), json!(id));
            }
            if let Some(id) = navigation.parent_document_id {
                details.insert("parentDocumentId".to_owned(), json!(id));
            }
        }
        let time_stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |duration| duration.as_secs_f64() * 1000.0);
        details.insert("timeStamp".to_owned(), json!(time_stamp));
        if let Some((transition_type, qualifiers)) = navigation.transition {
            details.insert("transitionType".to_owned(), json!(transition_type));
            details.insert("transitionQualifiers".to_owned(), json!(qualifiers));
        }
        if let Some(error) = navigation.error {
            details.insert("error".to_owned(), json!(error));
        }
        let details = Value::Object(details);

        // NB: A listener whose URL filters only match if regular expressions match too is sent with the indexes of those
        //     filters, and with the strings that they are matched against, for the page to match the patterns that it
        //     kept before it calls the listener.
        let strings_to_match = url.as_ref().map(|url| {
            let mut origin_and_path = url.clone();
            origin_and_path.set_query(None);
            origin_and_path.set_fragment(None);
            json!([
                url.serialize(ExcludeFragment::Yes),
                origin_and_path.serialize(ExcludeFragment::Yes)
            ])
        });
        let mut recipients = Vec::new();
        for (document, listeners) in &self.listeners {
            let mut ids = Vec::new();
            let mut ids_with_regular_expressions = Vec::new();
            for (&id, listener) in listeners.iter().filter(|(_, listener)| listener.event == event) {
                let Some(filters) = &listener.urls else {
                    ids.push(id);
                    continue;
                };
                let Some(url) = &url else { continue };
                let mut indexes = Vec::new();
                for (index, filter) in filters.iter().enumerate().filter(|(_, filter)| matches(filter, url)) {
                    if pattern_bytes_of(filter).is_none() {
                        indexes.clear();
                        ids.push(id);
                        break;
                    }
                    indexes.push(index);
                }
                if !indexes.is_empty() {
                    ids_with_regular_expressions.push(json!([id, indexes]));
                }
            }
            if ids_with_regular_expressions.is_empty() {
                if !ids.is_empty() {
                    recipients.push((*document, json!([ids, details]).to_string()));
                }
            } else {
                recipients.push((
                    *document,
                    json!([ids, details, ids_with_regular_expressions, strings_to_match]).to_string(),
                ));
            }
        }
        recipients
    }
}

/// Whether the parser start of the document of a navigation to the URL waits for the onCommitted listeners of an
/// extension to return, so that the scripts that they inject run before those of the page. Only an extension that may
/// inject into the document can use the wait, so one that may not keeps no page waiting.
pub fn holds_parser_start(
    listeners: &WebNavigationListeners,
    url: &str,
    may_inject_into: impl FnOnce() -> bool,
) -> bool {
    let parsed_url = parse_url(url);
    listeners
        .listeners
        .values()
        .flat_map(BTreeMap::values)
        .any(|listener| listener.sees("onCommitted", parsed_url.as_ref()))
        && may_inject_into()
}

/// A frame of a tab, for getFrame() and getAllFrames().
pub struct Frame {
    pub tab_id: u64,
    pub frame_id: u64,
    pub parent_frame_id: i64,
    pub document_id: String,
    pub parent_document_id: Option<String>,
    pub url: String,
    /// Whether the frame shows the page that tells of a navigation that failed.
    pub error_occurred: bool,
}

fn frame_json(frame: &Frame) -> Value {
    let mut details = json!({
        "errorOccurred": frame.error_occurred,
        "tabId": frame.tab_id,
        "frameId": frame.frame_id,
        "frameType": frame_type(frame.frame_id),
        "documentLifecycle": "active",
        "parentFrameId": frame.parent_frame_id,
        "documentId": frame.document_id,
        "url": frame.url,
    });
    if let Some(id) = &frame.parent_document_id {
        details["parentDocumentId"] = json!(id);
    }
    details
}

/// Runs webNavigation.getFrame() or webNavigation.getAllFrames(), with the arguments, on the frames of all tabs. A tab
/// that has no frames is not a tab.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getFrame
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getAllFrames
pub fn handle_frames_request(function: &str, arguments: &[Value], frames: &[Frame]) -> Result<String, String> {
    let [Value::Object(details)] = arguments else {
        return Err("The details are not an object".to_owned());
    };
    if function == "getFrame"
        && let Some(document_id) = optional_string(details, "documentId")?
    {
        let optional_id = |key| match details.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or_else(|| format!("{key} is not valid")),
        };
        let tab_id = optional_id("tabId")?;
        let frame_id = optional_id("frameId")?;
        // A document that went away or that belongs to another frame or tab gives the same answer.
        let found = frames.iter().find(|frame| {
            frame.document_id.eq_ignore_ascii_case(document_id)
                && tab_id.is_none_or(|id| id == frame.tab_id)
                && frame_id.is_none_or(|id| id == frame.frame_id)
        });
        return Ok(found.map_or(Value::Null, frame_json).to_string());
    }
    let tab_id = details
        .get("tabId")
        .and_then(Value::as_u64)
        .ok_or("The tab ID is not valid")?;
    let mut frames_of_tab = frames.iter().filter(|frame| frame.tab_id == tab_id).peekable();
    if frames_of_tab.peek().is_none() {
        return Err(format!("Invalid tab ID: {tab_id}"));
    }
    match function {
        "getFrame" => {
            let frame_id = details
                .get("frameId")
                .and_then(Value::as_u64)
                .ok_or("The frame ID is not valid")?;
            Ok(frames_of_tab
                .find(|frame| frame.frame_id == frame_id)
                .map_or(Value::Null, frame_json)
                .to_string())
        }
        "getAllFrames" => Ok(Value::Array(frames_of_tab.map(frame_json).collect()).to_string()),
        _ => Err(format!("webNavigation.{function}() is not supported")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn navigation(url: &str) -> NavigationInfo<'_> {
        NavigationInfo {
            tab_id: 2,
            frame_id: 0,
            parent_frame_id: -1,
            url,
            document_id: None,
            parent_document_id: None,
            transition: None,
            error: None,
            source: None,
        }
    }

    fn listen(listeners: &mut WebNavigationListeners, id: u64, filter: &str) -> Result<(), String> {
        let filter: Value = serde_json::from_str(filter).unwrap();
        listeners.handle((1, 1), "addListener", &[json!("onCommitted"), json!(id), filter])
    }

    fn ids_for(listeners: &WebNavigationListeners, url: &str) -> Vec<u64> {
        listeners
            .recipients("onCommitted", &navigation(url))
            .first()
            .map(|(_, arguments)| {
                let arguments: Value = serde_json::from_str(arguments).unwrap();
                serde_json::from_value(arguments[0].clone()).unwrap()
            })
            .unwrap_or_default()
    }

    #[test]
    fn url_filters_pick_the_navigations_that_listeners_see() {
        let mut listeners = WebNavigationListeners::default();
        listen(&mut listeners, 1, "null").unwrap();
        listen(&mut listeners, 2, r#"{"url":[{"schemes":["https"]}]}"#).unwrap();
        listen(
            &mut listeners,
            3,
            r#"{"url":[{"hostSuffix":".Example.com","pathPrefix":"/a"},{"ports":[[8000,8080]]}]}"#,
        )
        .unwrap();
        listen(
            &mut listeners,
            4,
            r#"{"url":[{"urlEquals":"https://example.com/"},{"queryContains":"b=1"}]}"#,
        )
        .unwrap();
        listen(&mut listeners, 5, r#"{"url":[{"urlMatches":".*"}]}"#).unwrap();
        listen(&mut listeners, 6, r#"{"url":[]}"#).unwrap();
        listen(&mut listeners, 7, r#"{"url":[{"hostContains":".example.com"}]}"#).unwrap();
        listen(
            &mut listeners,
            8,
            r#"{"url":[{"cidrBlocks":["10.0.0.0/8","fe80::/10"]}]}"#,
        )
        .unwrap();
        assert_eq!(ids_for(&listeners, "https://example.com/#top"), [1, 2, 4, 7]);
        assert_eq!(ids_for(&listeners, "http://www.example.com/a/b?b=1"), [1, 3, 4, 7]);
        assert_eq!(ids_for(&listeners, "http://notexample.com/"), [1]);
        assert_eq!(ids_for(&listeners, "http://localhost:8080/"), [1, 3]);
        assert_eq!(ids_for(&listeners, "http://10.1.2.3/"), [1, 8]);
        assert_eq!(ids_for(&listeners, "http://11.1.2.3/"), [1]);
        assert_eq!(ids_for(&listeners, "http://[fe80::1]/"), [1, 8]);
        assert_eq!(ids_for(&listeners, "about:blank"), [1]);

        listeners.handle((1, 1), "removeListener", &[json!(1)]).unwrap();
        assert_eq!(ids_for(&listeners, "about:blank"), Vec::<u64>::new());
        listeners.retain_documents(&[]);
        assert_eq!(ids_for(&listeners, "https://example.com/"), Vec::<u64>::new());
    }

    #[test]
    fn regular_expressions_are_sent_with_the_listeners_whose_other_conditions_match() {
        let mut listeners = WebNavigationListeners::default();
        listen(&mut listeners, 1, r#"{"url":[{"urlMatches":"a"}]}"#).unwrap();
        listen(
            &mut listeners,
            2,
            r#"{"url":[{"hostEquals":"other.com","urlMatches":"a"},{"originAndPathMatches":"b"}]}"#,
        )
        .unwrap();
        listen(
            &mut listeners,
            3,
            r#"{"url":[{"urlMatches":"a"},{"hostEquals":"example.com"}]}"#,
        )
        .unwrap();
        listen(
            &mut listeners,
            4,
            r#"{"url":[{"hostEquals":"other.com","urlMatches":"a"}]}"#,
        )
        .unwrap();
        let recipients = listeners.recipients("onCommitted", &navigation("https://example.com/p?q#f"));
        let arguments: Value = serde_json::from_str(&recipients[0].1).unwrap();
        assert_eq!(arguments[0], json!([3]));
        assert_eq!(arguments[2], json!([[1, [0]], [2, [1]]]));
        assert_eq!(
            arguments[3],
            json!(["https://example.com/p?q", "https://example.com/p"])
        );

        // NB: A URL without an origin and a path has nothing for originAndPathMatches to match.
        let recipients = listeners.recipients("onCommitted", &navigation("about:blank"));
        let arguments: Value = serde_json::from_str(&recipients[0].1).unwrap();
        assert_eq!(arguments[2], json!([[1, [0]], [3, [0]]]));

        let too_long = format!(
            r#"{{"url":[{{"urlMatches":"{}"}}]}}"#,
            "a".repeat(MAX_PATTERN_LENGTH + 1)
        );
        assert!(listen(&mut listeners, 5, &too_long).is_err());
    }

    #[test]
    fn events_do_not_grow_with_the_regular_expressions_of_url_filters() {
        let event_length = |pattern_length: usize| {
            let mut listeners = WebNavigationListeners::default();
            let filter = format!(r#"{{"url":[{{"urlMatches":"{}"}}]}}"#, "a".repeat(pattern_length));
            listen(&mut listeners, 1, &filter).unwrap();
            // NB: The time stamp of each event is another number, with its own number of digits.
            let mut arguments: Value =
                serde_json::from_str(&listeners.recipients("onCommitted", &navigation("https://example.com/"))[0].1)
                    .unwrap();
            arguments[1].as_object_mut().unwrap().remove("timeStamp");
            arguments.to_string().len()
        };
        assert_eq!(event_length(1), event_length(MAX_PATTERN_LENGTH));
    }

    #[test]
    fn a_page_has_a_bounded_number_of_regular_expressions() {
        let mut listeners = WebNavigationListeners::default();
        let filter = |count: usize, pattern_length: usize| {
            let entry = format!(r#"{{"urlMatches":"{}"}}"#, "a".repeat(pattern_length));
            format!(r#"{{"url":[{}]}}"#, vec![entry; count].join(","))
        };
        listen(
            &mut listeners,
            1,
            &filter(MAX_URL_FILTERS_WITH_PATTERNS_PER_DOCUMENT, 1),
        )
        .unwrap();
        assert!(listen(&mut listeners, 2, &filter(1, 1)).is_err());
        // NB: A listener that is added again replaces what it had.
        listen(&mut listeners, 1, &filter(1, 1)).unwrap();
        listen(&mut listeners, 2, &filter(1, 1)).unwrap();
        for id in [1, 2] {
            listeners.handle((1, 1), "removeListener", &[json!(id)]).unwrap();
        }
        let per_listener = MAX_PATTERN_BYTES_PER_DOCUMENT / MAX_PATTERN_LENGTH / 2;
        listen(&mut listeners, 2, &filter(per_listener, MAX_PATTERN_LENGTH)).unwrap();
        listen(&mut listeners, 3, &filter(per_listener, MAX_PATTERN_LENGTH)).unwrap();
        assert!(listen(&mut listeners, 4, &filter(1, MAX_PATTERN_LENGTH)).is_err());
    }

    #[test]
    fn only_an_on_committed_listener_that_sees_the_navigation_holds_the_parser_start() {
        let yes = || true;
        let mut listeners = WebNavigationListeners::default();
        assert!(!holds_parser_start(&listeners, "https://example.com/", yes));
        listeners
            .handle((1, 1), "addListener", &[json!("onCompleted"), json!(1), Value::Null])
            .unwrap();
        assert!(!holds_parser_start(&listeners, "https://example.com/", yes));
        listen(&mut listeners, 2, r#"{"url":[{"hostEquals":"example.com"}]}"#).unwrap();
        assert!(holds_parser_start(&listeners, "https://example.com/", yes));
        assert!(!holds_parser_start(&listeners, "https://example.org/", yes));
        assert!(!holds_parser_start(&listeners, "not a URL", yes));
        // NB: An extension that may not inject into the document keeps no page waiting.
        assert!(!holds_parser_start(&listeners, "https://example.com/", || false));
        listeners.retain_documents(&[(1, 2)]);
        assert!(!holds_parser_start(&listeners, "https://example.com/", yes));
    }

    #[test]
    fn a_filter_without_url_filters_lets_the_listener_see_every_navigation() {
        let mut listeners = WebNavigationListeners::default();
        listen(&mut listeners, 1, "{}").unwrap();
        assert_eq!(ids_for(&listeners, "https://example.com/"), [1]);
        assert_eq!(ids_for(&listeners, "about:blank"), [1]);
    }

    #[test]
    fn listeners_that_are_not_valid_are_refused() {
        let mut listeners = WebNavigationListeners::default();
        for filter in [
            "1",
            r#"{"url":{}}"#,
            r#"{"url":[1]}"#,
            r#"{"url":[{"hostIs":"a"}]}"#,
            r#"{"url":[{"hostEquals":1}]}"#,
            r#"{"url":[{"ports":[70000]}]}"#,
            r#"{"url":[{"schemes":[1]}]}"#,
            r#"{"url":[{"cidrBlocks":["10.0.0.0"]}]}"#,
            r#"{"url":[{"cidrBlocks":["10.0.0.0/33"]}]}"#,
            r#"{"url":[{"cidrBlocks":[1]}]}"#,
        ] {
            assert!(listen(&mut listeners, 1, filter).is_err(), "{filter}");
        }
        assert!(
            listeners
                .handle((1, 1), "addListener", &[json!("onNothing"), json!(1), Value::Null])
                .is_err()
        );
    }

    #[test]
    fn the_details_of_an_event_describe_the_navigation() {
        let mut listeners = WebNavigationListeners::default();
        listeners
            .handle(
                (1, 1),
                "addListener",
                &[json!("onErrorOccurred"), json!(7), Value::Null],
            )
            .unwrap();
        let navigation = NavigationInfo {
            tab_id: 3,
            frame_id: 5,
            parent_frame_id: 0,
            url: "https://example.com/",
            document_id: None,
            parent_document_id: None,
            transition: Some(("link", &["forward_back"])),
            error: Some("net::ERR_ABORTED"),
            source: None,
        };
        let recipients = listeners.recipients("onErrorOccurred", &navigation);
        assert_eq!(recipients.len(), 1);
        let arguments: Value = serde_json::from_str(&recipients[0].1).unwrap();
        let mut details = arguments[1].clone();
        assert!(details["timeStamp"].as_f64().unwrap() > 0.0);
        details.as_object_mut().unwrap().remove("timeStamp");
        assert_eq!(arguments[0], json!([7]));
        assert_eq!(
            details,
            json!({
                "tabId": 3,
                "url": "https://example.com/",
                "frameId": 5,
                "frameType": "sub_frame",
                "documentLifecycle": "active",
                "parentFrameId": 0,
                "transitionType": "link",
                "transitionQualifiers": ["forward_back"],
                "error": "net::ERR_ABORTED",
            })
        );
    }

    #[test]
    fn frames_are_found_by_tab_and_frame() {
        let frames = [
            Frame {
                tab_id: 1,
                frame_id: 0,
                parent_frame_id: -1,
                document_id: "top".to_owned(),
                parent_document_id: None,
                url: "https://example.com/".to_owned(),
                error_occurred: false,
            },
            Frame {
                tab_id: 1,
                frame_id: 4,
                parent_frame_id: 0,
                document_id: "child".to_owned(),
                parent_document_id: Some("top".to_owned()),
                url: "https://example.org/".to_owned(),
                error_occurred: true,
            },
        ];
        let request = |function: &str, details: &str| {
            handle_frames_request(function, &[serde_json::from_str(details).unwrap()], &frames)
        };
        assert_eq!(
            serde_json::from_str::<Value>(&request("getFrame", r#"{"tabId":1,"frameId":4}"#).unwrap()).unwrap(),
            json!({
                "errorOccurred": true,
                "tabId": 1,
                "frameId": 4,
                "parentFrameId": 0,
                "frameType": "sub_frame",
                "documentLifecycle": "active",
                "url": "https://example.org/",
                "documentId": "child",
                "parentDocumentId": "top",
            })
        );
        assert_eq!(request("getFrame", r#"{"tabId":1,"frameId":9}"#), Ok("null".to_owned()));
        assert_eq!(
            request("getAllFrames", r#"{"tabId":1}"#).map(|json| json.matches("frameId").count()),
            Ok(2)
        );
        assert_eq!(
            request("getAllFrames", r#"{"tabId":2}"#),
            Err("Invalid tab ID: 2".to_owned())
        );
        assert!(request("getFrame", r#"{"tabId":1}"#).is_err());
        assert!(request("getFrame", "1").is_err());
    }
}
