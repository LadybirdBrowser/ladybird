/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The history API, for the history of the session that is not private. The UI keeps the history, so the Hub
//! checks a call here, asks the UI, and builds the answer here from what the UI found.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history

use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::{Map, Value, json};

use super::api::{MAX_TIME, expect_properties, time_of};
use super::tabs::optional_string;

/// The number of pages that history.search() finds when the query names none, as in the other browser.
const DEFAULT_MAX_RESULTS: u64 = 100;

/// The most pages that history.search() finds.
// NB: The other browser has no limit. Extensions that keep their own copy of the history ask for up to 20000.
pub const MAX_RESULTS: u64 = 20_000;

/// The longest text of a query, in characters.
pub const MAX_TEXT_LENGTH: usize = 1024;

/// The most words of the text of a query, as the history matches each of them.
pub const MAX_WORDS: usize = 16;

const DAY: i64 = 24 * 60 * 60 * 1000;

/// What history.search() asks the UI for: the pages whose URL or title contain the text, last visited between the
/// times, both included, in milliseconds since the epoch, the most recently visited first.
#[derive(Debug, PartialEq)]
pub struct Search {
    pub text: String,
    pub start_time: i64,
    pub end_time: i64,
    pub max_results: u32,
}

/// Reads the arguments of history.search() at the time `now`, in milliseconds since the epoch.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/search
pub fn search(arguments: &[Value], now: i64) -> Result<Search, String> {
    let [Value::Object(query)] = arguments else {
        return Err("history.search() takes a query object".to_owned());
    };
    let Some(Value::String(text)) = query.get("text") else {
        return Err("The text of the query is not a string".to_owned());
    };
    if text.chars().count() > MAX_TEXT_LENGTH {
        return Err(format!(
            "The text of the query is longer than {MAX_TEXT_LENGTH} characters"
        ));
    }
    if text.split(' ').filter(|word| !word.is_empty()).count() > MAX_WORDS {
        return Err(format!("The text of the query has more than {MAX_WORDS} words"));
    }
    let start_time = time_of(query.get("startTime"), "startTime")?.unwrap_or(now.saturating_sub(DAY));
    let end_time = time_of(query.get("endTime"), "endTime")?.unwrap_or(MAX_TIME);
    if start_time > end_time {
        return Err("The startTime cannot be after the endTime".to_owned());
    }
    let max_results = match query.get("maxResults") {
        None | Some(Value::Null) => DEFAULT_MAX_RESULTS,
        Some(Value::Number(number)) => match number.as_u64() {
            Some(count) if count >= 1 => count.min(MAX_RESULTS),
            _ => return Err("maxResults must be an integer of at least 1".to_owned()),
        },
        Some(_) => return Err("maxResults must be an integer of at least 1".to_owned()),
    };
    Ok(Search {
        text: text.clone(),
        start_time,
        end_time,
        max_results: max_results as u32,
    })
}

// The transitions of history.addUrl() that the history store distinguishes.
#[repr(u8)]
pub enum HistoryTransition {
    Link,
    Omnibox,
    Reload,
    Other,
}

pub struct Visit<'a> {
    pub url: &'a str,
    pub title: &'a str,
    pub time: i64,
    pub transition: HistoryTransition,
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/addUrl
pub fn visit(arguments: &[Value], now: i64) -> Result<Visit<'_>, String> {
    let [Value::Object(details)] = arguments else {
        return Err("history.addUrl() takes a details object".to_owned());
    };
    expect_properties(details, &["url", "title", "visitTime", "transition"])?;
    // The Hub parses the URL and checks that the history store accepts it.
    let url = optional_string(details, "url")?.ok_or("Missing URL")?;
    let title = optional_string(details, "title")?.unwrap_or_default();
    let time = time_of(details.get("visitTime"), "visitTime")?.unwrap_or(now);
    if time > now {
        return Err("visitTime cannot be in the future".to_owned());
    }
    let transition = match optional_string(details, "transition")?.unwrap_or("link") {
        "link" => HistoryTransition::Link,
        "typed" => HistoryTransition::Omnibox,
        "reload" => HistoryTransition::Reload,
        "auto_bookmark" | "auto_subframe" | "manual_subframe" => HistoryTransition::Other,
        _ => return Err("Unsupported history transition".to_owned()),
    };
    Ok(Visit {
        url,
        title,
        time,
        transition,
    })
}

/// The ID of the page with the URL, which is the same for as long as the browser runs.
fn id_of(url: &str) -> String {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The HistoryItem of a page that the UI found, which it gives as an object with the url, title, visitCount,
/// typedCount and lastVisitTime of the page, or none if the object is not such.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/HistoryItem
fn history_item(page: &Value) -> Option<Value> {
    let url = page.get("url")?.as_str()?;
    let title = page.get("title").and_then(Value::as_str).unwrap_or_default();
    let visit_count = page.get("visitCount")?.as_i64()?.max(0);
    let typed_count = page
        .get("typedCount")
        .and_then(Value::as_i64)
        .unwrap_or_default()
        .max(0);
    let last_visit_time = page.get("lastVisitTime")?.as_i64()?;
    let mut item = Map::new();
    item.insert("id".to_owned(), Value::String(id_of(url)));
    item.insert("url".to_owned(), Value::String(url.to_owned()));
    item.insert("title".to_owned(), Value::String(title.to_owned()));
    item.insert("lastVisitTime".to_owned(), json!(last_visit_time));
    item.insert("visitCount".to_owned(), json!(visit_count));
    item.insert("typedCount".to_owned(), json!(typed_count));
    Some(Value::Object(item))
}

/// The result of history.search() as JSON, from the JSON array of the pages that the UI found, of which it takes no
/// more than the search asked for.
pub fn search_result(pages_json: &str, max_results: u32) -> String {
    let pages = match serde_json::from_str::<Value>(pages_json) {
        Ok(Value::Array(pages)) => pages,
        _ => Vec::new(),
    };
    let items: Vec<Value> = pages
        .iter()
        .filter_map(history_item)
        .take(max_results as usize)
        .collect();
    Value::Array(items).to_string()
}

/// The arguments of history.onVisited as JSON, for the page that the UI recorded a visit of, or none if the UI did not
/// describe a page.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/onVisited
pub fn visited_event(page_json: &str) -> Option<String> {
    let page = serde_json::from_str::<Value>(page_json).ok()?;
    Some(json!([history_item(&page)?]).to_string())
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/onTitleChanged
pub fn title_changed_event(url: &str, title: &str) -> String {
    json!([{ "id": id_of(url), "url": url, "title": title }]).to_string()
}

/// The most URLs that one history.onVisitRemoved names. A removal of more says that all history was removed, which
/// tells an extension to forget more than was removed, never less.
pub const MAX_REMOVED_URLS: usize = 100_000;

/// The arguments of history.onVisitRemoved as JSON, for pages that the UI removed from the history: all of them, or
/// those with the URLs.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/onVisitRemoved
pub fn visit_removed_event(all_history: bool, urls: &[String]) -> String {
    if all_history || urls.len() > MAX_REMOVED_URLS {
        return json!([{ "allHistory": true, "urls": [] }]).to_string();
    }
    json!([{ "allHistory": false, "urls": urls }]).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000 * DAY;

    fn search_of(query: Value) -> Result<Search, String> {
        search(&[query], NOW)
    }

    #[test]
    fn search_has_the_defaults_of_the_other_browser() {
        assert_eq!(
            search_of(json!({ "text": "" })),
            Ok(Search {
                text: String::new(),
                start_time: NOW - DAY,
                end_time: MAX_TIME,
                max_results: 100,
            })
        );
    }

    #[test]
    fn search_bounds_its_arguments() {
        let bounded = search_of(json!({ "text": "a", "startTime": 0, "maxResults": 1_000_000 })).unwrap();
        assert_eq!((bounded.start_time, bounded.max_results), (0, MAX_RESULTS as u32));
        assert!(search_of(json!({ "text": "a".repeat(MAX_TEXT_LENGTH) })).is_ok());
        assert!(search_of(json!({ "text": "a".repeat(MAX_TEXT_LENGTH + 1) })).is_err());
        assert!(search_of(json!({ "text": "a ".repeat(MAX_WORDS) })).is_ok());
        assert!(search_of(json!({ "text": "a ".repeat(MAX_WORDS + 1) })).is_err());
        assert!(search_of(json!({ "text": "", "maxResults": 0 })).is_err());
        assert!(search_of(json!({ "text": "", "maxResults": 1.5 })).is_err());
        assert!(search_of(json!({ "text": "", "startTime": 1e300 })).is_err());
        assert!(search_of(json!({ "text": "", "startTime": "yesterday" })).is_err());
        assert!(search_of(json!({})).is_err());
        assert!(search(&[], NOW).is_err());
        assert_eq!(
            search_of(json!({ "text": "", "startTime": 2, "endTime": 1 })),
            Err("The startTime cannot be after the endTime".to_owned())
        );
    }

    #[test]
    fn search_result_takes_only_pages_and_no_more_than_asked() {
        let pages = json!([
            { "url": "https://a.example/", "title": "A", "visitCount": 2, "lastVisitTime": 5 },
            { "url": "https://b.example/", "visitCount": 1, "lastVisitTime": 4 },
            { "title": "no URL" },
            { "url": "https://c.example/", "visitCount": 1, "lastVisitTime": 3 },
        ])
        .to_string();
        let items: Value = serde_json::from_str(&search_result(&pages, 2)).unwrap();
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(items[0]["url"], "https://a.example/");
        assert_eq!(items[0]["visitCount"], 2);
        assert_eq!(items[1]["title"], "");
        assert_eq!(items[0]["id"], id_of("https://a.example/"));
        assert_ne!(items[0]["id"], items[1]["id"]);
        assert_eq!(search_result("not JSON", 10), "[]");
    }

    #[test]
    fn removal_of_too_many_urls_says_all_history() {
        let urls = vec!["https://a.example/".to_owned()];
        assert_eq!(
            visit_removed_event(false, &urls),
            r#"[{"allHistory":false,"urls":["https://a.example/"]}]"#
        );
        assert_eq!(
            visit_removed_event(false, &vec![String::new(); MAX_REMOVED_URLS + 1]),
            r#"[{"allHistory":true,"urls":[]}]"#
        );
        assert_eq!(visited_event("{}"), None);
    }
}
