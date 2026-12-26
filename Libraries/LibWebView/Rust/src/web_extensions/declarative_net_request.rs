/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod static_rules;
mod transform;

use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use liburl_rust::Url;
use liburl_rust::origin::Origin;
use liburl_rust::url::is_extension_scheme;
use regex::bytes::{Captures, Regex, RegexBuilder};
use serde_json::{Value, json};

use libwebcommon_rust::web_extensions::match_pattern::MatchPattern;

use super::api::expect_properties;
use super::manifest::Permissions;
use super::parse_url;
use super::profile_files::{self, MissingDirectory};
use super::web_request::{self, Header};
use static_rules::{
    DISABLED_RULE_LIMIT, DisabledRules, ENABLED_RULESET_LIMIT, RULESET_LIMIT, STATIC_RULE_LIMIT, StaticRuleset,
};
use transform::UrlTransform;

const LIMIT: usize = 5000;
const MAX_URL_LENGTH: usize = 2 * 1024 * 1024;
const REGEX_LIMIT: usize = 1000;
const REQUEST_METHODS: &[&str] = &[
    "connect", "delete", "get", "head", "options", "other", "patch", "post", "put",
];

pub fn permitted(permissions: &Permissions) -> bool {
    permissions.has("declarativeNetRequest") || permissions.has("declarativeNetRequestWithHostAccess")
}

pub fn constants() -> Value {
    json!({
        "DYNAMIC_RULESET_ID": "_dynamic",
        "SESSION_RULESET_ID": "_session",
        "MAX_NUMBER_OF_DYNAMIC_RULES": LIMIT,
        "MAX_NUMBER_OF_SESSION_RULES": LIMIT,
        "MAX_NUMBER_OF_DYNAMIC_AND_SESSION_RULES": LIMIT,
        "MAX_NUMBER_OF_REGEX_RULES": REGEX_LIMIT,
        "GUARANTEED_MINIMUM_STATIC_RULES": STATIC_RULE_LIMIT,
        "MAX_NUMBER_OF_STATIC_RULESETS": RULESET_LIMIT,
        "MAX_NUMBER_OF_ENABLED_STATIC_RULESETS": ENABLED_RULESET_LIMIT,
        "MAX_NUMBER_OF_DISABLED_STATIC_RULES": DISABLED_RULE_LIMIT,
    })
}

fn separator(byte: u8) -> bool {
    !byte.is_ascii_alphanumeric() && !b"_.%-".contains(&byte)
}

// Shift-And keeps a bit for each prefix that ends at the current byte. A separator can match both a literal
// and "^", so a single longest prefix wouldn't tell us which shorter matches to keep.
fn find_with_separators(text: &[u8], pattern: &[u8], can_start: impl Fn(usize) -> bool) -> Option<usize> {
    let words = pattern.len().div_ceil(64);
    let mut masks = vec![0u64; 129 * words];
    for (i, &byte) in pattern.iter().enumerate() {
        masks[usize::from(byte) * words + i / 64] |= 1 << (i % 64);
    }
    for byte in (0..=128u8).filter(|&byte| separator(byte)) {
        for word in 0..words {
            masks[usize::from(byte) * words + word] |= masks[usize::from(b'^') * words + word];
        }
    }
    let mut prefixes = vec![0u64; words];
    let last = 1 << ((pattern.len() - 1) % 64);
    for (index, &byte) in text.iter().enumerate() {
        let mut carry = u64::from(can_start(index));
        let mask = &masks[usize::from(byte.min(128)) * words..];
        for (prefix, bits) in prefixes.iter_mut().zip(mask) {
            let next = *prefix >> 63;
            *prefix = ((*prefix << 1) | carry) & bits;
            carry = next;
        }
        if prefixes[words - 1] & last != 0 {
            return Some(index + 1);
        }
    }
    None
}

fn matches_filter(filter: &str, url: &Url, sensitive: bool) -> bool {
    let (lower_filter, lower_url);
    let (filter, text) = if sensitive {
        (filter, url.as_str())
    } else {
        lower_filter = filter.to_ascii_lowercase();
        lower_url = url.as_str().to_ascii_lowercase();
        (lower_filter.as_str(), lower_url.as_str())
    };
    let anchored = filter.starts_with('|');
    let domain = filter.starts_with("||");
    let filter = &filter[usize::from(domain) + usize::from(anchored)..];
    let end = filter.ends_with('|') && !filter.ends_with("*|");
    let pattern = filter.strip_suffix('|').unwrap_or(filter).trim_end_matches('*');
    let host = url.components().host_start as usize..url.components().host_end as usize;
    let separators = OnceCell::<String>::new();
    let mut offset = 0;
    let mut parts = pattern.split('*').enumerate().peekable();
    while let Some((index, part)) = parts.next() {
        let anchored = index == 0 && anchored;
        let start_allowed = |i: usize| {
            if !anchored {
                true
            } else if domain {
                host.contains(&i) && (i == host.start || text.as_bytes()[i - 1] == b'.')
            } else {
                i == 0
            }
        };
        let matches_at = |i: usize, part: &str| {
            i >= offset
                && start_allowed(i)
                && part
                    .bytes()
                    .zip(&text.as_bytes()[i..])
                    .all(|(p, &b)| p == b || (p == b'^' && separator(b)))
        };
        if parts.peek().is_none() {
            let at_end = |part: &str| text.len().checked_sub(part.len()).is_some_and(|i| matches_at(i, part));
            if part.strip_suffix('^').is_some_and(at_end) {
                return true;
            }
            if end {
                return at_end(part);
            }
        }
        if part.is_empty() {
            continue;
        }
        if part.len() > text.len() - offset {
            return false;
        }

        // Each "*" can absorb the gap to the next part, so only the earliest match of each part matters.
        let rest = &text[offset..];
        let found = if anchored && !domain {
            matches_at(0, part).then_some(part.len())
        } else if anchored {
            let limit = rest.len().min(host.end + part.len() - 1);
            find_with_separators(&rest.as_bytes()[..limit], part.as_bytes(), start_allowed)
        } else if !part.contains('^') {
            rest.find(part).map(|i| i + part.len())
        } else if part.bytes().all(|byte| byte == b'^' || !separator(byte)) {
            let folded = separators.get_or_init(|| {
                text.bytes()
                    .map(|byte| if separator(byte) { '^' } else { char::from(byte) })
                    .collect()
            });
            folded[offset..].find(part).map(|i| i + part.len())
        } else {
            find_with_separators(rest.as_bytes(), part.as_bytes(), |_| true)
        };
        let Some(length) = found else { return false };
        offset += length;
    }
    true
}

pub struct Request {
    pub url: Url,
    pub initiator: Option<Url>,
    method: Option<&'static str>,
    kind: String,
    tab: i64,
    third_party: OnceCell<bool>,
}

fn site(url: &Url) -> Option<String> {
    let Origin::Tuple { host, .. } = url.origin() else {
        return None;
    };
    host.registrable_domain()
        .or_else(|| url.serialized_host().map(str::to_owned))
}

impl Request {
    pub fn new(url: &str, method: &str, kind: &str, initiator: Option<&str>, tab: i64) -> Option<Self> {
        let url = parse_url(url)?;
        let method = match url.scheme() {
            "http" | "https" => Some(
                REQUEST_METHODS
                    .iter()
                    .copied()
                    .find(|name| name.eq_ignore_ascii_case(method))
                    .unwrap_or("other"),
            ),
            "ws" | "wss" => None,
            _ => return None,
        };
        let initiator = match initiator {
            None | Some("null") => None,
            Some(text) => {
                let source = parse_url(text)?;
                match source.scheme() {
                    "http" | "https" => Some(source),
                    _ => parse_url(&source.origin().serialize()),
                }
            }
        };
        Some(Self {
            url,
            initiator,
            method,
            kind: kind.to_owned(),
            tab,
            third_party: OnceCell::new(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Block,
    Redirect(String),
}

enum FirstOperation {
    Append,
    Set(usize),
    Remove,
}

#[derive(Default)]
struct HeaderState {
    first: Option<FirstOperation>,
    index: Option<usize>,
}

#[derive(Default)]
pub struct Evaluation {
    pub action: Option<Action>,
    headers: Option<Vec<Header>>,
    response: bool,
    pub changed: bool,
    original_count: usize,
    by_name: HashMap<Vec<u8>, HeaderState>,
    extension: usize,
}

impl Evaluation {
    pub fn with_headers(headers: Vec<Header>, response: bool) -> Self {
        Self {
            headers: Some(headers),
            response,
            ..Default::default()
        }
    }

    pub fn final_headers(&self) -> impl Iterator<Item = &Header> {
        // Only the original fields can be replaced or removed. Keep their slots until all extensions have
        // run so that appends can use the same indices throughout evaluation.
        self.headers.iter().flatten().enumerate().filter_map(|(index, header)| {
            if index < self.original_count
                && let Some(state) = self.by_name.get(&header.0.to_ascii_lowercase())
                && matches!(state.first, Some(FirstOperation::Set(_) | FirstOperation::Remove))
            {
                return None;
            }
            Some(header)
        })
    }

    fn apply(&mut self, operations: &[Value]) {
        let Some(headers) = self.headers.as_mut() else { return };
        if self.by_name.is_empty() {
            self.original_count = headers.len();
            for (index, (name, _)) in headers.iter().enumerate() {
                self.by_name.entry(name.to_ascii_lowercase()).or_insert(HeaderState {
                    first: None,
                    index: Some(index),
                });
            }
        }
        for op in operations {
            let name = op["header"].as_str().unwrap().to_ascii_lowercase();
            if !self.response && web_request::MANAGED_REQUEST_HEADERS.contains(&name.as_str()) {
                continue;
            }
            let append = op["operation"] == "append";
            let remove = op["operation"] == "remove";
            let state = self.by_name.entry(name.as_bytes().to_vec()).or_default();
            match &state.first {
                None => (),
                Some(FirstOperation::Append) if append => (),
                Some(FirstOperation::Set(owner)) if append && *owner == self.extension => (),
                _ => continue,
            }
            if !remove {
                let value = op["value"].as_str().unwrap().as_bytes();
                if append
                    && name != "set-cookie"
                    && let Some(index) = state.index
                {
                    let old = &mut headers[index].1;
                    old.extend_from_slice(if name == "cookie" { b"; " } else { b", " });
                    old.extend_from_slice(value);
                } else {
                    state.index = Some(headers.len());
                    headers.push((name.into_bytes(), value.to_vec()));
                }
            }
            self.changed = true;
            state.first.get_or_insert(if append {
                FirstOperation::Append
            } else if remove {
                FirstOperation::Remove
            } else {
                FirstOperation::Set(self.extension)
            });
        }
    }
}

fn array<'a>(object: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match &object[key] {
        Value::Null => Ok(&[]),
        Value::Array(values) => Ok(values),
        _ => Err(format!("{key} must be an array")),
    }
}

fn ids(object: &Value, key: &str) -> Result<HashSet<i64>, String> {
    array(object, key)?
        .iter()
        .map(|id| id.as_i64().ok_or_else(|| format!("Invalid ID in {key}")))
        .collect()
}

fn validate_headers(headers: &[Value]) -> Result<(), String> {
    if headers.len() > web_request::MAX_HEADER_COUNT {
        return Err("Too many headers".into());
    }
    for op in headers {
        expect_properties(
            op.as_object().ok_or("Invalid header operation")?,
            &["header", "operation", "value"],
        )?;
        let name = op["header"].as_str().unwrap_or_default();
        if name.is_empty() {
            return Err("header must be non-empty".into());
        }
        if name.len() > web_request::MAX_HEADER_NAME_LENGTH || !web_request::is_token(name.as_bytes()) {
            return Err("Invalid header name".into());
        }
        match op["operation"].as_str() {
            Some("remove") if op["value"].is_null() => (),
            Some("remove") => return Err("value must not be provided for operation remove".into()),
            Some("append" | "set") => {
                let Some(value) = op["value"].as_str() else {
                    return Err("value is required for operations append/set".into());
                };
                if value.len() > web_request::MAX_HEADER_VALUE_LENGTH || !web_request::is_field_value(value.as_bytes())
                {
                    return Err("Invalid header value".into());
                }
            }
            _ => return Err("Invalid header operation".into()),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Allow,
    Block,
    Upgrade,
    Redirect,
    Headers,
}

// Firefox uses the substitution as the whole destination URL, even for an unanchored
// match. A backslash quotes another backslash or introduces a single capture number.
// With no captures, check the template when installing the rule.
fn expand_substitution(template: &str, captures: Option<&Captures<'_>>) -> Option<String> {
    if template.len() > MAX_URL_LENGTH {
        return None;
    }
    let mut result = String::new();
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            result.push(ch);
        } else {
            match chars.next()? {
                '\\' => result.push('\\'),
                digit @ '0'..='9' => {
                    let index = digit as usize - '0' as usize;
                    if let Some(group) = captures.and_then(|captures| captures.get(index)) {
                        if result.len() + group.len() > MAX_URL_LENGTH {
                            return None;
                        }
                        result.push_str(std::str::from_utf8(group.as_bytes()).ok()?);
                    }
                }
                _ => return None,
            }
        }
        if result.len() > MAX_URL_LENGTH {
            return None;
        }
    }
    Some(result)
}

const REDIRECT_FIELDS: &[&str] = &["url", "extensionPath", "regexSubstitution", "transform"];

fn validate_action(action: &Value, condition: &Value) -> Result<Kind, String> {
    expect_properties(
        action.as_object().ok_or("Missing rule action")?,
        &["type", "redirect", "requestHeaders", "responseHeaders"],
    )?;
    if !action["redirect"].is_null() {
        let redirect = action["redirect"].as_object().ok_or("Invalid redirect")?;
        expect_properties(redirect, REDIRECT_FIELDS)?;
        for key in ["url", "extensionPath", "regexSubstitution"] {
            if redirect
                .get(key)
                .is_some_and(|value| !value.is_null() && !value.is_string())
            {
                return Err(format!("Expected a string for redirect.{key}"));
            }
        }
    }
    let request = array(action, "requestHeaders")?;
    let response = array(action, "responseHeaders")?;
    if (request.is_empty() && !action["requestHeaders"].is_null())
        || (response.is_empty() && !action["responseHeaders"].is_null())
    {
        return Err("Header operations must not be empty".into());
    }
    validate_headers(request)?;
    validate_headers(response)?;
    match action["type"].as_str() {
        Some("block") => Ok(Kind::Block),
        Some("allow") => Ok(Kind::Allow),
        Some("upgradeScheme") => Ok(Kind::Upgrade),
        Some("redirect") => {
            let redirect = &action["redirect"];
            match (&redirect["extensionPath"], &redirect["url"], &redirect["regexSubstitution"], &redirect["transform"]) {
                (Value::String(path), Value::Null, Value::Null, Value::Null) => {
                    if !path.starts_with('/') {
                        return Err("redirect.extensionPath should start with a '/'".into());
                    }
                }
                (Value::Null, Value::String(text), Value::Null, Value::Null) => {
                    if !parse_url(text).is_some_and(|url| {
                        matches!(url.scheme(), "http" | "https" | "ws" | "wss") || is_extension_scheme(url.scheme())
                    }) {
                        return Err("Invalid redirect URL".into());
                    }
                }
                (Value::Null, Value::Null, Value::String(template), Value::Null) => {
                    if condition["regexFilter"].is_null() {
                        return Err("regexSubstitution requires a regexFilter".into());
                    }
                    if expand_substitution(template, None).is_none() {
                        return Err("Invalid regexSubstitution".into());
                    }
                }
                (Value::Null, Value::Null, Value::Null, Value::Null) => return Err("A redirect rule must have a non-empty action.redirect object".into()),
                (Value::Null, Value::Null, Value::Null, _) => (),
                _ => return Err("redirect.url, redirect.extensionPath, redirect.transform and redirect.regexSubstitution are mutually exclusive".into()),
            }
            Ok(Kind::Redirect)
        }
        Some("modifyHeaders") => {
            if request.is_empty() && response.is_empty() {
                return Err("A modifyHeaders rule must have a non-empty requestHeaders or modifyHeaders list".into());
            }
            Ok(Kind::Headers)
        }
        // FIXME: Track allowAllRequests through the frame tree.
        _ => Err("Unsupported action".into()),
    }
}

const CONDITION_FIELDS: &[&str] = &[
    "urlFilter",
    "regexFilter",
    "isUrlFilterCaseSensitive",
    "domainType",
    "requestDomains",
    "excludedRequestDomains",
    "initiatorDomains",
    "excludedInitiatorDomains",
    "resourceTypes",
    "excludedResourceTypes",
    "requestMethods",
    "excludedRequestMethods",
    "tabIds",
    "excludedTabIds",
];

// Request filters run synchronously in the Hub. Compile them once with a non-backtracking
// engine and bound both the source and the compiled program. Match the ASCII serialization
// of the URL, including its percent escapes, without Unicode case folding.
fn compile_regex(pattern: &str, sensitive: bool) -> Result<Regex, &'static str> {
    if pattern.is_empty() || !pattern.is_ascii() {
        return Err("syntaxError");
    }
    if pattern.len() > 4096 {
        return Err("memoryLimitExceeded");
    }
    RegexBuilder::new(pattern)
        .unicode(false)
        .case_insensitive(!sensitive)
        .size_limit(16 * 1024)
        .build()
        .map_err(|error| match error {
            regex::Error::CompiledTooBig(_) => "memoryLimitExceeded",
            _ => "syntaxError",
        })
}

fn is_regex_supported(arguments: &[Value]) -> Result<Value, String> {
    let [options] = arguments else {
        return Err("Expected regex options".into());
    };
    let pattern = options["regex"].as_str().ok_or("Expected a regular expression")?;
    // The engine always supports capturing groups, even when requireCapturing is omitted.
    for key in ["isCaseSensitive", "requireCapturing"] {
        if !matches!(options[key], Value::Null | Value::Bool(_)) {
            return Err(format!("{key} must be a boolean"));
        }
    }
    Ok(match compile_regex(pattern, options["isCaseSensitive"] == true) {
        Ok(_) => json!({ "isSupported": true }),
        Err(reason) => json!({ "isSupported": false, "reason": reason }),
    })
}

fn validate_condition(condition: &Value, session: bool) -> Result<(), String> {
    let Some(fields) = condition.as_object() else {
        return Err("Missing rule condition".into());
    };
    if fields.keys().any(|key| !CONDITION_FIELDS.contains(&key.as_str())) {
        return Err("Unsupported rule condition".into());
    }
    if !condition["regexFilter"].is_null() && !condition["urlFilter"].is_null() {
        return Err("urlFilter and regexFilter are mutually exclusive".into());
    }
    if !condition["urlFilter"].is_null() {
        let filter = condition["urlFilter"].as_str().ok_or("Invalid urlFilter")?;
        if filter.is_empty() {
            return Err("urlFilter should not be an empty string".into());
        }
        if !filter.is_ascii() {
            return Err("urlFilter should not contain non-ASCII characters".into());
        }
        if filter.starts_with("||*") {
            return Err("urlFilter should not start with '||*'".into());
        }
    }
    if !matches!(condition["isUrlFilterCaseSensitive"], Value::Null | Value::Bool(_)) {
        return Err("Invalid isUrlFilterCaseSensitive".into());
    }
    if !condition["domainType"].is_null()
        && !matches!(condition["domainType"].as_str(), Some("firstParty" | "thirdParty"))
    {
        return Err("Invalid domainType".into());
    }
    for (included, excluded) in [
        ("requestDomains", "excludedRequestDomains"),
        ("initiatorDomains", "excludedInitiatorDomains"),
        ("resourceTypes", "excludedResourceTypes"),
        ("requestMethods", "excludedRequestMethods"),
        ("tabIds", "excludedTabIds"),
    ] {
        let yes = array(condition, included)?;
        let no = array(condition, excluded)?;
        if yes.is_empty() && !condition[included].is_null() {
            return Err(format!("{included} must not be empty"));
        }
        if included == "tabIds" && !session && (!condition[included].is_null() || !condition[excluded].is_null()) {
            return Err("tabIds and excludedTabIds can only be specified in session rules".into());
        }
        if !included.ends_with("Domains") && !no.is_empty() && {
            let excluded: HashSet<_> = no.iter().collect();
            yes.iter().any(|item| excluded.contains(item))
        } {
            return Err(format!("{included} and {excluded} should not overlap"));
        }
        for item in yes.iter().chain(no) {
            if included == "tabIds" {
                if item.as_i64().is_none_or(|id| i32::try_from(id).is_err()) {
                    return Err("Invalid tab ID".into());
                }
                continue;
            }
            let text = item.as_str().ok_or_else(|| format!("Invalid {included}"))?;
            match included {
                "resourceTypes" => {
                    if !web_request::RESOURCE_TYPES.contains(&text) && text != "object_subrequest" {
                        return Err("Invalid resource type".into());
                    }
                }
                "requestMethods" => {
                    if !REQUEST_METHODS.contains(&text) {
                        return Err(format!(
                            "Expected a request method from this list: {}",
                            REQUEST_METHODS.join(", ")
                        ));
                    }
                }
                _ => {
                    if text.is_empty()
                        || !text.is_ascii()
                        || text.starts_with('.')
                        || !parse_url(&format!("http://{text}/")).is_some_and(|url| url.serialized_host() == Some(text))
                    {
                        return Err(format!("Invalid domain {text}"));
                    }
                }
            }
        }
    }
    Ok(())
}

struct Rule {
    id: i64,
    priority: i64,
    kind: Kind,
    raw: Value,
    regex: Option<Regex>,
    transform: Option<Box<UrlTransform>>,
}

fn positive(value: &Value) -> Result<i64, String> {
    value
        .as_i64()
        .filter(|id| (1..=i32::MAX as i64).contains(id))
        .ok_or_else(|| "Expected a positive integer".into())
}

impl Rule {
    fn parse(mut raw: Value, session: bool) -> Result<Self, String> {
        expect_properties(
            raw.as_object().ok_or("Expected a rule")?,
            &["id", "priority", "action", "condition"],
        )?;
        let id = positive(&raw["id"])?;
        if raw["priority"].is_null() {
            raw["priority"] = json!(1);
        }
        let priority = positive(&raw["priority"])?;
        validate_condition(&raw["condition"], session)?;
        let condition = &raw["condition"];
        let kind = validate_action(&raw["action"], condition)?;
        let transform = match &raw["action"]["redirect"]["transform"] {
            Value::Null => None,
            value => Some(Box::new(UrlTransform::parse(value)?)),
        };
        let regex = match &condition["regexFilter"] {
            Value::Null => None,
            Value::String(pattern) => Some(
                compile_regex(pattern, condition["isUrlFilterCaseSensitive"] == true)
                    .map_err(|reason| format!("Invalid regexFilter: {reason}"))?,
            ),
            _ => return Err("Invalid regexFilter".into()),
        };
        Ok(Self {
            id,
            priority,
            kind,
            raw,
            regex,
            transform,
        })
    }

    fn redirect_target(&self, request: &Request) -> Option<String> {
        if let Some(transform) = &self.transform {
            return transform.apply(&request.url);
        }
        let redirect = &self.raw["action"]["redirect"];
        if let Some(template) = redirect["regexSubstitution"].as_str() {
            let captures = self.regex.as_ref()?.captures(request.url.as_str().as_bytes())?;
            let target = expand_substitution(template, Some(&captures))?;
            // Only extensionPath is relative to the extension root. An invalid result
            // leaves the original request alone.
            let url = parse_url(&target)?;
            if matches!(url.scheme(), "http" | "https") || is_extension_scheme(url.scheme()) {
                return Some(target);
            }
            return None;
        }
        redirect["url"]
            .as_str()
            .or_else(|| redirect["extensionPath"].as_str())
            .map(str::to_owned)
    }

    fn as_api_rule(&self) -> Value {
        // Firefox supplies null for omitted optional fields, including those in nested dictionaries.
        fn fill_fields(value: &mut Value, fields: &[&str]) {
            if let Some(object) = value.as_object_mut() {
                for &field in fields {
                    object.entry(field).or_insert(Value::Null);
                }
            }
        }

        let mut rule = self.raw.clone();
        fill_fields(&mut rule["condition"], CONDITION_FIELDS);
        let action = &mut rule["action"];
        fill_fields(action, &["redirect", "requestHeaders", "responseHeaders"]);
        fill_fields(&mut action["redirect"], REDIRECT_FIELDS);
        if let Some(transform) = action["redirect"].get_mut("transform") {
            fill_fields(transform, transform::FIELDS);
            if let Some(query) = transform.get_mut("queryTransform") {
                fill_fields(query, transform::QUERY_FIELDS);
                if let Some(entries) = query.get_mut("addOrReplaceParams").and_then(Value::as_array_mut) {
                    for entry in entries {
                        if entry["replaceOnly"].is_null() {
                            entry["replaceOnly"] = Value::Bool(false);
                        }
                    }
                }
            }
        }
        for key in ["requestHeaders", "responseHeaders"] {
            if let Some(headers) = action[key].as_array_mut() {
                for header in headers {
                    fill_fields(header, &["value"]);
                }
            }
        }
        rule
    }

    fn matches<'a>(&'a self, request: &Request, last_filter: &mut Option<(&'a str, bool, bool)>) -> bool {
        let c = &self.raw["condition"];
        let accepts = |include: &str, exclude: &str, test: &dyn Fn(&Value) -> bool| {
            c[include].as_array().is_none_or(|values| values.iter().any(test))
                && !c[exclude].as_array().is_some_and(|values| values.iter().any(test))
        };
        let domain_matches = |host: Option<&str>, value: &Value| {
            host.and_then(|host| host.strip_suffix(value.as_str()?))
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
        };
        if request.kind == "main_frame" && c["resourceTypes"].is_null() && c["excludedResourceTypes"].is_null() {
            return false;
        }
        accepts("resourceTypes", "excludedResourceTypes", &|v| v == &request.kind)
            && accepts("tabIds", "excludedTabIds", &|v| v == request.tab)
            && accepts("requestMethods", "excludedRequestMethods", &|v| {
                request.method.is_some_and(|method| v == method)
            })
            && accepts("requestDomains", "excludedRequestDomains", &|v| {
                domain_matches(request.url.serialized_host(), v)
            })
            && accepts("initiatorDomains", "excludedInitiatorDomains", &|v| {
                domain_matches(request.initiator.as_ref().and_then(Url::serialized_host), v)
            })
            && (c["domainType"].is_null()
                || (c["domainType"] == "thirdParty")
                    == *request.third_party.get_or_init(|| {
                        request
                            .initiator
                            .as_ref()
                            .is_none_or(|source| site(source) != site(&request.url))
                    }))
            && c["urlFilter"].as_str().is_none_or(|filter| {
                let sensitive = c["isUrlFilterCaseSensitive"] == true;
                if let Some((previous, case, matched)) = *last_filter
                    && sensitive == case
                    && previous == filter
                {
                    return matched;
                }
                let matched = matches_filter(filter, &request.url, sensitive);
                *last_filter = Some((filter, sensitive, matched));
                matched
            })
            && self
                .regex
                .as_ref()
                .is_none_or(|regex| regex.is_match(request.url.as_str().as_bytes()))
    }
}

// Ties between rules with the same priority and action are resolved by ruleset, then rule ID.
// The order here matches Firefox, including manifest order among static rulesets.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Source {
    Session,
    Dynamic,
    Static(usize),
}

#[derive(Default)]
pub struct Rules {
    dynamic: Vec<Rule>,
    session: Vec<Rule>,
    static_rulesets: Vec<StaticRuleset>,
    disabled_static: DisabledRules,
    file: Option<PathBuf>,
    order: Vec<(Source, usize)>,
    observations: OnceCell<Observations>,
}

pub struct Observations {
    pub patterns: Vec<String>,
    request_headers: bool,
    response_headers: bool,
}

impl Observations {
    pub fn observes(&self, event: &str) -> bool {
        !self.patterns.is_empty()
            && match event {
                "onBeforeRequest" => true,
                "onBeforeSendHeaders" => self.request_headers,
                "onHeadersReceived" => self.response_headers,
                _ => false,
            }
    }
}

// Older builds skip regex filters and URL transforms, then drop them on the next write.
// Keep sharing the original file until we need one of those features. From then on always
// use the new file, even for an empty ruleset, so an old snapshot can't reappear.
fn dynamic_file(file: &Path, needs_new_format: bool) -> Result<PathBuf, String> {
    let versioned = file.with_file_name("dynamic-rules-v2.json");
    if needs_new_format || versioned.try_exists().map_err(|error| error.to_string())? {
        return Ok(versioned);
    }
    Ok(file.to_owned())
}

// Another browser process can update the file. Return None if the rules on disk are
// unchanged so reads and incremental updates can reuse the compiled expressions.
fn read_dynamic(file: &Path, current: &[Rule]) -> Result<Option<Vec<Rule>>, String> {
    let file = dynamic_file(file, false)?;
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Some(Vec::new())),
        Err(error) => return Err(error.to_string()),
    };
    // A malformed ruleset can be replaced by the next update. An I/O error must leave the file alone.
    let Ok(raw) = serde_json::from_slice::<Vec<Value>>(&bytes) else {
        eprintln!("Ignoring invalid dynamic request rules in {}", file.display());
        return Ok(Some(Vec::new()));
    };
    if raw.iter().eq(current.iter().map(|rule| &rule.raw)) {
        return Ok(None);
    }
    let count = raw.len();
    let mut regex_count = 0;
    let mut ids = HashSet::new();
    let rules: Vec<_> = raw
        .into_iter()
        .filter_map(|value| Rule::parse(value, false).ok())
        .filter(|rule| ids.insert(rule.id))
        .filter(|rule| {
            if rule.regex.is_none() {
                return true;
            }
            regex_count += 1;
            regex_count <= REGEX_LIMIT
        })
        .take(LIMIT)
        .collect();
    if rules.len() != count {
        eprintln!(
            "Skipped {} saved request rules in {}",
            count - rules.len(),
            file.display()
        );
    }
    Ok(Some(rules))
}

impl Rules {
    pub fn new(directory: Option<PathBuf>) -> Self {
        let file = directory.map(|path| path.join("dynamic-rules.json"));
        let dynamic = file
            .as_deref()
            .and_then(|file| {
                read_dynamic(file, &[]).unwrap_or_else(|error| {
                    eprintln!("Could not load dynamic request rules from {}: {error}", file.display());
                    None
                })
            })
            .unwrap_or_default();
        let mut rules = Self {
            dynamic,
            file,
            ..Default::default()
        };
        rules.sort_for_evaluation();
        rules
    }

    pub fn handle(&mut self, function: &str, arguments: &[Value]) -> Result<Value, String> {
        if function == "getEnabledRulesets" {
            return Ok(Value::Array(
                self.static_rulesets.iter().map(|set| json!(set.id)).collect(),
            ));
        }
        if function == "getAvailableStaticRuleCount" {
            let count: usize = self.static_rulesets.iter().map(|set| set.rules.len()).sum();
            return Ok(json!(STATIC_RULE_LIMIT - count));
        }
        if function == "isRegexSupported" {
            return is_regex_supported(arguments);
        }
        let session = matches!(function, "getSessionRules" | "updateSessionRules");
        let file = self.file.as_deref().filter(|_| !session);
        if matches!(function, "getSessionRules" | "getDynamicRules") {
            let filter = match arguments {
                [] | [Value::Null] => None,
                [object @ Value::Object(_)] if object["ruleIds"].is_null() => None,
                [object @ Value::Object(_)] => Some(ids(object, "ruleIds")?),
                _ => return Err("Invalid rule filter".into()),
            };
            if let Some(file) = file
                && let Some(saved) = read_dynamic(file, &self.dynamic)?
            {
                self.dynamic = saved;
                self.sort_for_evaluation();
            }
            let current = if session { &self.session } else { &self.dynamic };
            return Ok(Value::Array(
                current
                    .iter()
                    .filter(|rule| filter.as_ref().is_none_or(|ids| ids.contains(&rule.id)))
                    .map(Rule::as_api_rule)
                    .collect(),
            ));
        }
        if !matches!(function, "updateSessionRules" | "updateDynamicRules") {
            return Err("Unknown declarativeNetRequest function".into());
        }
        let [options @ Value::Object(_)] = arguments else {
            return Err("Expected rule update options".into());
        };
        let remove = ids(options, "removeRuleIds")?;
        let current = if session { &mut self.session } else { &mut self.dynamic };
        let _lock = file
            .map(|file| profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Create))
            .transpose()?;
        let saved = file.map(|file| read_dynamic(file, current)).transpose()?.flatten();
        let old = saved.as_ref().unwrap_or(current);
        let kept = old.iter().filter(|rule| !remove.contains(&rule.id));
        let mut unique: HashSet<_> = kept.clone().map(|rule| rule.id).collect();
        let mut regex_count = kept.clone().filter(|rule| rule.regex.is_some()).count();
        let mut added = Vec::new();
        for raw in array(options, "addRules")? {
            let rule = Rule::parse(raw.clone(), session)?;
            if !unique.insert(rule.id) {
                return Err(format!("Duplicate rule ID: {}", rule.id));
            }
            if rule.regex.is_some() {
                regex_count += 1;
                if regex_count > REGEX_LIMIT {
                    return Err("Number of rules exceeds MAX_NUMBER_OF_REGEX_RULES".into());
                }
            }
            added.push(rule);
        }
        if unique.len() > LIMIT {
            let name = if session { "session" } else { "dynamic" };
            return Err(format!(
                "Number of rules in ruleset \"_{name}\" exceeds MAX_NUMBER_OF_{}_RULES.",
                name.to_ascii_uppercase()
            ));
        }
        if let Some(file) = file {
            let needs_new_format = kept
                .clone()
                .chain(&added)
                .any(|rule| rule.regex.is_some() || rule.transform.is_some());
            let file = dynamic_file(file, needs_new_format)?;
            let data = kept.chain(&added).map(|rule| &rule.raw).collect::<Vec<_>>();
            let bytes = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
            profile_files::replace(&file, &bytes, MissingDirectory::Fail).map_err(|e| e.to_string())?;
        }
        if let Some(saved) = saved {
            *current = saved;
        }
        current.retain(|rule| !remove.contains(&rule.id));
        current.extend(added);
        self.sort_for_evaluation();
        Ok(Value::Null)
    }

    fn all(&self) -> impl Iterator<Item = &Rule> {
        self.order.iter().map(|&index| self.rule(index))
    }

    fn rule(&self, (source, index): (Source, usize)) -> &Rule {
        match source {
            Source::Session => &self.session[index],
            Source::Dynamic => &self.dynamic[index],
            Source::Static(set) => &self.static_rulesets[set].rules[index],
        }
    }

    // The getters return rules in insertion order. Only evaluation uses priority order.
    fn sort_for_evaluation(&mut self) {
        let mut order = Vec::new();
        order.extend((0..self.session.len()).map(|i| (Source::Session, i)));
        order.extend((0..self.dynamic.len()).map(|i| (Source::Dynamic, i)));
        for (set, ruleset) in self.static_rulesets.iter().enumerate() {
            let disabled: HashSet<_> = self
                .disabled_static
                .get(&ruleset.id)
                .into_iter()
                .flatten()
                .copied()
                .collect();
            for (i, rule) in ruleset.rules.iter().enumerate() {
                if !disabled.contains(&rule.id) {
                    order.push((Source::Static(set), i));
                }
            }
        }
        order.sort_unstable_by_key(|&(source, index)| {
            let rule = self.rule((source, index));
            (Reverse(rule.priority), rule.kind, source, rule.id)
        });
        self.order = order;
        self.observations.take();
    }

    pub fn permissions_did_change(&mut self) {
        self.observations.take();
    }

    pub fn observations<'a>(
        &self,
        permissions: &'a Permissions,
        active_tab_origins: impl IntoIterator<Item = &'a String>,
    ) -> &Observations {
        self.observations.get_or_init(|| Observations {
            patterns: self.patterns(
                permissions.has("declarativeNetRequest"),
                permissions.hosts.iter().chain(active_tab_origins),
            ),
            request_headers: self
                .all()
                .any(|rule| rule.kind == Kind::Headers && rule.raw["action"]["requestHeaders"].is_array()),
            response_headers: self
                .all()
                .any(|rule| rule.kind == Kind::Headers && rule.raw["action"]["responseHeaders"].is_array()),
        })
    }

    fn patterns<'a>(&self, can_block: bool, hosts: impl IntoIterator<Item = &'a String>) -> Vec<String> {
        let mut hosts = hosts.into_iter().peekable();
        let mut patterns = Vec::new();
        let mut include_hosts = false;
        for rule in self.all().filter(|rule| rule.kind != Kind::Allow) {
            let restricted = !can_block || matches!(rule.kind, Kind::Headers | Kind::Redirect);
            if restricted && hosts.peek().is_none() {
                continue;
            }
            let condition = &rule.raw["condition"];
            let domains = condition["requestDomains"].as_array();
            let anchored = condition["urlFilter"]
                .as_str()
                .and_then(|filter| filter.strip_prefix("||"))
                .and_then(|filter| filter.split_once(['/', '^', ':']))
                .map(|(domain, _)| domain)
                .filter(|domain| !domain.is_empty() && !domain.contains(['*', '|']));
            if let Some(domains) = domains {
                patterns.extend(
                    domains
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|domain| format!("*://*.{domain}/*")),
                );
            } else if let Some(domain) = anchored {
                patterns.push(format!("*://*.{}/*", domain.to_ascii_lowercase()));
            } else if restricted {
                include_hosts = true;
            } else {
                return vec!["<all_urls>".into()];
            }
        }
        if include_hosts {
            patterns.extend(hosts.map(|host| MatchPattern::with_every_path(host)));
        }
        if patterns.len() > 1024 || patterns.iter().any(|pattern| MatchPattern::parse(pattern).is_err()) {
            return vec!["<all_urls>".into()];
        }
        patterns.sort();
        patterns.dedup();
        patterns
    }

    pub fn evaluate(&self, request: &Request, can_block: bool, can_modify: bool, result: &mut Evaluation) {
        if !can_block && !can_modify {
            return;
        }
        result.extension += 1;
        let mut threshold = 0;
        let mut last_filter = None;
        if let Some(rule) = self
            .all()
            .find(|rule| rule.kind != Kind::Headers && rule.matches(request, &mut last_filter))
        {
            match rule.kind {
                Kind::Allow => threshold = rule.priority,
                Kind::Block => result.action = Some(Action::Block),
                Kind::Upgrade if request.url.scheme() == "http" && result.action.is_none() => {
                    let mut url = request.url.clone();
                    url.set_scheme("https");
                    result.action = Some(Action::Redirect(url.as_str().to_owned()));
                }
                Kind::Redirect if can_modify && request.kind != "websocket" && result.action.is_none() => {
                    if let Some(target) = rule.redirect_target(request) {
                        if parse_url(&target).is_some_and(|url| url.as_str() == request.url.as_str()) {
                            // A redirect wins over every extension's header rules even when the URL stays the same.
                            result.headers = None;
                            result.changed = false;
                        } else {
                            result.action = Some(Action::Redirect(target));
                        }
                    }
                }
                _ => (),
            }
        }
        if result.headers.is_some() && can_modify {
            let key = if result.response {
                "responseHeaders"
            } else {
                "requestHeaders"
            };
            for rule in self.all().take_while(|rule| rule.priority > threshold) {
                if rule.kind == Kind::Headers
                    && let Some(ops) = rule.raw["action"][key].as_array()
                    && rule.matches(request, &mut last_filter)
                {
                    result.apply(ops);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_filters_start_on_host_labels_and_end_at_separators() {
        let url = parse_url("http://sub.example.test/path/Abc?q=a.b").unwrap();
        for (filter, expected) in [
            ("||example.test/", true),
            ("||ample.test", false),
            ("||path", false),
            ("||example.test^path/*C^q=", true),
            ("|http://*q=a.b|", true),
            ("|sub.example", false),
            ("example^test", false),
            ("abc|", false),
            ("*abc*|", true),
            ("|*abc^q=a.b|", true),
            ("||example.test^path/abc^q=a.b|", true),
            ("||example.test^path/abc^q=a.b^|", true),
            ("||example.test^path/abc^q=a.b^^|", false),
            ("^path^abc^q=a.b", true),
            ("^path^abc^^=a.b", false),
            ("a.b^", true),
            ("a.b^*", true),
            ("a.b^**|", true),
            ("a.b^^*", false),
            ("a.b^^", false),
            ("a.b^|", true),
            ("*", true),
        ] {
            assert_eq!(matches_filter(filter, &url, false), expected, "{filter}");
        }
        assert!(!matches_filter("abc", &url, true));
        assert!(matches_filter("Abc", &url, true));
        assert!(!matches_filter(
            "||example.test^",
            &parse_url("http://example.test.invalid/").unwrap(),
            false
        ));
    }

    fn rules(add: Value) -> Rules {
        let mut rules = Rules::new(None);
        rules.handle("updateSessionRules", &[json!({"addRules": add})]).unwrap();
        rules
    }

    #[test]
    fn long_url_filter_near_misses() {
        use std::time::{Duration, Instant};

        let mut total = Duration::ZERO;
        for (filter, path) in [
            (format!("{}b", "a".repeat(2048)), "a".repeat(4096)),
            (
                format!("{}*{}b", "a^*".repeat(128), "a^".repeat(1024)),
                "a/".repeat(2048),
            ),
        ] {
            let request = Request::new(&format!("https://example.test/{path}"), "GET", "script", None, 1).unwrap();
            for (count, distinct) in [(1, false), (LIMIT, false), (LIMIT, true)] {
                let rules = rules(Value::Array(
                    (1..=count)
                        .map(|id| {
                            let pattern = if distinct {
                                format!("{filter}{id}")
                            } else {
                                filter.clone()
                            };
                            json!({"id":id, "condition":{"urlFilter":pattern}, "action":{"type":"block"}})
                        })
                        .collect(),
                ));
                let mut result = Evaluation::default();
                let start = Instant::now();
                rules.evaluate(&request, true, true, &mut result);
                let elapsed = start.elapsed();
                eprintln!(
                    "{count} rules, {} bytes, distinct={distinct}: {elapsed:?}",
                    filter.len()
                );
                total += elapsed;
                assert_eq!(result.action, None);
            }
        }
        if !cfg!(debug_assertions) {
            assert!(total < Duration::from_secs(5), "{total:?}");
        }
    }

    #[test]
    fn separator_matches_across_word_boundaries() {
        let path = "a/".repeat(100);
        let url = parse_url(&format!("https://example.test/{path}end")).unwrap();
        for length in [31, 32, 33, 64, 98] {
            let prefix = "a^".repeat(length);
            assert!(matches_filter(&format!("{prefix}a/end"), &url, false));
            assert!(!matches_filter(&format!("{prefix}a:end"), &url, false));
        }
    }

    #[test]
    fn websocket_handshakes_dont_match_http_methods() {
        for (condition, expected) in [
            (json!({"requestMethods":["get"]}), None),
            (json!({"requestMethods":["other"]}), None),
            (json!({"excludedRequestMethods":["get"]}), Some(Action::Block)),
            (json!({"resourceTypes":["websocket"]}), Some(Action::Block)),
        ] {
            let rules = rules(json!([{"id":1,"condition":condition,"action":{"type":"block"}}]));
            for url in ["ws://example.test/", "wss://example.test/"] {
                let request = Request::new(url, "GET", "websocket", None, 1).unwrap();
                let mut result = Evaluation::default();
                rules.evaluate(&request, true, false, &mut result);
                assert_eq!(result.action, expected, "{url} {condition}");
            }
        }
    }

    #[test]
    fn other_matches_only_unlisted_http_methods() {
        for (condition, other_matches) in [
            (json!({"requestMethods":["other"]}), true),
            (json!({"excludedRequestMethods":["other"]}), false),
        ] {
            let rules = rules(json!([{"id":1,"condition":condition,"action":{"type":"block"}}]));
            for (method, expected) in [
                ("PROPFIND", other_matches),
                ("GET", !other_matches),
                ("post", !other_matches),
            ] {
                let request = Request::new("https://example.test/", method, "xmlhttprequest", None, 1).unwrap();
                let mut result = Evaluation::default();
                rules.evaluate(&request, true, true, &mut result);
                assert_eq!(result.action == Some(Action::Block), expected, "{method}");
            }
        }
    }

    #[test]
    fn method_conditions_only_accept_named_categories() {
        for condition in [
            json!({"requestMethods":["propfind"]}),
            json!({"excludedRequestMethods":["propfind"]}),
        ] {
            assert!(Rule::parse(json!({"id":1,"condition":condition,"action":{"type":"block"}}), true).is_err());
        }
    }

    #[test]
    fn overlapping_header_rules_preserve_order_and_append_ownership() {
        let request = Request::new("https://example.test/", "GET", "image", None, 1).unwrap();
        let header = |name: &str, value: &str| (name.as_bytes().to_vec(), value.as_bytes().to_vec());
        let mut original = vec![header("Cookie", "a=1")];
        let mut expected = vec![header("Cookie", "a=1; b=2")];
        let mut first = Vec::new();
        let mut second = Vec::new();
        for id in 1..=128 {
            original.extend([
                header(&format!("X-Set-{id}"), "old"),
                header(&format!("X-Add-{id}"), "first"),
                header(&format!("X-Drop-{id}"), "old"),
                header(&format!("x-add-{id}"), "duplicate"),
                header(&format!("x-set-{id}"), "duplicate"),
            ]);
            expected.extend([
                header(&format!("X-Add-{id}"), "first, second, third"),
                header(&format!("x-add-{id}"), "duplicate"),
            ]);
            first.push(
                json!({"id":id,"condition":{},"action":{"type":"modifyHeaders","requestHeaders":[
                    {"header":format!("x-add-{id}"),"operation":"append","value":"second"},
                    {"header":format!("x-drop-{id}"),"operation":"remove"},
                    {"header":format!("X-Set-{id}"),"operation":"set","value":"new"},
                    {"header":format!("x-set-{id}"),"operation":"append","value":"own"}
                ]}}),
            );
            second.push(
                json!({"id":id,"condition":{},"action":{"type":"modifyHeaders","requestHeaders":[
                    {"header":format!("X-Drop-{id}"),"operation":"set","value":"ignored"},
                    {"header":format!("X-Add-{id}"),"operation":"append","value":"third"},
                    {"header":format!("X-Set-{id}"),"operation":"append","value":"ignored"}
                ]}}),
            );
        }
        first.push(
            json!({"id":129,"condition":{},"action":{"type":"modifyHeaders","requestHeaders":[
                {"header":"cookie","operation":"append","value":"b=2"}
            ]}}),
        );
        expected.extend((1..=128).map(|id| header(&format!("x-set-{id}"), "new, own")));

        let mut result = Evaluation::with_headers(original, false);
        for extension in [first, second] {
            rules(Value::Array(extension)).evaluate(&request, true, true, &mut result);
        }
        let mut actual = result.final_headers();
        for header in &expected {
            assert_eq!(actual.next(), Some(header));
        }
        assert_eq!(actual.next(), None);
    }

    #[test]
    fn first_header_operation_controls_later_appends() {
        let request = Request::new("https://example.test/", "GET", "image", None, 1).unwrap();
        let modify = |operations: Value| {
            rules(json!([{"id":1,"condition":{},"action":{"type":"modifyHeaders","responseHeaders":operations}}]))
        };
        let first = modify(json!([
            {"header":"Set-Cookie","operation":"append","value":"a=1"},
            {"header":"X-Set","operation":"set","value":"first"},
            {"header":"X-Set","operation":"append","value":"second"},
            {"header":"X-Removed","operation":"remove"}
        ]));
        let second = modify(json!([
            {"header":"set-cookie","operation":"append","value":"b=2"},
            {"header":"Set-Cookie","operation":"set","value":"c=3"},
            {"header":"X-Set","operation":"append","value":"third"},
            {"header":"X-Removed","operation":"append","value":"third"}
        ]));
        let mut result = Evaluation {
            headers: Some(vec![]),
            response: true,
            ..Default::default()
        };
        first.evaluate(&request, true, true, &mut result);
        second.evaluate(&request, true, true, &mut result);
        assert_eq!(
            result.headers.unwrap(),
            [
                (b"set-cookie".to_vec(), b"a=1".to_vec()),
                (b"x-set".to_vec(), b"first, second".to_vec()),
                (b"set-cookie".to_vec(), b"b=2".to_vec()),
            ]
        );
    }

    #[test]
    fn precedence_within_and_between_extensions() {
        let block = json!({"id":1,"condition":{},"action":{"type":"block"}});
        let mut allow = json!({"id":2,"condition":{},"action":{"type":"allow"}});
        let request = Request::new("http://example.test/a", "GET", "xmlhttprequest", None, 7).unwrap();
        let mut decision = Evaluation::default();
        let evaluate = |rules: &Rules, decision: &mut Evaluation| {
            rules.evaluate(&request, true, true, decision);
        };
        evaluate(&rules(json!([block, allow])), &mut decision);
        assert_eq!(decision.action, None);
        evaluate(
            &rules(json!([{"id":3,"condition":{},"action":{"type":"upgradeScheme"}}])),
            &mut decision,
        );
        assert_eq!(decision.action, Some(Action::Redirect("https://example.test/a".into())));
        allow["priority"] = json!(20);
        evaluate(&rules(json!([allow])), &mut decision);
        assert_eq!(decision.action, Some(Action::Redirect("https://example.test/a".into())));
        evaluate(&rules(json!([block])), &mut decision);
        assert_eq!(decision.action, Some(Action::Block));
    }

    #[test]
    fn redirect_without_host_access_still_wins_over_a_block() {
        let rules = rules(json!([
            {"id":1,"priority":2,"condition":{},"action":{"type":"redirect","redirect":{"url":"https://target.test/"}}},
            {"id":2,"condition":{},"action":{"type":"block"}}
        ]));
        let request = Request::new("https://example.test/", "GET", "script", None, 1).unwrap();
        let mut result = Evaluation::default();
        rules.evaluate(&request, true, false, &mut result);
        assert_eq!(result.action, None);

        let mut authorized = Evaluation::default();
        rules.evaluate(&request, true, true, &mut authorized);
        assert_eq!(authorized.action, Some(Action::Redirect("https://target.test/".into())));
    }

    #[test]
    fn websocket_redirects_win_over_a_block_without_redirecting_the_handshake() {
        for redirect in [
            json!({"url":"ws://target.test/"}),
            json!({"url":"http://target.test/"}),
            json!({"url":"wss://target.test/"}),
            json!({"extensionPath":"/target.html"}),
        ] {
            let rules = rules(json!([
                {"id":1,"priority":2,"condition":{"resourceTypes":["websocket"]},
                    "action":{"type":"redirect","redirect":redirect}},
                {"id":2,"condition":{},"action":{"type":"block"}}
            ]));
            for url in ["ws://example.test/", "wss://example.test/"] {
                let request = Request::new(url, "GET", "websocket", None, 1).unwrap();
                let mut result = Evaluation::default();
                rules.evaluate(&request, true, true, &mut result);
                assert_eq!(result.action, None, "{url} to {redirect}");
            }
        }
    }

    #[test]
    fn only_a_winning_allow_rule_suppresses_lower_priority_headers() {
        let rules = rules(json!([
            {"id":1,"priority":3,"condition":{"urlFilter":"/upgrade.js"},"action":{"type":"upgradeScheme"}},
            {"id":2,"priority":2,"condition":{},"action":{"type":"allow"}},
            {"id":3,"condition":{},"action":{"type":"modifyHeaders",
                "requestHeaders":[{"header":"X-Test","operation":"set","value":"changed"}]}}
        ]));
        for (url, expected) in [
            (
                "https://example.test/upgrade.js",
                vec![(b"x-test".to_vec(), b"changed".to_vec())],
            ),
            ("https://example.test/control.js", vec![]),
        ] {
            let request = Request::new(url, "GET", "script", None, 1).unwrap();
            let mut result = Evaluation {
                headers: Some(vec![]),
                ..Default::default()
            };
            rules.evaluate(&request, true, true, &mut result);
            assert_eq!(result.action, None);
            assert_eq!(result.headers, Some(expected), "{url}");
        }
    }

    #[test]
    fn inapplicable_upgrades_win_over_blocks_and_allow_header_changes() {
        let rules = rules(json!([
            {"id":1,"priority":2,"condition":{},"action":{"type":"upgradeScheme"}},
            {"id":2,"condition":{},"action":{"type":"block"}},
            {"id":3,"condition":{},"action":{"type":"modifyHeaders",
                "requestHeaders":[{"header":"X-Test","operation":"set","value":"changed"}]}}
        ]));
        for (url, kind) in [
            ("https://example.test/", "script"),
            ("ws://example.test/", "websocket"),
            ("wss://example.test/", "websocket"),
        ] {
            let request = Request::new(url, "GET", kind, None, 7).unwrap();
            let mut start = Evaluation::default();
            rules.evaluate(&request, true, true, &mut start);
            assert_eq!(start.action, None, "{url}");

            let mut result = Evaluation {
                headers: Some(vec![]),
                ..Default::default()
            };
            rules.evaluate(&request, true, true, &mut result);
            assert_eq!(result.action, None);
            assert!(result.changed);
            assert_eq!(result.headers.unwrap(), [(b"x-test".to_vec(), b"changed".to_vec())]);
        }
    }

    #[test]
    fn a_redirect_to_the_same_url_does_not_expose_lower_priority_header_rules() {
        let request = Request::new("https://example.test/", "GET", "script", None, 7).unwrap();
        for url in ["https://example.test/", "https://EXAMPLE.test:443"] {
            let rules = rules(json!([
                {"id":1,"priority":3,"condition":{},"action":{"type":"redirect","redirect":{"url":url}}},
                {"id":2,"priority":2,"condition":{},"action":{"type":"allow"}},
                {"id":3,"condition":{},"action":{"type":"modifyHeaders",
                    "requestHeaders":[{"header":"X-Test","operation":"remove"}]}}
            ]));
            let mut result = Evaluation {
                headers: Some(vec![(b"x-test".to_vec(), b"kept".to_vec())]),
                ..Default::default()
            };
            rules.evaluate(&request, true, true, &mut result);
            assert_eq!(result.action, None);
            assert!(!result.changed);
        }
    }

    #[test]
    fn initiator_domains_match_the_origin_host() {
        let rules = rules(json!([{"id":1,"action":{"type":"block"},"condition":{
            "initiatorDomains":["site.test"],"excludedInitiatorDomains":["other.site.test"]
        }}]));
        let blocked = |initiator| {
            let request = Request::new("https://example.test/", "GET", "script", Some(initiator), 7).unwrap();
            let mut result = Evaluation::default();
            rules.evaluate(&request, true, false, &mut result);
            result.action == Some(Action::Block)
        };
        assert!(blocked("https://site.test/"));
        assert!(blocked("blob:https://site.test/id"));
        assert!(blocked("blob:https://sub.site.test/id"));
        assert!(!blocked("blob:https://other.site.test/id"));
        assert!(!blocked("blob:null/id"));
        assert!(!blocked("data://site.test/"));
    }

    #[test]
    fn conditions_and_host_access() {
        let rules = rules(json!([{"id":1,"action":{"type":"block"},"condition":{
            "requestDomains":["example.test"],"excludedRequestDomains":["other.example.test"],
            "initiatorDomains":["site.test"],"excludedInitiatorDomains":["other.site.test"],
            "requestMethods":["get"],"excludedRequestMethods":["post"],"domainType":"thirdParty",
            "tabIds":[7],"excludedTabIds":[8],"excludedResourceTypes":["image"]
        }}]));
        let matches = |host, method, kind, initiator, tab, access| {
            let request = Request::new(host, method, kind, Some(initiator), tab).unwrap();
            let mut result = Evaluation::default();
            rules.evaluate(&request, false, access, &mut result);
            result.action == Some(Action::Block)
        };
        let host = "http://a.example.test/";
        let site = "https://site.test/";
        assert!(matches(host, "GET", "script", site, 7, true));
        assert!(!matches(host, "POST", "script", site, 7, true));
        assert!(!matches(host, "GET", "image", site, 7, true));
        assert!(!matches(host, "GET", "script", site, 8, true));
        assert!(!matches(host, "GET", "script", site, 7, false));
        assert!(!matches(host, "GET", "script", "https://other.site.test/", 7, true));
        assert!(!matches("http://other.example.test/", "GET", "script", site, 7, true));
    }

    #[test]
    fn observed_hosts_cover_only_possible_matches() {
        let block = |condition| rules(json!([{"id":1,"action":{"type":"block"},"condition":condition}]));
        let hosts = vec!["https://example.test/*".to_owned()];
        let anchored = block(json!({"urlFilter":"||example.test/"}));
        assert_eq!(anchored.patterns(true, &hosts), ["*://*.example.test/*"]);
        let partial = block(json!({"urlFilter":"||example.test"}));
        assert_eq!(partial.patterns(true, &hosts), ["<all_urls>"]);
        assert_eq!(partial.patterns(false, &hosts), hosts);
        assert!(partial.patterns(false, &[]).is_empty());
        assert!(Rules::default().patterns(true, &hosts).is_empty());
    }

    #[test]
    fn older_browsers_cannot_overwrite_rules_they_do_not_understand() {
        let original = json!({"id":1,"action":{"type":"block"},"condition":{}});
        for rule in [
            json!({"id":2,"action":{"type":"block"},"condition":{"regexFilter":"example"}}),
            json!({"id":2,"action":{"type":"redirect","redirect":{"transform":{"scheme":"https"}}},"condition":{}}),
        ] {
            let directory = super::super::resource_path::tests::TemporaryDirectory::new("dynamic-versions");
            let file = directory.path.join("dynamic-rules.json");
            let load = || Rules::new(Some(directory.path.clone()));
            let mut first = load();
            first
                .handle("updateDynamicRules", &[json!({"addRules":[original]})])
                .unwrap();
            let snapshot = std::fs::read(&file).unwrap();
            let versioned = directory.path.join("dynamic-rules-v2.json");
            assert!(!versioned.exists());
            load()
                .handle("updateDynamicRules", &[json!({"addRules":[rule]})])
                .unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), snapshot);

            // An older build rewrites the file it knows about. Both a new process and an
            // already running one should still see the complete, updated ruleset.
            std::fs::write(&file, "[]").unwrap();
            assert_eq!(load().dynamic.len(), 2);
            assert_eq!(first.handle("getDynamicRules", &[]).unwrap()[1]["id"], 2);
            first
                .handle("updateDynamicRules", &[json!({"removeRuleIds":[1,2]})])
                .unwrap();
            std::fs::write(&file, snapshot).unwrap();
            assert!(load().dynamic.is_empty());

            std::fs::remove_file(&versioned).unwrap();
            std::fs::create_dir(&versioned).unwrap();
            assert!(first.handle("getDynamicRules", &[]).is_err());
            assert!(first.handle("updateDynamicRules", &[json!({})]).is_err());
        }
    }

    #[test]
    fn dynamic_rules_recover_from_corruption_but_preserve_unreadable_files() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("dynamic-rules");
        let file = directory.path.join("dynamic-rules.json");
        let load = || Rules::new(Some(directory.path.clone()));
        let update = json!({"addRules":[{"id":1,"action":{"type":"block"},"condition":{}}]});
        for corrupt in ["[", "{}", "[{}]"] {
            std::fs::write(&file, corrupt).unwrap();
            let mut rules = load();
            assert_eq!(rules.handle("getDynamicRules", &[]).unwrap(), json!([]));
            assert!(rules.handle("updateDynamicRules", &[json!({"addRules":[{}]})]).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), corrupt);
            rules
                .handle("updateDynamicRules", std::slice::from_ref(&update))
                .unwrap();
            assert_eq!(load().handle("getDynamicRules", &[]).unwrap()[0]["id"], 1);
        }
        let mixed = json!([{}, {"id":2,"action":{"type":"block"},"condition":{}}]);
        std::fs::write(&file, mixed.to_string()).unwrap();
        let mut rules = load();
        assert_eq!(rules.handle("getDynamicRules", &[]).unwrap()[0]["id"], 2);
        rules
            .handle("updateDynamicRules", std::slice::from_ref(&update))
            .unwrap();
        assert_eq!(
            load().handle("getDynamicRules", &[]).unwrap().as_array().unwrap().len(),
            2
        );
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let mut rules = load();
        assert!(rules.handle("getDynamicRules", &[]).is_err());
        assert!(rules.handle("updateDynamicRules", &[update]).is_err());
    }

    #[test]
    fn dynamic_rules_apply_when_the_file_becomes_readable() {
        let directory = super::super::resource_path::tests::TemporaryDirectory::new("dynamic-recovery");
        let file = directory.path.join("dynamic-rules.json");
        std::fs::create_dir(&file).unwrap();
        let mut rules = Rules::new(Some(directory.path.clone()));
        let permissions = Permissions {
            api: vec!["declarativeNetRequest".into()],
            ..Default::default()
        };
        assert!(rules.handle("getDynamicRules", &[]).is_err());
        assert!(!rules.observations(&permissions, []).observes("onBeforeRequest"));

        std::fs::remove_dir(&file).unwrap();
        let saved = json!([{"id":1,"action":{"type":"block"},"condition":{}}]);
        std::fs::write(&file, saved.to_string()).unwrap();
        assert_eq!(rules.handle("getDynamicRules", &[]).unwrap()[0]["id"], 1);
        assert!(rules.observations(&permissions, []).observes("onBeforeRequest"));
        let request = Request::new("https://example.test/", "GET", "script", None, 1).unwrap();
        let mut result = Evaluation::default();
        rules.evaluate(&request, true, false, &mut result);
        assert_eq!(result.action, Some(Action::Block));
    }

    #[test]
    fn invalid_updates_leave_both_sets_intact() {
        let mut rules = rules(json!([{"id":1,"action":{"type":"block"},"condition":{}}]));
        let overflow: Vec<_> = (1..=5001)
            .map(|id| json!({"id":id,"action":{"type":"block"},"condition":{}}))
            .collect();
        for add in [
            json!([{"id":0,"action":{"type":"block"},"condition":{}}]),
            json!([{"id":2,"action":{"type":"redirect"},"condition":{}}]),
            json!([{"id":2,"action":{"type":"block"},"condition":{"urlFilter":"||*"}}]),
            json!([{"id":2,"action":{"type":"block"},"condition":{"resourceTypes":["script"],"excludedResourceTypes":["script"]}}]),
            json!([{"id":2,"condition":{},"action":{"type":"modifyHeaders",
                "requestHeaders":[{"header":"X-Test","operation":"set"}]}}]),
            json!([{"id":2,"condition":{},"action":{"type":"modifyHeaders",
                "responseHeaders":[{"header":"X-Test","operation":"append","value":false}]}}]),
            Value::Array(overflow),
        ] {
            assert!(
                rules
                    .handle("updateSessionRules", &[json!({"removeRuleIds":[1],"addRules":add})])
                    .is_err()
            );
            let saved = rules.handle("getSessionRules", &[]).unwrap();
            assert_eq!(saved.as_array().unwrap().len(), 1);
            assert_eq!(saved[0]["id"], 1);
        }
    }
}
