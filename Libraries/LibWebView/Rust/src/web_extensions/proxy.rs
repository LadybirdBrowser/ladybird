/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The proxies that the listeners of proxy.onRequest answer with, and those that proxy.settings sets.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy/onRequest

use libhttp_rust::proxy::{Proxy, ProxyConfiguration, ProxyType};
use serde_json::{Map, Value, json};

use super::parse_url;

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

/// The value of proxy.settings while no extension sets it.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy/settings
pub fn default_settings() -> Value {
    json!({
        "proxyType": "system",
        "autoConfigUrl": "",
        "autoLogin": false,
        "proxyDNS": true,
        "httpProxyAll": false,
        "socksVersion": 5,
        "passthrough": "",
        "http": "",
        "ssl": "",
        "socks": "",
    })
}

/// The host and the port of a proxy, as "host" or "host:port", if they are valid. The host is as URLs serialize it.
fn parse_host_and_port(string: &str, default_port: u16) -> Option<(String, u16)> {
    let url = parse_url(&format!("http://{string}/"))?;
    if url.as_str().contains('@') || url.serialize_path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let host = url.serialized_host()?.to_owned();
    // NB: The URL leaves out port 80, which is not the default port of every proxy.
    let port = match string.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => port.parse().ok()?,
        _ => default_port,
    };
    (!host.is_empty() && port != 0).then_some((host, port))
}

const PROXY_KEYS: [(&str, u16); 3] = [("http", 80), ("ssl", 443), ("socks", 1080)];

/// The longest list of hosts that go without a proxy.
const MAX_PASSTHROUGH_LENGTH: usize = 2 * 1024;

fn passthrough_entries(passthrough: &str) -> impl Iterator<Item = &str> {
    passthrough
        .split([',', ' ', '\t', '\r', '\n'])
        .filter(|entry| !entry.is_empty())
}

/// Checks the value that an extension gives proxy.settings, and gives the one to keep, which has each property.
pub fn parse_settings(value: &Value) -> Result<Value, String> {
    let Value::Object(given) = value else {
        return Err("The value is not an object".to_owned());
    };
    let mut settings = default_settings();
    let invalid = |key: &str, value: &Value| format!("{} is not a valid value for {key}.", shown(Some(value)));
    let given = |key: &str| given.get(key).filter(|value| !value.is_null());

    if let Some(proxy_type) = given("proxyType") {
        match proxy_type.as_str() {
            Some("none" | "system" | "manual") => settings["proxyType"] = proxy_type.clone(),
            // FIXME: Support proxy auto-configuration files.
            Some(name @ ("autoDetect" | "autoConfig")) => {
                return Err(format!("The browser does not support the proxyType {name}."));
            }
            _ => return Err(invalid("proxyType", proxy_type)),
        }
    }
    if let Some(version) = given("socksVersion") {
        if !matches!(version.as_u64(), Some(4 | 5)) {
            return Err(invalid("socksVersion", version));
        }
        settings["socksVersion"] = version.clone();
        // NB: The proxy looks up the hosts by default, unless it is of a version that may not be able to.
        settings["proxyDNS"] = json!(version.as_u64() == Some(5));
    }
    for key in ["autoLogin", "proxyDNS", "httpProxyAll"] {
        if let Some(value) = given(key) {
            if !value.is_boolean() {
                return Err(invalid(key, value));
            }
            settings[key] = value.clone();
        }
    }
    if given("respectBeConservative").is_some_and(|value| *value != Value::Bool(true)) {
        return Err("respectBeConservative can be set by privileged extensions only.".to_owned());
    }
    if let Some(url) = given("autoConfigUrl") {
        match url.as_str() {
            Some(string) if string.is_empty() || (string.len() <= MAX_STRING_LENGTH && parse_url(string).is_some()) => {
                settings["autoConfigUrl"] = url.clone();
            }
            _ => return Err(invalid("autoConfigUrl", url)),
        }
    }
    for (key, default_port) in PROXY_KEYS {
        let Some(value) = given(key) else { continue };
        let string = value.as_str().ok_or_else(|| invalid(key, value))?;
        // INTEROP: A whole URL is taken for its host and port, as in other browsers.
        let host_and_port = match string.split_once("://") {
            Some((_, rest)) => rest.split(['/', '?', '#']).next().unwrap_or_default(),
            None => string,
        };
        if string.len() > MAX_STRING_LENGTH
            || (!string.is_empty() && parse_host_and_port(host_and_port, default_port).is_none())
        {
            return Err(invalid(key, value));
        }
        settings[key] = json!(host_and_port);
    }
    if settings["httpProxyAll"] == Value::Bool(true) {
        settings["ssl"] = settings["http"].clone();
    }
    if let Some(passthrough) = given("passthrough") {
        let entries = passthrough
            .as_str()
            .filter(|passthrough| passthrough.len() <= MAX_PASSTHROUGH_LENGTH)
            .ok_or_else(|| invalid("passthrough", passthrough))?;
        // FIXME: Support entries with a port.
        for entry in passthrough_entries(entries) {
            // NB: An IPv6 address has colons of its own, and brackets around it if a port follows.
            let has_port = match entry.rsplit_once(']') {
                Some((_, rest)) => rest.starts_with(':'),
                None => entry
                    .split_once(':')
                    .is_some_and(|(_, port)| !port.is_empty() && !port.contains(':')),
            };
            if has_port {
                return Err(format!(
                    "The browser does not support the port of {entry} in passthrough."
                ));
            }
        }
        settings["passthrough"] = passthrough.clone();
    }
    Ok(settings)
}

/// The proxy configuration that the settings, which parse_settings() gave, stand for, or none for that of the browser.
pub fn configuration_of(settings: &Value) -> Option<ProxyConfiguration> {
    match settings["proxyType"].as_str() {
        Some("none") => return Some(ProxyConfiguration::default()),
        Some("manual") => {}
        _ => return None,
    }
    let socks_type = match (
        settings["socksVersion"].as_u64(),
        settings["proxyDNS"] == Value::Bool(true),
    ) {
        (Some(4), false) => ProxyType::Socks4,
        (Some(4), true) => ProxyType::Socks4a,
        (_, false) => ProxyType::Socks5,
        (_, true) => ProxyType::Socks5Hostname,
    };
    let [http, ssl, socks] = PROXY_KEYS.map(|(key, default_port)| {
        let (host, port) = parse_host_and_port(settings[key].as_str()?, default_port)?;
        Some(Proxy {
            kind: if key == "socks" { socks_type } else { ProxyType::Http },
            host: host.trim_matches(['[', ']']).as_bytes().to_vec(),
            port,
            userinfo: Vec::new(),
        })
    });
    // INTEROP: As in other browsers, ".example.com" and "*.example.com" leave out the domain itself, and "*" alone names
    //          no host.
    let no_proxy = passthrough_entries(settings["passthrough"].as_str().unwrap_or_default())
        .map(|entry| entry.strip_prefix('*').unwrap_or(entry))
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let entry = entry.replace(['[', ']'], "").to_ascii_lowercase();
            if entry.starts_with('.') {
                format!("*{entry}").into_bytes()
            } else {
                entry.into_bytes()
            }
        })
        .collect();
    // NB: The port that a proxy without one has depends on its setting, and this is the HTTP proxy for both.
    let ssl = if settings["httpProxyAll"] == Value::Bool(true) {
        http.clone()
    } else {
        ssl
    };
    Some(ProxyConfiguration {
        http_proxy: http.or_else(|| socks.clone()),
        https_proxy: ssl.or(socks),
        no_proxy,
    })
}
