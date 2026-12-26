/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use liburl_rust::origin::Host;
use liburl_rust::url::{default_port_for_scheme, parse_host};
use liburl_rust::{State, Url, basic_parse_with_state_override};
use serde_json::Value;

use super::super::tabs::optional_string;
use super::{MAX_URL_LENGTH, expect_properties};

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
        if !value["queryTransform"].is_null() || string("username")?.is_some() || string("password")?.is_some() {
            return Err("Unsupported redirect transform".into());
        }
        Ok(Self {
            scheme: scheme.map(str::to_owned),
            host,
            port,
            path: string("path")?.map(str::to_owned),
            query: query.map(str::to_owned),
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
