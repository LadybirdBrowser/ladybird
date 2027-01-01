/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The proxies that requests go through.

use std::net::{Ipv4Addr, Ipv6Addr};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyType {
    Http,
    Https,
    Socks4,
    Socks4a,
    Socks5,
    Socks5Hostname,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proxy {
    pub kind: ProxyType,
    /// A name or an address. An IPv6 address has no brackets.
    pub host: Vec<u8>,
    pub port: u16,
    pub userinfo: Vec<u8>,
}

impl Proxy {
    /// Whether the proxy looks up the names of the hosts that requests go to, so that nothing else has to.
    pub fn resolves_hostnames(&self) -> bool {
        match self.kind {
            ProxyType::Http | ProxyType::Https | ProxyType::Socks4a | ProxyType::Socks5Hostname => true,
            ProxyType::Socks4 | ProxyType::Socks5 => false,
        }
    }

    /// For CURLOPT_PROXY.
    pub fn to_curl_url(&self) -> Vec<u8> {
        let scheme = match self.kind {
            ProxyType::Http => "http",
            ProxyType::Https => "https",
            ProxyType::Socks4 => "socks4",
            ProxyType::Socks4a => "socks4a",
            ProxyType::Socks5 => "socks5",
            ProxyType::Socks5Hostname => "socks5h",
        };

        let mut url = format!("{scheme}://").into_bytes();
        if !self.userinfo.is_empty() {
            url.extend_from_slice(&self.userinfo);
            url.push(b'@');
        }
        if self.host.contains(&b':') {
            url.push(b'[');
            url.extend_from_slice(&self.host);
            url.push(b']');
        } else {
            url.extend_from_slice(&self.host);
        }
        url.extend_from_slice(format!(":{}", self.port).as_bytes());
        url
    }
}

/// The proxies to use for each kind of URL, and the hosts to use none for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyConfiguration {
    pub http_proxy: Option<Proxy>,
    pub https_proxy: Option<Proxy>,
    /// Lowercase entries, each "*", "<local>", a name, an address or a CIDR range.
    pub no_proxy: Vec<Vec<u8>>,
}

fn split_prefix_length(entry: &str, maximum_prefix_length: u32) -> Option<(&str, u32)> {
    match entry.split_once('/') {
        Some((network, length)) => {
            if length.is_empty() || !length.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let length = length.parse().ok().filter(|&length| length <= maximum_prefix_length)?;
            Some((network, length))
        }
        None => Some((entry, maximum_prefix_length)),
    }
}

fn ipv4_address_matches(address: Ipv4Addr, entry: &str) -> bool {
    let Some((network, prefix_length)) = split_prefix_length(entry, 32) else {
        return false;
    };
    let Ok(network_address) = network.parse::<Ipv4Addr>() else {
        return false;
    };
    let mask = if prefix_length == 0 {
        0
    } else {
        u32::MAX << (32 - prefix_length)
    };
    u32::from(address) & mask == u32::from(network_address) & mask
}

fn ipv6_address_matches(address: Ipv6Addr, entry: &str) -> bool {
    let Some((network, prefix_length)) = split_prefix_length(entry, 128) else {
        return false;
    };
    let network = network
        .strip_prefix('[')
        .and_then(|network| network.strip_suffix(']'))
        .unwrap_or(network);
    let Ok(network_address) = network.parse::<Ipv6Addr>() else {
        return false;
    };
    let mask = if prefix_length == 0 {
        0
    } else {
        u128::MAX << (128 - prefix_length)
    };
    u128::from(address) & mask == u128::from(network_address) & mask
}

/// Whether a serialized host is the user's own computer, which a proxy would take to mean itself.
pub fn is_loopback(host: &str) -> bool {
    if let Some(address) = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')) {
        return address.parse::<Ipv6Addr>().is_ok_and(|address| address.is_loopback());
    }
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return address.is_loopback();
    }
    let name = host.strip_suffix('.').unwrap_or(host);
    let last_label = name.rsplit('.').next().unwrap_or(name);
    last_label.eq_ignore_ascii_case("localhost")
}

impl ProxyConfiguration {
    pub fn is_empty(&self) -> bool {
        self.http_proxy.is_none() && self.https_proxy.is_none()
    }

    /// The proxy for a URL with the given scheme and serialized host, if it goes through one.
    pub fn proxy_for(&self, scheme: &str, host: Option<&str>) -> Option<&Proxy> {
        let proxy = match scheme {
            "http" | "ws" => &self.http_proxy,
            "https" | "wss" => &self.https_proxy,
            _ => return None,
        };
        let proxy = proxy.as_ref()?;
        let host = host?;
        if is_loopback(host) || self.is_excluded(host) {
            return None;
        }
        Some(proxy)
    }

    // Matches the host the way libcurl matches NO_PROXY: "*" excludes every host, an address or CIDR range excludes the
    // addresses in it, and a name excludes itself and every name below it. Extensions also use "<local>", which excludes
    // the names without a dot, and "*.example.com", which excludes the names below that one.
    fn is_excluded(&self, host: &str) -> bool {
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        let host = host.strip_suffix('.').unwrap_or(host);

        let ipv4_address = host.parse::<Ipv4Addr>().ok();
        let ipv6_address = if ipv4_address.is_some() {
            None
        } else {
            host.parse::<Ipv6Addr>().ok()
        };

        for entry in &self.no_proxy {
            if entry == b"*" {
                return true;
            }
            let Ok(entry) = std::str::from_utf8(entry) else {
                continue;
            };

            if let Some(address) = ipv4_address {
                if ipv4_address_matches(address, entry) {
                    return true;
                }
                continue;
            }
            if let Some(address) = ipv6_address {
                if ipv6_address_matches(address, entry) {
                    return true;
                }
                continue;
            }

            if entry == "<local>" && !host.contains('.') {
                return true;
            }

            let subdomains_of = entry.strip_prefix("*.");
            let name = subdomains_of.or_else(|| entry.strip_prefix('.')).unwrap_or(entry);
            let name = name.strip_suffix('.').unwrap_or(name);
            if name.is_empty() {
                continue;
            }

            if subdomains_of.is_none() && host.eq_ignore_ascii_case(name) {
                return true;
            }
            let (host, name) = (host.as_bytes(), name.as_bytes());
            if host.len() > name.len()
                && host[host.len() - name.len() - 1] == b'.'
                && host[host.len() - name.len()..].eq_ignore_ascii_case(name)
            {
                return true;
            }
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy(kind: ProxyType, host: &str, port: u16) -> Proxy {
        Proxy {
            kind,
            host: host.as_bytes().to_vec(),
            port,
            userinfo: Vec::new(),
        }
    }

    fn configuration(no_proxy: &[&str]) -> ProxyConfiguration {
        ProxyConfiguration {
            http_proxy: Some(proxy(ProxyType::Http, "proxy.example", 8080)),
            https_proxy: Some(proxy(ProxyType::Socks5, "::1", 1080)),
            no_proxy: no_proxy.iter().map(|entry| entry.as_bytes().to_vec()).collect(),
        }
    }

    #[test]
    fn curl_urls() {
        assert_eq!(
            proxy(ProxyType::Http, "proxy.example", 8080).to_curl_url(),
            b"http://proxy.example:8080"
        );
        assert_eq!(
            proxy(ProxyType::Socks5Hostname, "::1", 1080).to_curl_url(),
            b"socks5h://[::1]:1080"
        );

        let mut with_userinfo = proxy(ProxyType::Https, "proxy.example", 443);
        with_userinfo.userinfo = b"user:secret".to_vec();
        assert_eq!(with_userinfo.to_curl_url(), b"https://user:secret@proxy.example:443");
    }

    #[test]
    fn proxies_by_scheme() {
        let configuration = configuration(&[]);
        assert_eq!(
            configuration.proxy_for("http", Some("a.example")),
            configuration.http_proxy.as_ref()
        );
        assert_eq!(
            configuration.proxy_for("ws", Some("a.example")),
            configuration.http_proxy.as_ref()
        );
        assert_eq!(
            configuration.proxy_for("wss", Some("a.example")),
            configuration.https_proxy.as_ref()
        );
        assert_eq!(configuration.proxy_for("ftp", Some("a.example")), None);
        assert_eq!(configuration.proxy_for("http", None), None);
    }

    #[test]
    fn excluded_hosts() {
        let with_exclusions = configuration(&[".example.com", "localhost.", "10.0.0.0/8", "fe80::/10", "192.168.1.5"]);
        let is_proxied = |host| with_exclusions.proxy_for("http", Some(host)).is_some();

        assert!(!is_proxied("example.com"));
        assert!(!is_proxied("WWW.Example.com."));
        assert!(is_proxied("notexample.com"));
        assert!(!is_proxied("localhost"));
        assert!(!is_proxied("10.20.30.40"));
        assert!(is_proxied("11.0.0.1"));
        assert!(!is_proxied("192.168.1.5"));
        assert!(is_proxied("192.168.1.6"));
        assert!(!is_proxied("[fe80::1]"));
        assert!(is_proxied("[2001:db8::1]"));

        assert!(configuration(&["*"]).proxy_for("https", Some("a.example")).is_none());
    }

    #[test]
    fn loopback_hosts() {
        let configuration = configuration(&[]);
        for host in [
            "localhost",
            "LOCALHOST.",
            "a.localhost",
            "127.0.0.1",
            "127.255.255.255",
            "[::1]",
        ] {
            for scheme in ["http", "https", "ws", "wss"] {
                assert_eq!(configuration.proxy_for(scheme, Some(host)), None, "{scheme}://{host}");
            }
        }
        for host in [
            "notlocalhost",
            "localhost.example",
            "126.0.0.1",
            "128.0.0.1",
            "0.0.0.0",
            "[::2]",
        ] {
            assert!(configuration.proxy_for("http", Some(host)).is_some(), "{host}");
        }
    }
}
