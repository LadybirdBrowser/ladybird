/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dns API, with which an extension that has the "dns" permission looks up the addresses of a hostname.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/dns

use std::net::IpAddr;

use liburl_rust::url::ExcludeFragment;
use serde_json::{Value, json};

use super::parse_url;

/// The most bytes of a hostname that is looked up.
const MAX_HOSTNAME_LENGTH: usize = 253;

/// The most addresses that a lookup answers with.
const MAX_ADDRESSES: usize = 64;

/// The most lookups of an extension that wait for their answer at a time.
pub const MAX_PENDING_LOOKUPS: usize = 64;

const FLAGS: [&str; 10] = [
    "allow_name_collisions",
    "bypass_cache",
    "canonical_name",
    "disable_ipv4",
    "disable_ipv6",
    "disable_trr",
    "offline",
    "priority_low",
    "priority_medium",
    "speculate",
];

/// The error of a lookup that finds no address.
const UNKNOWN_HOST_ERROR: &str = "NS_ERROR_UNKNOWN_HOST";

/// What dns.resolve() does with its arguments.
#[derive(Debug, PartialEq)]
pub enum Resolution {
    /// The call resolves with the record, as JSON, as the hostname is an IP address.
    Record(String),
    /// The browser looks up the hostname, and the call resolves with record() of what it finds.
    LookUp(String),
}

struct Request {
    hostname: String,
    flags: Vec<String>,
}

impl Request {
    fn parse(arguments: &[Value]) -> Result<Self, String> {
        let [Value::String(hostname), Value::Array(flags)] = arguments else {
            return Err("dns.resolve() takes a hostname and a list of flags".to_owned());
        };
        if hostname.is_empty() || hostname.len() > MAX_HOSTNAME_LENGTH {
            return Err(format!("The hostname is not one of 1 to {MAX_HOSTNAME_LENGTH} bytes"));
        }
        let flags = flags
            .iter()
            .map(|flag| match flag.as_str() {
                Some(flag) if FLAGS.contains(&flag) => Ok(flag.to_owned()),
                _ => Err(format!("{flag} is not a flag of dns.resolve()")),
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            hostname: hostname.clone(),
            flags,
        })
    }

    fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|name| name == flag)
    }

    /// The record of the addresses that the flags let through, without those that repeat.
    fn record(&self, addresses: impl Iterator<Item = IpAddr>) -> Result<String, String> {
        let mut texts: Vec<String> = Vec::new();
        for address in addresses {
            let is_disabled = match address {
                IpAddr::V4(_) => self.has_flag("disable_ipv4"),
                IpAddr::V6(_) => self.has_flag("disable_ipv6"),
            };
            let text = address.to_string();
            if !is_disabled && !texts.contains(&text) && texts.len() < MAX_ADDRESSES {
                texts.push(text);
            }
        }
        if texts.is_empty() {
            return Err(UNKNOWN_HOST_ERROR.to_owned());
        }
        // NB: The browser has no trusted recursive resolver, and does not learn the canonical name of a host, which a
        //     record need not have.
        Ok(json!({ "addresses": texts, "isTRR": false }).to_string())
    }
}

/// Checks the arguments of dns.resolve(), a hostname and a list of flags, and says what to do for them.
pub fn resolve(arguments: &[Value]) -> Result<Resolution, String> {
    let request = Request::parse(arguments)?;
    if let Ok(address) = request.hostname.parse::<IpAddr>() {
        return request.record([address].into_iter()).map(Resolution::Record);
    }
    // NB: The text is a hostname if the URL parser reads it as the host of a URL, and as nothing more. What is looked up
    //     is the host as the parser writes it.
    let url = parse_url(&format!("http://{}/", request.hostname));
    let host = url
        .as_ref()
        .and_then(|url| Some((url, url.serialized_host()?)))
        .filter(|(url, host)| url.serialize(ExcludeFragment::No) == format!("http://{host}/"))
        .map(|(_, host)| host);
    let Some(host) = host else {
        return Err(UNKNOWN_HOST_ERROR.to_owned());
    };
    if let Ok(address) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return request.record([address].into_iter()).map(Resolution::Record);
    }
    if host.len() > MAX_HOSTNAME_LENGTH {
        return Err(UNKNOWN_HOST_ERROR.to_owned());
    }
    // FIXME: Answer a lookup that may not use the network from what the resolver remembers, and let bypass_cache skip
    //        that, once RequestServer can look up a host in its cache alone or past it.
    if request.has_flag("offline") {
        return Err("NS_ERROR_OFFLINE".to_owned());
    }
    if request.has_flag("disable_ipv4") && request.has_flag("disable_ipv6") {
        return Err(UNKNOWN_HOST_ERROR.to_owned());
    }
    Ok(Resolution::LookUp(host.to_owned()))
}

/// The record that dns.resolve() with the arguments, as JSON, answers with for the addresses that the lookup found, one
/// on each line. What is no address is left out, as another process found them.
pub fn record(arguments_json: &str, addresses: &str) -> Result<String, String> {
    let arguments: Vec<Value> = serde_json::from_str(arguments_json).map_err(|error| error.to_string())?;
    Request::parse(&arguments)?.record(addresses.lines().filter_map(|line| line.parse().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_json(arguments: Value) -> Result<Resolution, String> {
        resolve(arguments.as_array().unwrap())
    }

    #[test]
    fn hostnames_are_checked_before_they_are_looked_up() {
        assert_eq!(
            resolve_json(json!(["Example.COM", []])),
            Ok(Resolution::LookUp("example.com".to_owned()))
        );
        for hostname in [
            "a b",
            "a%00b",
            "[::1",
            "exa<mple.com",
            "user@example.com",
            "example.com:8080",
            "a.example/b",
            "a.example?b",
        ] {
            assert_eq!(
                resolve_json(json!([hostname, []])),
                Err(UNKNOWN_HOST_ERROR.to_owned()),
                "{hostname}"
            );
        }
        assert!(resolve_json(json!(["", []])).is_err());
        assert!(resolve_json(json!(["a".repeat(MAX_HOSTNAME_LENGTH + 1), []])).is_err());
        assert!(resolve_json(json!([1, []])).is_err());
        assert!(resolve_json(json!(["example.com"])).is_err());
        assert!(resolve_json(json!(["example.com", ["nothing"]])).is_err());
        assert!(resolve_json(json!(["example.com", [1]])).is_err());
    }

    #[test]
    fn flags_decide_what_is_looked_up() {
        assert_eq!(
            resolve_json(json!([
                "example.com",
                ["bypass_cache", "canonical_name", "disable_ipv6"]
            ])),
            Ok(Resolution::LookUp("example.com".to_owned()))
        );
        assert_eq!(
            resolve_json(json!(["example.com", ["offline"]])),
            Err("NS_ERROR_OFFLINE".to_owned())
        );
        assert_eq!(
            resolve_json(json!(["example.com", ["disable_ipv4", "disable_ipv6"]])),
            Err(UNKNOWN_HOST_ERROR.to_owned())
        );
    }

    #[test]
    fn addresses_are_answered_without_a_lookup() {
        let record = |addresses: &[&str]| {
            Ok(Resolution::Record(
                json!({ "addresses": addresses, "isTRR": false }).to_string(),
            ))
        };
        assert_eq!(resolve_json(json!(["127.0.0.1", []])), record(&["127.0.0.1"]));
        assert_eq!(resolve_json(json!(["::1", ["offline"]])), record(&["::1"]));
        assert_eq!(resolve_json(json!(["[::1]", []])), record(&["::1"]));
        assert_eq!(resolve_json(json!(["0x7f.1", []])), record(&["127.0.0.1"]));
        assert_eq!(
            resolve_json(json!(["127.0.0.1", ["disable_ipv4"]])),
            Err(UNKNOWN_HOST_ERROR.to_owned())
        );
    }

    #[test]
    fn records_hold_the_addresses_that_the_flags_let_through() {
        let found = "127.0.0.1\n::1\n127.0.0.1\nnot an address\n";
        assert_eq!(
            record(r#"["localhost",[]]"#, found),
            Ok(r#"{"addresses":["127.0.0.1","::1"],"isTRR":false}"#.to_owned())
        );
        assert_eq!(
            record(r#"["localhost",["disable_ipv6"]]"#, found),
            Ok(r#"{"addresses":["127.0.0.1"],"isTRR":false}"#.to_owned())
        );
        assert_eq!(
            record(r#"["localhost",["disable_ipv4"]]"#, "127.0.0.1"),
            Err(UNKNOWN_HOST_ERROR.to_owned())
        );
        assert_eq!(record(r#"["localhost",[]]"#, ""), Err(UNKNOWN_HOST_ERROR.to_owned()));
        assert!(record("{", found).is_err());
        let many: String = (0..200).map(|index| format!("10.0.0.{index}\n")).collect();
        let answer: Value = serde_json::from_str(&record(r#"["localhost",[]]"#, &many).unwrap()).unwrap();
        assert_eq!(answer["addresses"].as_array().unwrap().len(), MAX_ADDRESSES);
    }
}
