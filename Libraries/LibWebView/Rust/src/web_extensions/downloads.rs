/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the downloads API. The Hub's file downloader fetches and writes the files; this reads the details
//! of a call, decides what a file in the downloads directory may be named, and keeps the downloads that the extension
//! started, which are the only ones it sees.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads

use std::cmp::Ordering;
use std::collections::BTreeMap;

use liburl_rust::url::percent_decode_bytes;
use serde_json::{Map, Value, json};

use super::api::time_of;
use super::tabs::{details, optional_bool, optional_string, optional_strings};
use super::{cookies, parse_url};

/// The most downloads of one extension that run at once. A call that would start one more rejects.
pub const MAX_ACTIVE_DOWNLOADS: usize = 16;

/// The most downloads that the Hub keeps for one extension. The oldest that ended go first.
pub const MAX_KEPT_DOWNLOADS: usize = 1000;

/// The bytes of text that the downloads which the Hub keeps for one extension may hold, and that search() answers
/// with. The oldest that ended go first.
const MAX_KEPT_BYTES: usize = 1024 * 1024;

/// The longest URL that download() takes, in bytes.
pub const MAX_URL_LENGTH: usize = 8 * 1024 * 1024;

/// The longest part of a data: URL that the Hub keeps of a download.
const MAX_KEPT_DATA_URL_LENGTH: usize = 1024;

/// The longest name of a file, in bytes, as file systems take them.
const MAX_FILE_NAME_LENGTH: usize = 255;

/// The longest text that search() matches a URL or a file name with, in bytes.
const MAX_QUERY_TEXT_LENGTH: usize = 8 * 1024;

/// The most terms of a query, as each term is matched against every file name and URL.
const MAX_QUERY_TERMS: usize = 64;

/// What download() asks the Hub to do.
#[derive(Debug, PartialEq)]
pub struct DownloadRequest {
    pub url: String,
    /// The relative path in the downloads directory, derived from the URL if omitted.
    pub filename: String,
    /// Whether the user picks where the file goes.
    pub save_as: bool,
    /// Whether to save the body even for an HTTP error.
    pub allow_http_errors: bool,
    /// Whether the download is one of the private session.
    pub incognito: bool,
}

/// The state of a download, as the API names it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    InProgress,
    Interrupted,
    Complete,
}

impl State {
    // The size of the saved file is unknown until it is complete, even if the transfer size is known.
    fn file_size(self, bytes_received: u64) -> Option<u64> {
        (self == Self::Complete).then_some(bytes_received)
    }

    fn name(self) -> &'static str {
        match self {
            State::InProgress => "in_progress",
            State::Interrupted => "interrupted",
            State::Complete => "complete",
        }
    }
}

/// A download that the extension started, as the Hub last told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: u64,
    pub url: String,
    redirected_url: Option<String>,
    pub filename: String,
    pub state: State,
    pub mime_type: String,
    pub paused: bool,
    pub error: Option<String>,
    pub bytes_received: u64,
    pub total_bytes: Option<u64>,
    /// Milliseconds since the epoch, serialized to ISO 8601 at the API boundary.
    pub start_time: i64,
    pub end_time: Option<i64>,
    /// The ID of the private session that the download is one of, if it is private.
    pub private_session: Option<u64>,
}

/// What the Hub tells of a download now.
pub struct Progress<'a> {
    pub state: State,
    pub paused: bool,
    pub error: Option<&'a str>,
    pub filename: &'a str,
    pub mime_type: &'a str,
    pub redirected_url: Option<&'a str>,
    pub bytes_received: u64,
    pub total_bytes: Option<u64>,
}

/// The downloads that one extension started.
#[derive(Default)]
pub struct ExtensionDownloads {
    items: BTreeMap<u64, Item>,
    /// Whether a save dialog of the extension is open. It counts as a download in progress.
    save_as_pending: bool,
    /// Whether the extension runs in private windows, and so may start downloads of the private session.
    pub private_browsing_allowed: bool,
    pub has_cookies_permission: bool,
}

/// Why the name of a file that an extension gives is not one the Hub writes to, if it is not, else the name of the
/// file in the downloads directory. The rules are those of other browsers, and stricter where a name could mean
/// something else on another system or hide what it is.
pub fn file_name(filename: &str) -> Result<String, String> {
    if filename.is_empty() {
        return Err("filename must not be empty".to_owned());
    }
    let bytes = filename.as_bytes();
    if bytes[0] == b'/' || bytes[0] == b'\\' || (bytes.len() > 1 && bytes[1] == b':') {
        return Err("filename must not be an absolute path".to_owned());
    }
    if filename.len() > MAX_FILE_NAME_LENGTH {
        return Err("filename is too long".to_owned());
    }
    if filename.split(['/', '\\']).any(|component| component == "..") {
        return Err("filename must not contain back-references (..)".to_owned());
    }
    // NB: Other browsers take '%' as '_', as it is common in names that extensions give.
    let filename = filename.replace('%', "_");
    if !filename.split('/').all(is_valid_component) {
        return Err("filename must not contain illegal characters".to_owned());
    }
    Ok(filename)
}

fn is_valid_component(component: &str) -> bool {
    let Some(first) = component.chars().next() else {
        return false;
    };
    let last = component.chars().next_back().unwrap_or(first);
    // NB: A leading dot hides the file, and a trailing dot or space is dropped by some file systems.
    if first == '.' || first.is_whitespace() || last == '.' || last.is_whitespace() {
        return false;
    }
    if component.chars().any(is_illegal_character) {
        return false;
    }
    !is_reserved_device_name(component)
}

fn is_illegal_character(character: char) -> bool {
    // NB: Format characters, such as those that change the direction of text, can hide the real extension of a name.
    matches!(character, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        || character.is_control()
        || matches!(
            character,
            '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{FEFF}' | '\u{2028}' | '\u{2029}'
        )
        || ('\u{200B}'..='\u{200F}').contains(&character)
        || ('\u{202A}'..='\u{202E}').contains(&character)
        || ('\u{2060}'..='\u{206F}').contains(&character)
        || ('\u{FFF9}'..='\u{FFFB}').contains(&character)
}

/// Whether the name is one that Windows takes as a device, with any extension, which no system gets from an extension.
fn is_reserved_device_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            // NB: Windows takes the superscript digits as devices too.
            let Some(number) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) else {
                return false;
            };
            let mut characters = number.chars();
            matches!(
                (characters.next(), characters.next()),
                (Some('1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
            )
        }
    }
}

/// Without a name from the extension, use the last segment of the URL. Unlike an explicit
/// filename we can clean up this suggestion. In particular, a percent-encoded slash is part of
/// the name and must not introduce a directory.
fn filename_from_url(url: &liburl_rust::Url) -> String {
    if url.has_opaque_path() {
        return "download".to_owned();
    }
    let segment = url.path_segments().last().unwrap_or_default();
    let bytes = percent_decode_bytes(segment.as_bytes());
    let decoded = String::from_utf8_lossy(&bytes);
    let name = decoded.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        return "download".to_owned();
    }
    let mut name = name.replace(|c| matches!(c, '/' | '%') || is_illegal_character(c), "_");
    if is_reserved_device_name(&name) {
        name.insert(0, '_');
    }
    name
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/download
fn download_request(options: &Map<String, Value>, downloads: &ExtensionDownloads) -> Result<DownloadRequest, String> {
    let url = optional_string(options, "url")?.ok_or("The url is missing")?;
    if url.len() > MAX_URL_LENGTH {
        return Err("The URL is too long".to_owned());
    }
    let parsed = parse_url(url).ok_or_else(|| format!("Invalid URL: {url}"))?;
    // NB: Of the URLs that a page may save, an extension downloads those that need no page to load them, and blob URLs
    //     of its own, which the Hub checks.
    if !matches!(parsed.scheme(), "http" | "https" | "data" | "blob") {
        return Err(format!("Access denied for URL {url}"));
    }
    let filename = match options.get("filename") {
        None | Some(Value::Null) => filename_from_url(&parsed),
        Some(Value::String(filename)) => file_name(filename)?,
        Some(_) => return Err("The filename is not a string".to_owned()),
    };
    match optional_string(options, "conflictAction")? {
        None | Some("uniquify") => {}
        Some("prompt") => return Err("conflictAction prompt not yet implemented".to_owned()),
        Some("overwrite") => return Err("conflictAction overwrite is not supported".to_owned()),
        Some(other) => return Err(format!("Invalid enumeration value \"{other}\" for conflictAction")),
    }
    let incognito = optional_bool(options, "incognito")?.unwrap_or(false);
    if incognito && !downloads.private_browsing_allowed {
        return Err("private browsing access not allowed".to_owned());
    }
    if let Some(store) = optional_string(options, "cookieStoreId")? {
        cookies::check_store(store, incognito, downloads.has_cookies_permission)?;
    }
    match optional_string(options, "method")? {
        None | Some("GET") => {}
        Some(_) => return Err("method is not supported".to_owned()),
    }
    if let Some(headers) = options.get("headers").filter(|value| !value.is_null()) {
        let headers = headers.as_array().ok_or("headers is not an array")?;
        if !headers.is_empty() {
            return Err("Custom download headers are not supported".to_owned());
        }
    }
    if optional_string(options, "body")?.is_some_and(|body| !body.is_empty()) {
        return Err("A download request body is not supported".to_owned());
    }
    let allow_http_errors = optional_bool(options, "allowHttpErrors")?.unwrap_or(false);
    if downloads.active_count() >= MAX_ACTIVE_DOWNLOADS {
        return Err("Too many downloads are in progress".to_owned());
    }
    let save_as = optional_bool(options, "saveAs")?.unwrap_or(false);
    if save_as && downloads.save_as_pending {
        return Err("A save dialog is already open".to_owned());
    }
    Ok(DownloadRequest {
        url: url.to_owned(),
        filename,
        save_as,
        allow_http_errors,
        incognito,
    })
}

/// What the Hub does for a call of the downloads API.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The call resolves with the value.
    Result(Value),
    /// The Hub starts the download, and the call resolves with its ID.
    Start(DownloadRequest),
    Pause(u64),
    Resume(u64),
    /// The Hub cancels the download, and the call resolves.
    Cancel(u64),
    /// The Hub forgets the downloads, and the call resolves with their IDs.
    Erase(Vec<u64>),
}

/// The ID that the call names.
fn id_argument(arguments: &[Value]) -> Result<u64, String> {
    match arguments {
        [id] => id.as_u64().ok_or_else(|| "The download ID is not a number".to_owned()),
        _ => Err("Wrong number of arguments".to_owned()),
    }
}

/// A matching download and whether its file exists.
type Found<'a> = (&'a Item, bool);

struct SortKey {
    compare: fn(Found<'_>, Found<'_>) -> Ordering,
    reverse: bool,
}

fn sort_keys(details: &Map<String, Value>) -> Result<Vec<SortKey>, String> {
    let mut keys = Vec::new();
    let mut seen = Vec::new();
    for field in optional_strings(details, "orderBy")?.unwrap_or_default() {
        let name = field.strip_prefix('-').unwrap_or(field);
        // Only the first occurrence of each field can affect the order.
        if seen.contains(&name) {
            continue;
        }
        seen.push(name);
        let compare: fn(Found<'_>, Found<'_>) -> Ordering = match name {
            "mime" => |a, b| a.0.mime_type.cmp(&b.0.mime_type),
            "id" => |a, b| a.0.id.cmp(&b.0.id),
            "url" => |a, b| a.0.url.cmp(&b.0.url),
            "finalUrl" => |a, b| a.0.final_url().cmp(b.0.final_url()),
            "filename" => |a, b| a.0.filename.encode_utf16().cmp(b.0.filename.encode_utf16()),
            "incognito" => |a, b| a.0.private_session.is_some().cmp(&b.0.private_session.is_some()),
            "cookieStoreId" => |a, b| a.0.cookie_store_id().cmp(b.0.cookie_store_id()),
            "startTime" => |a, b| a.0.start_time.cmp(&b.0.start_time),
            "endTime" => |a, b| a.0.end_time.cmp(&b.0.end_time),
            "state" => |a, b| a.0.state.name().cmp(b.0.state.name()),
            "error" => |a, b| a.0.error.cmp(&b.0.error),
            "bytesReceived" => |a, b| a.0.bytes_received.cmp(&b.0.bytes_received),
            "totalBytes" => |a, b| a.0.total_bytes.cmp(&b.0.total_bytes),
            "fileSize" => |a, b| a.0.file_size().cmp(&b.0.file_size()),
            "paused" | "canResume" => |a, b| a.0.paused.cmp(&b.0.paused),
            "exists" => |a, b| a.1.cmp(&b.1),
            // These fields have the same value for every download this extension sees.
            "referrer" | "danger" | "estimatedEndTime" | "byExtensionId" | "byExtensionName" => continue,
            _ => return Err(format!("Invalid orderBy field {name}")),
        };
        keys.push(SortKey {
            compare,
            reverse: field.starts_with('-'),
        });
    }
    Ok(keys)
}

/// What a query of search() and erase() matches.
struct Query<'a> {
    terms: Vec<String>,
    order_by: Vec<SortKey>,
    id: Option<i64>,
    url: Option<&'a str>,
    final_url: Option<&'a str>,
    filename: Option<&'a str>,
    mime_type: Option<&'a str>,
    error: Option<&'a str>,
    danger: Option<&'a str>,
    cookie_store_id: Option<&'a str>,
    state: Option<State>,
    start_time: Option<&'a str>,
    end_time: Option<&'a str>,
    started_before: Option<i64>,
    started_after: Option<i64>,
    ended_before: Option<i64>,
    ended_after: Option<i64>,
    paused: Option<bool>,
    bytes_received: Option<f64>,
    file_size: Option<f64>,
    total_bytes: Option<f64>,
    total_bytes_greater: Option<f64>,
    total_bytes_less: Option<f64>,
    exists: Option<bool>,
    limit: Option<usize>,
}

fn query_of(details: &Map<String, Value>) -> Result<Query<'_>, String> {
    for (key, value) in details {
        let supported = match key.as_str() {
            "startTime" | "endTime" | "startedBefore" | "startedAfter" | "endedBefore" | "endedAfter" => true,
            "bytesReceived" | "fileSize" | "totalBytes" | "totalBytesGreater" | "totalBytesLess" => true,
            "id" | "url" | "finalUrl" | "filename" | "mime" | "error" | "danger" | "cookieStoreId" | "state"
            | "paused" | "exists" | "limit" | "query" | "orderBy" => true,
            _ => value.is_null(),
        };
        if !supported {
            return Err(format!("{key} is not supported"));
        }
    }
    let text = |key| -> Result<Option<&str>, String> {
        let text = optional_string(details, key)?;
        if text.is_some_and(|text| text.len() > MAX_QUERY_TEXT_LENGTH) {
            return Err(format!("The {key} is too long"));
        }
        Ok(text)
    };
    let integer = |key| match details.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("The {key} is not an integer")),
    };
    let size = |key| match details.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("The {key} is not a number")),
    };
    let terms = optional_strings(details, "query")?.unwrap_or_default();
    if terms.len() > MAX_QUERY_TERMS || terms.iter().map(|term| term.len()).sum::<usize>() > MAX_QUERY_TEXT_LENGTH {
        return Err("The query is too long".to_owned());
    }
    Ok(Query {
        terms: terms.into_iter().map(str::to_lowercase).collect(),
        order_by: sort_keys(details)?,
        id: integer("id")?,
        url: text("url")?,
        final_url: text("finalUrl")?,
        filename: text("filename")?,
        mime_type: text("mime")?,
        error: text("error")?,
        danger: text("danger")?,
        cookie_store_id: text("cookieStoreId")?,
        state: text("state")?
            .map(|name| {
                [State::InProgress, State::Interrupted, State::Complete]
                    .into_iter()
                    .find(|state| state.name() == name)
                    .ok_or_else(|| format!("Invalid enumeration value \"{name}\" for state"))
            })
            .transpose()?,
        bytes_received: size("bytesReceived")?,
        file_size: size("fileSize")?,
        total_bytes: size("totalBytes")?,
        total_bytes_greater: size("totalBytesGreater")?,
        total_bytes_less: size("totalBytesLess")?,
        start_time: text("startTime")?,
        end_time: text("endTime")?,
        started_before: time_of(details.get("startedBefore"), "startedBefore")?,
        started_after: time_of(details.get("startedAfter"), "startedAfter")?,
        ended_before: time_of(details.get("endedBefore"), "endedBefore")?,
        ended_after: time_of(details.get("endedAfter"), "endedAfter")?,
        paused: optional_bool(details, "paused")?,
        exists: optional_bool(details, "exists")?,
        // A limit of zero asks for all matching downloads.
        limit: integer("limit")?
            .filter(|&limit| limit != 0)
            .map(|limit| usize::try_from(limit).map_err(|_| "The limit is not a non-negative integer"))
            .transpose()?,
    })
}

impl Query<'_> {
    fn matches_time(&self, item: &Item) -> bool {
        // Firefox includes the start-time bounds. For the end-time filters, which Firefox does not
        // implement, follow Chromium and exclude the bounds and downloads that have yet to end.
        self.started_before.is_none_or(|before| item.start_time <= before)
            && self.started_after.is_none_or(|after| item.start_time >= after)
            && self
                .ended_before
                .is_none_or(|before| item.end_time.is_some_and(|end| end < before))
            && self
                .ended_after
                .is_none_or(|after| item.end_time.is_some_and(|end| end > after))
            && self.start_time.is_none_or(|time| iso_time(item.start_time) == time)
            && self
                .end_time
                .is_none_or(|time| item.end_time.is_some_and(|end| iso_time(end) == time))
    }

    fn matches_size(&self, item: &Item) -> bool {
        // Unknown sizes are -1 for exact matches, but never satisfy either bound.
        let size = |bytes: Option<u64>| bytes.map_or(-1.0, |bytes| bytes as f64);
        self.bytes_received
            .is_none_or(|bytes| bytes == item.bytes_received as f64)
            && self.file_size.is_none_or(|bytes| bytes == size(item.file_size()))
            && self.total_bytes.is_none_or(|bytes| bytes == size(item.total_bytes))
            && self
                .total_bytes_greater
                .is_none_or(|min| item.total_bytes.is_some_and(|bytes| bytes as f64 > min))
            && self
                .total_bytes_less
                .is_none_or(|max| item.total_bytes.is_some_and(|bytes| (bytes as f64) < max))
    }
}

impl ExtensionDownloads {
    pub fn active_count(&self) -> usize {
        self.items
            .values()
            .filter(|item| item.state == State::InProgress)
            .count()
            + usize::from(self.save_as_pending)
    }

    /// The save dialog of the extension closed. Whether the download that the user chose a file for may start, as
    /// others may have started while the dialog was open.
    pub fn save_as_ended(&mut self) -> bool {
        self.save_as_pending = false;
        self.active_count() < MAX_ACTIVE_DOWNLOADS
    }

    /// Runs the function with the arguments. `exists` says whether the file of a download that completed is still where
    /// it went.
    pub fn handle(
        &mut self,
        function: &str,
        arguments: &[Value],
        exists: &dyn Fn(&Item) -> bool,
    ) -> Result<Outcome, String> {
        match function {
            "download" => {
                let request = download_request(details(arguments)?, self)?;
                // NB: Only a call with saveAs opens a dialog, and only the end of that dialog clears this.
                if request.save_as {
                    self.save_as_pending = true;
                }
                Ok(Outcome::Start(request))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/search
            "search" => {
                let found = self.find(&query_of(details(arguments)?)?, exists, Include::All);
                Ok(Outcome::Result(Value::Array(
                    found.into_iter().map(|(item, exists)| item.to_json(exists)).collect(),
                )))
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/cancel
            "pause" | "resume" | "cancel" => {
                let id = id_argument(arguments)?;
                let item = self.items.get(&id).ok_or_else(|| format!("Invalid download id {id}"))?;
                match function {
                    "pause" if item.state != State::InProgress => Err(format!(
                        "Download {id} cannot be paused since it is in state {}",
                        item.state.name()
                    )),
                    "pause" if item.paused => Ok(Outcome::Result(Value::Null)),
                    "pause" => Ok(Outcome::Pause(id)),
                    "resume" if item.paused => Ok(Outcome::Resume(id)),
                    "resume" => Err(format!("Download {id} cannot be resumed")),
                    _ if item.state == State::InProgress => Ok(Outcome::Cancel(id)),
                    _ => Ok(Outcome::Result(Value::Null)),
                }
            }
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/erase
            // NB: A download in progress is left alone, so that it stays counted and the extension can still cancel it.
            "erase" => {
                // For regular expressions the renderer returns the IDs it matched in search results.
                // Some of these downloads may have been forgotten in the meantime.
                if let [Value::Array(selected)] = arguments {
                    let mut ids = Vec::new();
                    for value in selected {
                        let id = value.as_u64().ok_or("The download ID is not a number")?;
                        if self.items.get(&id).is_some_and(|item| item.state != State::InProgress) {
                            ids.push(id);
                        }
                    }
                    return Ok(Outcome::Erase(ids));
                }
                let found = self.find(&query_of(details(arguments)?)?, exists, Include::Ended);
                Ok(Outcome::Erase(found.into_iter().map(|(item, _)| item.id).collect()))
            }
            _ => Err(format!("downloads.{function}() is not supported")),
        }
    }

    /// The downloads that the query matches, up to its limit, and as many as MAX_KEPT_BYTES of text hold.
    fn find(&self, query: &Query, exists: &dyn Fn(&Item) -> bool, include: Include) -> Vec<Found<'_>> {
        let mut found = Vec::new();
        let limit = query.limit.unwrap_or(usize::MAX);
        for item in self.items.values() {
            if query.order_by.is_empty() && found.len() >= limit {
                break;
            }
            if (include == Include::Ended && item.state == State::InProgress)
                || query.id.is_some_and(|id| u64::try_from(id) != Ok(item.id))
                || query.url.is_some_and(|url| url != item.url)
                || query.final_url.is_some_and(|url| url != item.final_url())
                || query.cookie_store_id.is_some_and(|id| id != item.cookie_store_id())
                || query.filename.is_some_and(|filename| filename != item.filename)
                || query.mime_type.is_some_and(|mime| mime != item.mime_type)
                || query.error.is_some_and(|error| item.error.as_deref() != Some(error))
                || query.danger.is_some_and(|danger| danger != Item::DANGER)
                || query.state.is_some_and(|state| state != item.state)
                || query.paused.is_some_and(|paused| paused != item.paused)
                || !query.matches_size(item)
                || !query.matches_time(item)
            {
                continue;
            }
            if !query.terms.is_empty() {
                let url = item.url.to_lowercase();
                let redirected_url = item.redirected_url.as_deref().map(str::to_lowercase);
                let filename = item.filename.to_lowercase();
                let contains = |term: &str| {
                    url.contains(term)
                        || filename.contains(term)
                        || redirected_url.as_ref().is_some_and(|url| url.contains(term))
                };
                if !query.terms.iter().all(|term| match term.strip_prefix('-') {
                    Some(excluded) => !contains(excluded),
                    None => contains(term),
                }) {
                    continue;
                }
            }
            // NB: As in other browsers, `exists` tells of the download's own file, which is only in place once the
            //     download completed, whatever was at its destination before. The events tell of it the same way.
            let item_exists = item.state == State::Complete && exists(item);
            if query.exists.is_some_and(|wanted| wanted != item_exists) {
                continue;
            }
            found.push((item, item_exists));
        }
        // Keep the order downloads started in for ties. Both limits count matches in the requested order.
        if !query.order_by.is_empty() {
            found.sort_by(|&a, &b| {
                for key in &query.order_by {
                    let order = (key.compare)(a, b);
                    if !order.is_eq() {
                        return if key.reverse { order.reverse() } else { order };
                    }
                }
                Ordering::Equal
            });
            found.truncate(limit);
        }
        let mut bytes = 0;
        if let Some(end) = found.iter().position(|(item, _)| {
            bytes += item.text_length();
            bytes > MAX_KEPT_BYTES
        }) {
            found.truncate(end);
        }
        found
    }

    /// Keeps a download that started, and gives the JSON of its item for downloads.onCreated, and the IDs of the
    /// downloads it no longer keeps.
    #[allow(clippy::too_many_arguments)]
    pub fn created(
        &mut self,
        id: u64,
        url: &str,
        filename: &str,
        mime_type: &str,
        total_bytes: Option<u64>,
        private_session: Option<u64>,
        now_ms: f64,
    ) -> (Value, Vec<u64>) {
        // NB: Other browsers keep the whole URL. A data: URL can be megabytes, so the Hub keeps only its start.
        let url = if url.starts_with("data:") && url.len() > MAX_KEPT_DATA_URL_LENGTH {
            &url[..url.floor_char_boundary(MAX_KEPT_DATA_URL_LENGTH)]
        } else {
            url
        };
        let mut evicted = Vec::new();
        let mut kept_bytes: usize = self.items.values().map(Item::text_length).sum();
        while kept_bytes + url.len() + filename.len() + mime_type.len() > MAX_KEPT_BYTES {
            let Some(oldest_ended) = self
                .items
                .values()
                .find(|item| item.state != State::InProgress)
                .map(|item| item.id)
            else {
                break;
            };
            if let Some(item) = self.items.remove(&oldest_ended) {
                kept_bytes -= item.text_length();
            }
            evicted.push(oldest_ended);
        }
        while self.items.len() >= MAX_KEPT_DOWNLOADS {
            let oldest_ended = self
                .items
                .values()
                .find(|item| item.state != State::InProgress)
                .map(|item| item.id);
            let Some(oldest) = oldest_ended.or_else(|| self.items.keys().next().copied()) else {
                break;
            };
            self.items.remove(&oldest);
            evicted.push(oldest);
        }
        let item = Item {
            id,
            url: url.to_owned(),
            redirected_url: None,
            filename: filename.to_owned(),
            mime_type: mime_type.to_owned(),
            state: State::InProgress,
            paused: false,
            error: None,
            bytes_received: 0,
            total_bytes,
            start_time: now_ms as i64,
            end_time: None,
            private_session,
        };
        let json = item.to_json(false);
        self.items.insert(id, item);
        (json, evicted)
    }

    /// Takes what the Hub tells of a download now, and gives the delta for downloads.onChanged, if anything that the
    /// event tells of changed.
    pub fn changed(&mut self, id: u64, progress: &Progress, now_ms: f64) -> Option<Value> {
        let Progress {
            state,
            redirected_url,
            mime_type,
            paused,
            error,
            filename,
            bytes_received,
            total_bytes,
        } = *progress;
        let item = self.items.get_mut(&id)?;
        let mut delta = Map::new();
        let mut change = |key: &str, previous: Value, current: Value| {
            if previous != current {
                delta.insert(key.to_owned(), json!({ "previous": previous, "current": current }));
            }
        };
        change("filename", json!(item.filename), json!(filename));
        if item.redirected_url.as_deref() != redirected_url {
            change(
                "finalUrl",
                json!(item.final_url()),
                json!(redirected_url.unwrap_or(&item.url)),
            );
            item.redirected_url = redirected_url.map(str::to_owned);
        }
        // HTTP downloads report the last whole response's type on every update, including an
        // empty type if a new response omitted it. Blob and data URLs get their type at creation.
        if item.mime_type != mime_type && (item.url.starts_with("https:") || item.url.starts_with("http:")) {
            change("mime", json!(item.mime_type), json!(mime_type));
            item.mime_type = mime_type.to_owned();
        }
        change("state", json!(item.state.name()), json!(state.name()));
        // The downloader can resume every paused download and no other download.
        change("paused", json!(item.paused), json!(paused));
        change("canResume", json!(item.paused), json!(paused));
        change("error", json!(item.error), json!(error));
        change("totalBytes", size_json(item.total_bytes), size_json(total_bytes));
        change(
            "fileSize",
            size_json(item.file_size()),
            size_json(state.file_size(bytes_received)),
        );
        let end_time = (state != State::InProgress).then(|| item.end_time.unwrap_or(now_ms as i64));
        if item.end_time != end_time {
            change(
                "endTime",
                json!(item.end_time.map(iso_time)),
                json!(end_time.map(iso_time)),
            );
        }
        if state == State::Complete && item.state != State::Complete {
            change("exists", json!(false), json!(true));
        }
        item.filename = filename.to_owned();
        item.state = state;
        item.paused = paused;
        item.error = error.map(str::to_owned);
        item.bytes_received = bytes_received;
        item.total_bytes = total_bytes;
        item.end_time = end_time;
        if delta.is_empty() {
            return None;
        }
        delta.insert("id".to_owned(), json!(id));
        Some(Value::Object(delta))
    }

    /// Forgets the download, and whether the extension had it.
    pub fn erase(&mut self, id: u64) -> bool {
        self.items.remove(&id).is_some()
    }

    pub fn item(&self, id: u64) -> Option<&Item> {
        self.items.get(&id)
    }

    /// Forgets the downloads of the private session with the ID, which ended, and gives their IDs.
    pub fn forget_private(&mut self, private_session: u64) -> Vec<u64> {
        let ids: Vec<u64> = self
            .items
            .values()
            .filter(|item| item.private_session == Some(private_session))
            .map(|item| item.id)
            .collect();
        for id in &ids {
            self.items.remove(id);
        }
        ids
    }
}

fn size_json(bytes: Option<u64>) -> Value {
    bytes.map_or(json!(-1), |total| json!(total))
}

/// Which downloads a query matches.
#[derive(Clone, Copy, PartialEq)]
enum Include {
    All,
    /// Only those that are not in progress.
    Ended,
}

impl Item {
    const DANGER: &'static str = "safe";

    fn file_size(&self) -> Option<u64> {
        self.state.file_size(self.bytes_received)
    }

    fn cookie_store_id(&self) -> &'static str {
        cookies::store_id(self.private_session.is_some())
    }

    fn final_url(&self) -> &str {
        self.redirected_url.as_deref().unwrap_or(&self.url)
    }

    /// The bytes of text that the Hub keeps for the download.
    fn text_length(&self) -> usize {
        self.url.len()
            + self.redirected_url.as_ref().map_or(0, String::len)
            + self.filename.len()
            + self.mime_type.len()
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/DownloadItem
    pub fn to_json(&self, exists: bool) -> Value {
        let mut object = json!({
            "id": self.id,
            "url": self.url,
            "finalUrl": self.redirected_url,
            "filename": self.filename,
            "incognito": self.private_session.is_some(),
            "cookieStoreId": self.cookie_store_id(),
            "danger": Self::DANGER,
            "mime": self.mime_type,
            "startTime": iso_time(self.start_time),
            "state": self.state.name(),
            "paused": self.paused,
            "canResume": self.paused,
            "bytesReceived": self.bytes_received,
            "totalBytes": size_json(self.total_bytes),
            "fileSize": size_json(self.file_size()),
            "exists": exists,
        });
        if let Some(end_time) = self.end_time {
            object["endTime"] = json!(iso_time(end_time));
        }
        if let Some(error) = &self.error {
            object["error"] = json!(error);
        }
        object
    }
}

/// The time, as milliseconds since the epoch, in the ISO 8601 form that the API gives, in UTC.
fn iso_time(ms: i64) -> String {
    let (days, ms_of_day) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // https://howardhinnant.github.io/date_algorithms.html#civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1000 % 60,
        ms_of_day % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        let accepted: &[(&str, &str)] = &[
            ("page.html", "page.html"),
            ("folder/page.html", "folder/page.html"),
            ("a/b/c.txt", "a/b/c.txt"),
            ("100%/x%.txt", "100_/x_.txt"),
            ("100%.txt", "100_.txt"),
            ("name with spaces.html", "name with spaces.html"),
            ("Ünïcode ページ.html", "Ünïcode ページ.html"),
            ("console.txt", "console.txt"),
            ("com10.txt", "com10.txt"),
            ("a.b.c", "a.b.c"),
        ];
        for (filename, expected) in accepted {
            assert_eq!(file_name(filename), Ok((*expected).to_owned()), "{filename}");
        }
        let rejected: &[(&str, &str)] = &[
            ("", "filename must not be empty"),
            ("/abs", "filename must not be an absolute path"),
            ("\\abs", "filename must not be an absolute path"),
            ("C:\\x", "filename must not be an absolute path"),
            ("c:x", "filename must not be an absolute path"),
            ("..", "filename must not contain back-references (..)"),
            ("../x", "filename must not contain back-references (..)"),
            ("a/../../b", "filename must not contain back-references (..)"),
            ("a\\..", "filename must not contain back-references (..)"),
            ("a\\b", "filename must not contain illegal characters"),
            ("a//b", "filename must not contain illegal characters"),
            ("a/", "filename must not contain illegal characters"),
            ("./a", "filename must not contain illegal characters"),
            (".hidden", "filename must not contain illegal characters"),
            ("trailing.", "filename must not contain illegal characters"),
            ("trailing ", "filename must not contain illegal characters"),
            (" leading", "filename must not contain illegal characters"),
            ("ab:c", "filename must not contain illegal characters"),
            ("a*b", "filename must not contain illegal characters"),
            ("a?b", "filename must not contain illegal characters"),
            ("a\"b", "filename must not contain illegal characters"),
            ("a<b>", "filename must not contain illegal characters"),
            ("a|b", "filename must not contain illegal characters"),
            ("a\u{0}b", "filename must not contain illegal characters"),
            ("a\nb", "filename must not contain illegal characters"),
            ("a\u{7f}b", "filename must not contain illegal characters"),
            ("a\u{85}b", "filename must not contain illegal characters"),
            ("evil\u{202e}lmth.exe", "filename must not contain illegal characters"),
            ("a\u{200b}b", "filename must not contain illegal characters"),
            ("con", "filename must not contain illegal characters"),
            ("CON.txt", "filename must not contain illegal characters"),
            ("nul.tar.gz", "filename must not contain illegal characters"),
            ("com1", "filename must not contain illegal characters"),
            ("LPT9.log", "filename must not contain illegal characters"),
            ("COM\u{00B9}.txt", "filename must not contain illegal characters"),
            ("lpt\u{00B3}", "filename must not contain illegal characters"),
        ];
        for (filename, error) in rejected {
            assert_eq!(file_name(filename), Err((*error).to_owned()), "{filename:?}");
        }
        assert!(file_name(&"a".repeat(MAX_FILE_NAME_LENGTH)).is_ok());
        assert!(file_name("com10.txt").is_ok());
        assert!(file_name("COM0.txt").is_ok());
        assert_eq!(
            file_name(&"a".repeat(MAX_FILE_NAME_LENGTH + 1)),
            Err("filename is too long".to_owned())
        );
    }

    fn progress(state: State, filename: &str, bytes_received: u64, total_bytes: Option<u64>) -> Progress<'_> {
        Progress {
            state,
            redirected_url: None,
            mime_type: "",
            paused: false,
            error: None,
            filename,
            bytes_received,
            total_bytes,
        }
    }

    fn start(options: Value) -> Result<Outcome, String> {
        ExtensionDownloads::default().handle("download", &[options], &|_| false)
    }

    #[test]
    fn a_replacement_response_can_clear_the_mime_type() {
        let mut downloads = ExtensionDownloads::default();
        downloads.created(1, "https://example.test/a", "/d/a", "", None, None, 0.0);
        let mut headers = progress(State::InProgress, "/d/a", 0, Some(10));
        headers.mime_type = "text/plain";
        downloads.changed(1, &headers, 0.0);
        // A restart from zero got a response without a Content-Type.
        headers.mime_type = "";
        let delta = downloads.changed(1, &headers, 0.0).unwrap();
        assert_eq!(delta["mime"], json!({ "previous": "text/plain", "current": "" }));
        assert_eq!(downloads.item(1).unwrap().mime_type, "");

        // A local download has no HTTP response. It keeps the type supplied on creation.
        downloads.created(2, "data:text/plain,x", "/d/b", "text/plain", Some(1), None, 0.0);
        let finished = progress(State::Complete, "/d/b", 1, Some(1));
        let delta = downloads.changed(2, &finished, 0.0).unwrap();
        assert!(!delta.as_object().unwrap().contains_key("mime"));
        assert_eq!(downloads.item(2).unwrap().mime_type, "text/plain");
    }

    #[test]
    fn only_an_extension_that_runs_in_private_windows_downloads_privately() {
        let mut downloads = ExtensionDownloads {
            private_browsing_allowed: true,
            ..ExtensionDownloads::default()
        };
        assert!(matches!(
            downloads.handle("download", &[json!({ "url": "data:,x", "incognito": true })], &|_| {
                false
            }),
            Ok(Outcome::Start(DownloadRequest { incognito: true, .. }))
        ));
        let (item, _) = downloads.created(1, "data:,x", "/d/f", "", None, Some(7), 0.0);
        assert_eq!(item["incognito"], true);
        downloads.created(2, "data:,x", "/d/g", "", None, None, 0.0);
        downloads.created(3, "data:,x", "/d/h", "", None, Some(8), 0.0);
        // NB: Nothing of a private session stays once it ended, and the private session after it keeps its own.
        assert_eq!(downloads.forget_private(7), [1]);
        assert!(downloads.item(1).is_none() && downloads.item(2).is_some() && downloads.item(3).is_some());
        assert_eq!(downloads.forget_private(8), [3]);
    }

    #[test]
    fn download_options() {
        assert_eq!(
            start(json!({ "url": "blob:moz-extension://x/y", "filename": "b.html", "saveAs": true })),
            Ok(Outcome::Start(DownloadRequest {
                url: "blob:moz-extension://x/y".to_owned(),
                filename: "b.html".to_owned(),
                save_as: true,
                allow_http_errors: false,
                incognito: false,
            }))
        );
        assert!(matches!(
            start(json!({ "url": "data:,x", "conflictAction": "uniquify" })),
            Ok(Outcome::Start(_))
        ));
        assert!(matches!(
            start(json!({ "url": "https://a.test/f", "method": "GET" })),
            Ok(Outcome::Start(_))
        ));
        for (options, error) in [
            (
                json!({ "url": "file:///etc/passwd" }),
                "Access denied for URL file:///etc/passwd",
            ),
            (json!({ "url": "about:blank" }), "Access denied for URL about:blank"),
            (
                json!({ "url": "moz-extension://other/x" }),
                "Access denied for URL moz-extension://other/x",
            ),
            (json!({ "url": "not a url" }), "Invalid URL: not a url"),
            (
                json!({ "url": "data:,x", "conflictAction": "overwrite" }),
                "conflictAction overwrite is not supported",
            ),
            (
                json!({ "url": "data:,x", "conflictAction": "prompt" }),
                "conflictAction prompt not yet implemented",
            ),
            (
                json!({ "url": "data:,x", "incognito": true }),
                "private browsing access not allowed",
            ),
            (json!({ "url": "data:,x", "method": "POST" }), "method is not supported"),
            (
                json!({ "url": "data:,x", "headers": [{ "name": "X-Test", "value": "v" }] }),
                "Custom download headers are not supported",
            ),
            (
                json!({ "url": "data:,x", "filename": "../x" }),
                "filename must not contain back-references (..)",
            ),
            (
                json!({ "url": "data:,x", "filename": "a/.hidden/b" }),
                "filename must not contain illegal characters",
            ),
            (json!({ "filename": "x" }), "The url is missing"),
        ] {
            assert_eq!(start(options), Err(error.to_owned()));
        }
    }

    #[test]
    fn active_downloads_are_bounded() {
        let mut downloads = ExtensionDownloads::default();
        for id in 0..MAX_ACTIVE_DOWNLOADS as u64 {
            downloads.created(id, "data:,", "/d/f", "", None, None, 0.0);
        }
        let options = [json!({ "url": "data:,x" })];
        assert_eq!(
            downloads.handle("download", &options, &|_| false),
            Err("Too many downloads are in progress".to_owned())
        );
        downloads.changed(0, &progress(State::Complete, "/d/f", 1, Some(1)), 0.0);
        assert!(matches!(
            downloads.handle("download", &options, &|_| false),
            Ok(Outcome::Start(_))
        ));
    }

    #[test]
    fn one_save_dialog_at_a_time() {
        let mut downloads = ExtensionDownloads::default();
        let save_as = [json!({ "url": "data:,x", "saveAs": true })];
        assert!(matches!(
            downloads.handle("download", &save_as, &|_| false),
            Ok(Outcome::Start(DownloadRequest { save_as: true, .. }))
        ));
        assert_eq!(
            downloads.handle("download", &save_as, &|_| false),
            Err("A save dialog is already open".to_owned())
        );
        assert_eq!(downloads.active_count(), 1);
        // NB: A download without a dialog leaves the open dialog counted.
        assert!(matches!(
            downloads.handle("download", &[json!({ "url": "data:,x" })], &|_| false),
            Ok(Outcome::Start(_))
        ));
        assert_eq!(
            downloads.handle("download", &save_as, &|_| false),
            Err("A save dialog is already open".to_owned())
        );
        assert!(downloads.save_as_ended());
        assert_eq!(downloads.active_count(), 0);

        // NB: The open dialog counts, and the limit holds again once it closes.
        assert!(matches!(
            downloads.handle("download", &save_as, &|_| false),
            Ok(Outcome::Start(_))
        ));
        for id in 0..MAX_ACTIVE_DOWNLOADS as u64 - 1 {
            downloads.created(id, "data:,", "/d/f", "", None, None, 0.0);
        }
        assert_eq!(
            downloads.handle("download", &[json!({ "url": "data:,x" })], &|_| false),
            Err("Too many downloads are in progress".to_owned())
        );
        downloads.created(99, "data:,", "/d/f", "", None, None, 0.0);
        assert!(!downloads.save_as_ended());
    }

    #[test]
    fn kept_downloads_are_bounded() {
        let mut downloads = ExtensionDownloads::default();
        for id in 0..(MAX_KEPT_DOWNLOADS as u64 + 5) {
            downloads.created(id, "data:,", "/d/f", "", None, None, 0.0);
        }
        assert_eq!(downloads.items.len(), MAX_KEPT_DOWNLOADS);
        assert!(downloads.item(0).is_none());
        for id in 0..(MAX_KEPT_DOWNLOADS as u64) {
            downloads.changed(id + 5, &progress(State::Complete, "/d/f", 1, Some(1)), 0.0);
        }
        let (_, evicted) = downloads.created(2000, "data:,", "/d/f", "", None, None, 0.0);
        assert_eq!(evicted, [5]);
    }

    #[test]
    fn exists_is_of_the_downloads_own_file() {
        // NB: The destination that the user chose in the save dialog holds a file already.
        let mut downloads = ExtensionDownloads::default();
        let exists_of =
            |downloads: &mut ExtensionDownloads| match downloads.handle("search", &[json!({ "id": 1 })], &|_| true) {
                Ok(Outcome::Result(Value::Array(items))) => items[0]["exists"].clone(),
                other => panic!("{other:?}"),
            };
        let (created, _) = downloads.created(1, "data:,x", "/d/existing.txt", "", None, None, 0.0);
        assert_eq!(created["exists"], false);
        assert_eq!(exists_of(&mut downloads), false);
        downloads.changed(1, &progress(State::Interrupted, "/d/existing.txt", 0, None), 0.0);
        assert_eq!(exists_of(&mut downloads), false);

        // NB: The destination is free, and the file is in place once the download completed.
        let mut downloads = ExtensionDownloads::default();
        downloads.created(1, "data:,x", "/d/free.txt", "", None, None, 0.0);
        assert_eq!(exists_of(&mut downloads), false);
        let delta = downloads
            .changed(1, &progress(State::Complete, "/d/free.txt", 1, Some(1)), 0.0)
            .unwrap();
        assert_eq!(delta["exists"], json!({ "previous": false, "current": true }));
        assert_eq!(exists_of(&mut downloads), true);
        assert_eq!(
            downloads.changed(1, &progress(State::Complete, "/d/free.txt", 1, Some(1)), 0.0),
            None
        );
    }

    #[test]
    fn kept_text_is_bounded() {
        let mut downloads = ExtensionDownloads::default();
        let long_data_url = format!("data:,{}", "x".repeat(MAX_KEPT_DATA_URL_LENGTH * 4));
        let (json, _) = downloads.created(1, &long_data_url, "/d/f", "", None, None, 0.0);
        assert_eq!(json["url"].as_str().unwrap().len(), MAX_KEPT_DATA_URL_LENGTH);
        let long_url = format!("https://a.example/{}", "x".repeat(MAX_KEPT_BYTES / 4));
        downloads.created(2, &long_url, "/d/f", "", None, None, 0.0);
        downloads.changed(2, &progress(State::Complete, "/d/f", 1, Some(1)), 0.0);
        downloads.created(3, &long_url, "/d/f", "", None, None, 0.0);
        downloads.changed(3, &progress(State::Complete, "/d/f", 1, Some(1)), 0.0);
        downloads.created(4, &long_url, "/d/f", "", None, None, 0.0);
        // NB: Past the budget, the oldest download that ended goes, and the one in progress stays.
        let (_, evicted) = downloads.created(5, &long_url, "/d/f", "", None, None, 0.0);
        assert_eq!(evicted, [2]);
        assert!(downloads.item(1).is_some());
        let Ok(Outcome::Result(Value::Array(found))) = downloads.handle("search", &[json!({})], &|_| false) else {
            panic!("search failed");
        };
        assert_eq!(found.len(), 4);
        assert!(
            found
                .iter()
                .map(|item| item["url"].as_str().unwrap().len())
                .sum::<usize>()
                <= MAX_KEPT_BYTES
        );
        assert_eq!(
            start(json!({ "url": format!("data:,{}", "x".repeat(MAX_URL_LENGTH)) })),
            Err("The URL is too long".to_owned())
        );
    }

    #[test]
    fn erase_limit_counts_ended_downloads() {
        let mut downloads = ExtensionDownloads::default();
        downloads.created(1, "data:,", "/d/f", "", None, None, 0.0);
        downloads.created(2, "data:,", "/d/f", "", None, None, 0.0);
        downloads.changed(2, &progress(State::Complete, "/d/f", 1, Some(1)), 0.0);
        assert_eq!(
            downloads.handle("erase", &[json!({ "limit": 1 })], &|_| false),
            Ok(Outcome::Erase(vec![2]))
        );
    }

    #[test]
    fn events_and_search() {
        let mut downloads = ExtensionDownloads::default();
        let (created, _) = downloads.created(7, "data:,x", "/d/a.txt", "", None, None, 86_400_000.0 + 1.0);
        assert_eq!(created["state"], "in_progress");
        assert_eq!(created["startTime"], "1970-01-02T00:00:00.001Z");
        assert_eq!(created["totalBytes"], -1);
        assert_eq!(
            downloads.changed(7, &progress(State::InProgress, "/d/a.txt", 0, None), 0.0),
            None
        );
        let delta = downloads
            .changed(7, &progress(State::Complete, "/d/a (1).txt", 1, Some(1)), 0.0)
            .unwrap();
        assert_eq!(delta["id"], 7);
        assert_eq!(
            delta["state"],
            json!({ "previous": "in_progress", "current": "complete" })
        );
        assert_eq!(
            delta["filename"],
            json!({ "previous": "/d/a.txt", "current": "/d/a (1).txt" })
        );
        assert_eq!(delta["exists"], json!({ "previous": false, "current": true }));
        assert_eq!(downloads.changed(8, &progress(State::Complete, "", 0, None), 0.0), None);

        let mut search = |query: Value| match downloads.handle("search", &[query], &|item| item.id == 7) {
            Ok(Outcome::Result(Value::Array(items))) => items.iter().map(|item| item["id"].clone()).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(search(json!({ "id": 7 })), [json!(7)]);
        assert_eq!(search(json!({ "id": 8 })), Vec::<Value>::new());
        assert_eq!(search(json!({ "state": "complete", "exists": true })), [json!(7)]);
        assert_eq!(search(json!({ "exists": false })), Vec::<Value>::new());
        assert_eq!(search(json!({ "filename": "/d/a (1).txt", "orderBy": [] })), [json!(7)]);
        // NB: A file that the user removed since is gone.
        let Ok(Outcome::Result(Value::Array(removed))) = downloads.handle("search", &[json!({ "id": 7 })], &|_| false)
        else {
            panic!("search failed");
        };
        assert_eq!(removed[0]["exists"], false);
        assert_eq!(
            downloads.handle("search", &[json!({ "filenameRegex": "x" })], &|_| false),
            Err("filenameRegex is not supported".to_owned())
        );
        assert_eq!(
            downloads.handle("cancel", &[json!(9)], &|_| false),
            Err("Invalid download id 9".to_owned())
        );
        assert_eq!(
            downloads.handle("cancel", &[json!(7)], &|_| false),
            Ok(Outcome::Result(Value::Null))
        );
        downloads.created(10, "data:,y", "/d/b.txt", "", None, None, 0.0);
        assert_eq!(
            downloads.handle("erase", &[json!({})], &|_| false),
            Ok(Outcome::Erase(vec![7]))
        );
        assert!(downloads.erase(7));
        assert!(!downloads.erase(7));
    }
}
