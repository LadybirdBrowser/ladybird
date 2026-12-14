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
    /// The browser looks up the hostname, and the call resolves with record() of what it finds. The JSON names the
    /// host, and whether the lookup may answer only from what the resolver remembers, or must look up past that.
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

    /// The record of the addresses that the flags let through, without those that repeat, and with the canonical name
    /// of the host if the flags ask for it. A host that has no other name, or whose name is not one that a host may
    /// have, is its own canonical name.
    fn record(&self, addresses: impl Iterator<Item = IpAddr>, canonical_name: &str) -> Result<String, String> {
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
        // NB: The browser has no trusted recursive resolver.
        let mut record = json!({ "addresses": texts, "isTRR": false });
        if self.has_flag("canonical_name") {
            let is_host_name = !canonical_name.is_empty()
                && canonical_name.len() <= MAX_HOSTNAME_LENGTH
                && canonical_name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'));
            let name = if is_host_name {
                canonical_name
            } else {
                self.hostname.as_str()
            };
            record["canonicalName"] = json!(name.to_ascii_lowercase());
        }
        Ok(record.to_string())
    }
}

/// Checks the arguments of dns.resolve(), a hostname and a list of flags, and says what to do for them.
pub fn resolve(arguments: &[Value]) -> Result<Resolution, String> {
    let request = Request::parse(arguments)?;
    if let Ok(address) = request.hostname.parse::<IpAddr>() {
        return request.record([address].into_iter(), "").map(Resolution::Record);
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
        return request.record([address].into_iter(), "").map(Resolution::Record);
    }
    if host.len() > MAX_HOSTNAME_LENGTH {
        return Err(UNKNOWN_HOST_ERROR.to_owned());
    }
    if request.has_flag("disable_ipv4") && request.has_flag("disable_ipv6") {
        return Err(UNKNOWN_HOST_ERROR.to_owned());
    }
    let cache_only = request.has_flag("offline");
    Ok(Resolution::LookUp(
        json!({ "host": host, "cacheOnly": cache_only, "bypassCache": !cache_only && request.has_flag("bypass_cache") })
            .to_string(),
    ))
}

/// The record that dns.resolve() with the arguments, as JSON, answers with for the addresses that the lookup found, one
/// on each line, and the canonical name it found, if any. What is no address is left out, as another process found
/// them.
pub fn record(arguments_json: &str, addresses: &str, canonical_name: &str) -> Result<String, String> {
    let arguments: Vec<Value> = serde_json::from_str(arguments_json).map_err(|error| error.to_string())?;
    let request = Request::parse(&arguments)?;
    let record = request.record(addresses.lines().filter_map(|line| line.parse().ok()), canonical_name);
    // NB: As other browsers do, a lookup that may not use the network fails as offline when the resolver does not
    //     remember the host.
    if record.is_err() && request.has_flag("offline") {
        return Err("NS_ERROR_OFFLINE".to_owned());
    }
    record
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
            Ok(Resolution::LookUp(
                json!({ "host": "example.com", "cacheOnly": false, "bypassCache": false }).to_string()
            ))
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
            Ok(Resolution::LookUp(
                json!({ "host": "example.com", "cacheOnly": false, "bypassCache": true }).to_string()
            ))
        );
        assert_eq!(
            resolve_json(json!(["example.com", ["offline", "bypass_cache"]])),
            Ok(Resolution::LookUp(
                json!({ "host": "example.com", "cacheOnly": true, "bypassCache": false }).to_string()
            ))
        );
        assert_eq!(
            record(&json!(["example.com", ["offline"]]).to_string(), "", ""),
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
            record(r#"["localhost",[]]"#, found, ""),
            Ok(r#"{"addresses":["127.0.0.1","::1"],"isTRR":false}"#.to_owned())
        );
        assert_eq!(
            record(r#"["localhost",["disable_ipv6"]]"#, found, ""),
            Ok(r#"{"addresses":["127.0.0.1"],"isTRR":false}"#.to_owned())
        );
        assert_eq!(
            record(r#"["localhost",["disable_ipv4"]]"#, "127.0.0.1", ""),
            Err(UNKNOWN_HOST_ERROR.to_owned())
        );
        assert_eq!(
            record(r#"["localhost",[]]"#, "", ""),
            Err(UNKNOWN_HOST_ERROR.to_owned())
        );
        assert!(record("{", found, "").is_err());
        let many: String = (0..200).map(|index| format!("10.0.0.{index}\n")).collect();
        let answer: Value = serde_json::from_str(&record(r#"["localhost",[]]"#, &many, "").unwrap()).unwrap();
        assert_eq!(answer["addresses"].as_array().unwrap().len(), MAX_ADDRESSES);
    }

    #[test]
    fn records_hold_the_canonical_name_if_asked() {
        assert_eq!(
            record(
                r#"["www.a.example",["canonical_name"]]"#,
                "10.0.0.1",
                "Tracker.B.example"
            ),
            Ok(r#"{"addresses":["10.0.0.1"],"isTRR":false,"canonicalName":"tracker.b.example"}"#.to_owned())
        );
        assert_eq!(
            record(r#"["www.a.example",[]]"#, "10.0.0.1", "tracker.b.example"),
            Ok(r#"{"addresses":["10.0.0.1"],"isTRR":false}"#.to_owned())
        );
        for name in ["", "not a name", &"a".repeat(MAX_HOSTNAME_LENGTH + 1)] {
            let answer: Value =
                serde_json::from_str(&record(r#"["www.a.example",["canonical_name"]]"#, "10.0.0.1", name).unwrap())
                    .unwrap();
            assert_eq!(answer["canonicalName"], "www.a.example");
        }
        assert_eq!(
            resolve_json(json!(["127.0.0.1", ["canonical_name"]])),
            Ok(Resolution::Record(
                r#"{"addresses":["127.0.0.1"],"isTRR":false,"canonicalName":"127.0.0.1"}"#.to_owned()
            ))
        );
    }
}
