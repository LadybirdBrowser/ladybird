/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{HashMap, HashSet, VecDeque};

use liburl_rust::origin::Host;
use liburl_rust::url::form_urlencoded::encode_component;
use liburl_rust::url::{default_port_for_scheme, parse_host};
use liburl_rust::{State, Url, basic_parse_with_state_override};
use serde_json::Value;

use super::super::tabs::optional_string;
use super::{MAX_URL_LENGTH, array, expect_properties};

pub(super) const FIELDS: &[&str] = &[
    "fragment",
    "host",
    "password",
    "path",
    "port",
    "query",
    "queryTransform",
    "scheme",
    "username",
];

pub(super) struct UrlTransform {
    scheme: Option<String>,
    host: Option<Host>,
    // An empty string clears the port, while omitting it keeps the original port.
    port: Option<Option<u16>>,
    path: Option<String>,
    query: Option<String>,
    query_transform: Option<QueryTransform>,
    fragment: Option<String>,
}

impl UrlTransform {
    pub(super) fn parse(value: &Value) -> Result<Self, String> {
        let object = value.as_object().ok_or("Expected a redirect transform")?;
        expect_properties(object, FIELDS)?;
        let string = |key| optional_string(object, key);
        let scheme = string("scheme")?;
        if !matches!(scheme, None | Some("http" | "https")) {
            return Err("Invalid redirect scheme".into());
        }
        let host = string("host")?
            .map(|host| parse_host(host).ok_or("Invalid redirect host"))
            .transpose()?;
        let port = match string("port")? {
            None => None,
            Some("") => Some(None),
            Some(port) if port.bytes().all(|c| c.is_ascii_digit()) => {
                Some(Some(port.parse().map_err(|_| "Invalid redirect port")?))
            }
            _ => return Err("Invalid redirect port".into()),
        };
        let query = string("query")?;
        let fragment = string("fragment")?;
        if query.is_some_and(|s| !s.is_empty() && !s.starts_with('?')) {
            return Err("redirect.transform.query must start with '?' or be empty".into());
        }
        if fragment.is_some_and(|s| !s.is_empty() && !s.starts_with('#')) {
            return Err("redirect.transform.fragment must start with '#' or be empty".into());
        }
        let query_transform = match &value["queryTransform"] {
            Value::Null => None,
            _ if query.is_some() => return Err("query and queryTransform are mutually exclusive".into()),
            transform => Some(QueryTransform::parse(transform)?),
        };
        if string("username")?.is_some() || string("password")?.is_some() {
            return Err("Unsupported redirect transform".into());
        }
        Ok(Self {
            scheme: scheme.map(str::to_owned),
            host,
            port,
            path: string("path")?.map(str::to_owned),
            query: query.map(str::to_owned),
            query_transform,
            fragment: fragment.map(str::to_owned),
        })
    }

    pub(super) fn apply(&self, original: &Url) -> Option<String> {
        let mut url = original.clone();
        if let Some(scheme) = &self.scheme {
            url.set_scheme(scheme);
        }
        if let Some(host) = &self.host {
            url.set_host(host.kind, &host.serialization);
        }
        if self.port.is_some() || self.scheme.is_some() {
            let port = self.port.unwrap_or_else(|| url.port());
            let default = default_port_for_scheme(url.scheme());
            url.set_port(port.filter(|port| Some(*port) != default));
        }

        // Parse each component in isolation, just like URL's pathname, search and hash setters.
        // For example, a '#' in the query is data and must not overwrite the fragment.
        if let Some(path) = self.path.as_deref() {
            url.set_path(std::iter::empty());
            if !basic_parse_with_state_override(path, &mut url, State::PathStart, None) {
                return None;
            }
        }
        if let Some(query) = self.query.as_deref() {
            if let Some(input) = query.strip_prefix('?') {
                url.set_query(Some(""));
                basic_parse_with_state_override(input, &mut url, State::Query, None);
            } else {
                url.set_query(None);
            }
        } else if let Some(transform) = &self.query_transform {
            let query = transform.apply(url.query().unwrap_or_default());
            url.set_query((!query.is_empty()).then_some(query.as_str()));
        }
        if let Some(fragment) = self.fragment.as_deref() {
            if let Some(input) = fragment.strip_prefix('#') {
                url.set_fragment(Some(""));
                basic_parse_with_state_override(input, &mut url, State::Fragment, None);
            } else {
                url.set_fragment(None);
            }
        }
        (url.as_str().len() <= MAX_URL_LENGTH).then(|| url.as_str().to_owned())
    }
}

pub(super) const QUERY_FIELDS: &[&str] = &["removeParams", "addOrReplaceParams"];

struct QueryTransform {
    remove: HashSet<String>,
    additions: Vec<Parameter>,
}

struct Parameter {
    encoded: String,
    replace_only: bool,
}

impl QueryTransform {
    fn parse(value: &Value) -> Result<Self, String> {
        expect_properties(value.as_object().ok_or("Expected a query transform")?, QUERY_FIELDS)?;
        let mut remove = HashSet::new();
        for key in array(value, "removeParams")? {
            remove.insert(encode_component(key.as_str().ok_or("Expected a parameter name")?));
        }
        let mut additions = Vec::new();
        for entry in array(value, "addOrReplaceParams")? {
            expect_properties(
                entry.as_object().ok_or("Expected a query parameter")?,
                &["key", "value", "replaceOnly"],
            )?;
            let key = encode_component(entry["key"].as_str().ok_or("Expected a parameter name")?);
            let value = encode_component(entry["value"].as_str().ok_or("Expected a parameter value")?);
            let replace_only = match entry["replaceOnly"] {
                Value::Null => false,
                Value::Bool(flag) => flag,
                _ => return Err("Expected a boolean for replaceOnly".into()),
            };
            additions.push(Parameter {
                encoded: format!("{key}={value}"),
                replace_only,
            });
        }
        Ok(Self { remove, additions })
    }

    fn apply(&self, query: &str) -> String {
        fn name(field: &str) -> &str {
            field.split_once('=').map_or(field, |(key, _)| key)
        }

        // Match encoded names. Parsing and re-serializing the whole query would also change
        // unrelated escapes, bare keys, and empty fields. Each replacement consumes just one
        // occurrence of its key, in order, after all removals.
        let mut pending = HashMap::<_, VecDeque<_>>::new();
        for (index, entry) in self.additions.iter().enumerate() {
            pending.entry(name(&entry.encoded)).or_default().push_back(index);
        }
        let mut used = vec![false; self.additions.len()];
        let mut result = String::new();
        let mut first = true;
        let mut append = |field: &str| {
            if !first {
                result.push('&');
            }
            first = false;
            result.push_str(field);
        };
        if !query.is_empty() {
            for field in query.split('&') {
                let key = name(field);
                if self.remove.contains(key) {
                    continue;
                }
                if let Some(index) = pending.get_mut(key).and_then(VecDeque::pop_front) {
                    append(&self.additions[index].encoded);
                    used[index] = true;
                } else {
                    append(field);
                }
            }
        }
        for (entry, used) in self.additions.iter().zip(used) {
            if !used && !entry.replace_only {
                append(&entry.encoded);
            }
        }
        result
    }
}
