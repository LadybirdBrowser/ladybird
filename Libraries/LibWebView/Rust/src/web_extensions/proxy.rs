/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The proxies that the listeners of proxy.onRequest answer with.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy/onRequest

use libhttp_rust::proxy::{Proxy, ProxyType};
use serde_json::{Map, Value};

/// The most proxies of an answer that a request tries.
const MAX_PROXIES: usize = 16;
/// The longest string of a proxy.
const MAX_STRING_LENGTH: usize = 4 * 1024;

/// A proxy that a listener answered with.
#[derive(Debug, PartialEq)]
pub struct ProxyInfo {
    pub proxy: Proxy,
    /// The value of the Proxy-Authorization header for an HTTP or HTTPS proxy.
    pub authorization_header: Option<String>,
    /// Requests with different keys share no connection to the proxy.
    pub connection_isolation_key: Option<String>,
}

/// What follows the proxies of an answer, once none of them can be reached.
#[derive(Debug, PartialEq)]
pub enum Fallback {
    /// The proxy that the request would use without the listener, if any.
    DefaultProxy,
    /// That proxy, or a direct connection if there is none, which the listener asked for with "direct".
    DefaultProxyOrDirect,
    /// A direct connection, which the listener asked for with null.
    Direct,
}

#[derive(Debug, PartialEq)]
pub struct ProxyAnswer {
    pub proxies: Vec<ProxyInfo>,
    pub fallback: Fallback,
}

/// The value as a template string of JavaScript shows it, for the errors that extensions see.
fn shown(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(string)) => string.clone(),
        Some(value) => value.to_string(),
    }
}

/// Number.parseInt(value, 10).
fn parse_int(value: Option<&Value>) -> Option<i64> {
    let string = shown(value);
    let string = string.trim_start();
    let (is_negative, digits) = match string.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, string.strip_prefix('+').unwrap_or(string)),
    };
    let length = digits.bytes().take_while(u8::is_ascii_digit).count();
    if length == 0 {
        return None;
    }
    let number = digits[..length].parse::<i64>().unwrap_or(i64::MAX);
    Some(if is_negative { -number } else { number })
}

fn optional_string(proxy_data: &Map<String, Value>, key: &str, what: &str) -> Result<Option<String>, String> {
    match proxy_data.get(key) {
        None => Ok(None),
        Some(Value::String(string)) if string.len() <= MAX_STRING_LENGTH && !string.contains(['\0', '\r', '\n']) => {
            Ok(Some(string.clone()))
        }
        value => Err(format!("ProxyInfoData: Invalid {what}: \"{}\"", shown(value))),
    }
}

/// Percent-encodes what would end the user name or the password in a URL.
fn append_userinfo(userinfo: &mut Vec<u8>, string: &str) {
    for byte in string.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            userinfo.push(byte);
        } else {
            userinfo.extend_from_slice(format!("%{byte:02X}").as_bytes());
        }
    }
}

/// Reads one proxy of an answer, or nothing for "direct".
fn parse_proxy(proxy_data: &Map<String, Value>) -> Result<Option<ProxyInfo>, String> {
    let given_type = proxy_data.get("type");
    let proxy_type = given_type
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match proxy_type.as_str() {
        "direct" => return Ok(None),
        "http" | "proxy" | "https" | "socks" | "socks4" => {}
        // FIXME: Support MASQUE proxies.
        "masque" => return Err("ProxyInfoData: \"masque\" proxies are not supported".to_owned()),
        _ => {
            return Err(format!(
                "ProxyInfoData: Invalid proxy server type: \"{}\"",
                shown(given_type)
            ));
        }
    }
    let is_socks = matches!(proxy_type.as_str(), "socks" | "socks4");

    let host = match proxy_data.get("host") {
        // NB: The host becomes a part of a URL for libcurl, so nothing that could end it there may be in it.
        Some(Value::String(host))
            if host.len() <= 255
                && host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-._:[]".contains(&byte)) =>
        {
            host.strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host)
                .to_ascii_lowercase()
        }
        host => {
            return Err(format!("ProxyInfoData: Invalid proxy server host: \"{}\"", shown(host)));
        }
    };
    if host.is_empty() {
        return Err("ProxyInfoData: Proxy server host cannot be empty".to_owned());
    }
    let is_valid_host = if host.contains(':') {
        host.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        !host.contains(['[', ']'])
    };
    if !is_valid_host {
        return Err(format!("ProxyInfoData: Invalid proxy server host: \"{host}\""));
    }

    let Some(port) = parse_int(proxy_data.get("port")) else {
        return Err("ProxyInfoData: Invalid proxy server port: \"NaN\"".to_owned());
    };
    let Some(port) = u16::try_from(port).ok().filter(|port| *port != 0) else {
        return Err(format!(
            "ProxyInfoData: Proxy server port {port} outside range 1 to 65535"
        ));
    };

    let username = optional_string(proxy_data, "username", "proxy server username")?;
    let password = optional_string(proxy_data, "password", "proxy server password")?;
    let proxy_dns = match proxy_data.get("proxyDNS") {
        None => false,
        Some(Value::Bool(true)) if !is_socks => {
            return Err("ProxyInfoData: proxyDNS can only be true for SOCKS proxy servers".to_owned());
        }
        Some(Value::Bool(proxy_dns)) => *proxy_dns,
        value => return Err(format!("ProxyInfoData: Invalid proxyDNS value: \"{}\"", shown(value))),
    };
    // FIXME: Skip a proxy that cannot be reached for this many seconds.
    if let Some(timeout) = proxy_data.get("failoverTimeout")
        && timeout.as_i64().is_none_or(|timeout| timeout < 1)
    {
        return Err(format!(
            "ProxyInfoData: Invalid failover timeout: \"{}\"",
            shown(Some(timeout))
        ));
    }
    let authorization_header = optional_string(
        proxy_data,
        "proxyAuthorizationHeader",
        "proxy server authorization header",
    )?;
    if authorization_header.is_some() && is_socks {
        return Err(
            "ProxyInfoData: ProxyAuthorizationHeader requires type \"https\" or \"http\" or \"masque\"".to_owned(),
        );
    }
    let connection_isolation_key =
        optional_string(proxy_data, "connectionIsolationKey", "proxy connection isolation key")?;

    // INTEROP: Only SOCKS proxies take the user name and the password, as in other browsers. The others get them with the
    //          header.
    // FIXME: Let webRequest.onAuthRequired answer the other proxies, too.
    let mut userinfo = Vec::new();
    if is_socks && (username.is_some() || password.is_some()) {
        append_userinfo(&mut userinfo, username.as_deref().unwrap_or_default());
        userinfo.push(b':');
        append_userinfo(&mut userinfo, password.as_deref().unwrap_or_default());
    }
    let kind = match (proxy_type.as_str(), proxy_dns) {
        ("https", _) => ProxyType::Https,
        ("socks", false) => ProxyType::Socks5,
        ("socks", true) => ProxyType::Socks5Hostname,
        ("socks4", false) => ProxyType::Socks4,
        ("socks4", true) => ProxyType::Socks4a,
        _ => ProxyType::Http,
    };
    Ok(Some(ProxyInfo {
        proxy: Proxy {
            kind,
            host: host.into_bytes(),
            port,
            userinfo,
        },
        authorization_header,
        connection_isolation_key,
    }))
}

/// Reads what a listener of proxy.onRequest answered with: a proxy, or a list of them to try in order. An answer that
/// is not valid is an error, which proxy.onError tells the extension of.
/// NB: A listener that answers with undefined has no answer, which its page tells apart from null.
pub fn parse_answer(answer: &Value) -> Result<ProxyAnswer, String> {
    let list = match answer {
        Value::Null => {
            return Ok(ProxyAnswer {
                proxies: Vec::new(),
                fallback: Fallback::Direct,
            });
        }
        Value::Array(list) => list.as_slice(),
        Value::Object(_) => std::slice::from_ref(answer),
        _ => return Err("ProxyInfoData: proxyData must be an object or array of objects".to_owned()),
    };
    let mut proxies = Vec::new();
    for entry in list {
        let proxy_data = match entry {
            Value::Null => {
                return Ok(ProxyAnswer {
                    proxies,
                    fallback: Fallback::Direct,
                });
            }
            Value::Object(proxy_data) => proxy_data,
            _ => return Err("ProxyInfoData: Invalid proxy server type: \"undefined\"".to_owned()),
        };
        match parse_proxy(proxy_data)? {
            Some(proxy) if proxies.len() < MAX_PROXIES => proxies.push(proxy),
            Some(_) => {}
            // INTEROP: As in other browsers, "direct" stands for what the request would use without the listener.
            None => {
                return Ok(ProxyAnswer {
                    proxies,
                    fallback: Fallback::DefaultProxyOrDirect,
                });
            }
        }
    }
    Ok(ProxyAnswer {
        proxies,
        fallback: Fallback::DefaultProxy,
    })
}
