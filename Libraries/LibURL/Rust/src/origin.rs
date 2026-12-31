/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::borrow::Cow;
use std::ffi::c_void;

use crate::url::{
    BasicParseOptions, BlobUrlEntrySlot, HostKind, SchemeType, Url, basic_parse, is_extension_scheme, serialize_port,
};

unsafe extern "C" {
    // NB: LibWeb's library links its own copy of this crate, so process-wide state lives in LibURL's C++.
    fn url_rust_file_scheme_urls_have_tuple_origins() -> bool;

    fn url_rust_registrable_domain(
        domain: *const u8,
        domain_length: usize,
        ctx: *mut c_void,
        on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    );
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Host {
    pub kind: HostKind,
    pub serialization: String,
}

impl Host {
    // https://url.spec.whatwg.org/#host-registrable-domain
    pub fn registrable_domain(&self) -> Option<String> {
        if self.kind != HostKind::Domain || self.serialization.is_empty() {
            return None;
        }

        unsafe extern "C" fn on_success(ctx: *mut c_void, data: *const u8, length: usize) {
            // SAFETY: ctx is the Option<String> below, and LibURL passes an ASCII string.
            let result = unsafe { &mut *ctx.cast::<Option<String>>() };
            let bytes = unsafe { ak::slice_from_raw_parts(data, length) };
            *result = Some(String::from_utf8(bytes.to_vec()).expect("a registrable domain is ASCII"));
        }

        let mut result: Option<String> = None;
        // SAFETY: The domain and the result outlive the call.
        unsafe {
            url_rust_registrable_domain(
                self.serialization.as_ptr(),
                self.serialization.len(),
                (&raw mut result).cast(),
                on_success,
            );
        }
        result
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpaqueOriginKind {
    #[default]
    Standard,
    File,
    SandboxedFile,
}

pub type Nonce = [u8; 16];

// https://html.spec.whatwg.org/multipage/browsers.html#concept-origin-tuple
#[derive(Clone, Debug)]
pub struct Tuple {
    pub scheme: String,
    pub host: Host,
    pub port: Option<u16>,
    pub domain: Option<Host>,
}

// https://html.spec.whatwg.org/multipage/browsers.html#concept-origin
#[derive(Clone, Debug)]
pub enum Origin {
    // https://html.spec.whatwg.org/multipage/browsers.html#concept-origin-opaque
    Opaque {
        nonce: Nonce,
        kind: OpaqueOriginKind,
        // https://whatpr.org/html/13110/browsers.html#concept-origin-precursor
        precursor: Option<Tuple>,
    },
    // https://html.spec.whatwg.org/multipage/browsers.html#concept-origin-tuple
    Tuple {
        scheme: String,
        host: Host,
        port: Option<u16>,
        domain: Option<Host>,
    },
}

// https://html.spec.whatwg.org/multipage/browsers.html#site
enum Site<'a> {
    Opaque(&'a Nonce),
    SchemeAndHost(&'a str, Host),
}

impl Origin {
    pub fn new_opaque(kind: OpaqueOriginKind) -> Self {
        let mut nonce = Nonce::default();
        getrandom::fill(&mut nonce).expect("the platform CSPRNG fills buffers");

        // NB: The precursor of a file: URL's opaque origin is the tuple origin that the URL would otherwise have.
        let precursor = (kind == OpaqueOriginKind::File).then(|| Tuple {
            scheme: "file".to_owned(),
            host: empty_host(),
            port: None,
            domain: None,
        });

        Self::Opaque { nonce, kind, precursor }
    }

    fn new_tuple(scheme: &str, host: Host, port: Option<u16>) -> Self {
        Self::Tuple {
            scheme: scheme.to_owned(),
            host,
            port,
            domain: None,
        }
    }

    pub fn is_opaque(&self) -> bool {
        matches!(self, Self::Opaque { .. })
    }

    // https://html.spec.whatwg.org/multipage/origin.html#same-origin
    pub fn is_same_origin(&self, other: &Self) -> bool {
        match (self, other) {
            // 1. If A and B are the same opaque origin, then return true.
            (Self::Opaque { nonce: a, .. }, Self::Opaque { nonce: b, .. }) => a == b,
            // 2. If A and B are both tuple origins, their schemes and ports are identical, and their hosts are equal, then
            //    return true.
            (
                Self::Tuple {
                    scheme: scheme_a,
                    host: host_a,
                    port: port_a,
                    ..
                },
                Self::Tuple {
                    scheme: scheme_b,
                    host: host_b,
                    port: port_b,
                    ..
                },
            ) => scheme_a == scheme_b && port_a == port_b && host_a == host_b,
            // 3. Return false.
            _ => false,
        }
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#same-origin-domain
    pub fn is_same_origin_domain(&self, other: &Self) -> bool {
        match (self, other) {
            // 1. If A and B are the same opaque origin, then return true.
            (Self::Opaque { nonce: a, .. }, Self::Opaque { nonce: b, .. }) => a == b,
            // 2. If A and B are both tuple origins:
            (
                Self::Tuple {
                    scheme: scheme_a,
                    domain: domain_a,
                    ..
                },
                Self::Tuple {
                    scheme: scheme_b,
                    domain: domain_b,
                    ..
                },
            ) => match (domain_a, domain_b) {
                // 1. If A and B's schemes are identical, and their domains are identical and non-null, then return true.
                (Some(domain_a), Some(domain_b)) => scheme_a == scheme_b && domain_a == domain_b,
                // 2. Otherwise, if A and B are same origin and their domains are both null, return true.
                (None, None) => self.is_same_origin(other),
                _ => false,
            },
            // 3. Return false.
            _ => false,
        }
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#concept-origin-effective-domain
    pub fn effective_domain(&self) -> Option<&Host> {
        match self {
            // 1. If origin is an opaque origin, then return null.
            Self::Opaque { .. } => None,

            // 2. If origin's domain is non-null, then return origin's domain.
            Self::Tuple {
                domain: Some(domain), ..
            } => Some(domain),

            // 3. Return origin's host.
            Self::Tuple { host, .. } => Some(host),
        }
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#obtain-a-site
    fn site(&self) -> Site<'_> {
        match self {
            // 1. If origin is an opaque origin, then return origin.
            Self::Opaque { nonce, .. } => Site::Opaque(nonce),
            Self::Tuple { scheme, host, .. } => match host.registrable_domain() {
                // 2. If origin's host's registrable domain is null, then return (origin's scheme, origin's host).
                None => Site::SchemeAndHost(scheme, host.clone()),
                // 3. Return (origin's scheme, origin's host's registrable domain).
                Some(registrable_domain) => Site::SchemeAndHost(
                    scheme,
                    Host {
                        kind: HostKind::Domain,
                        serialization: registrable_domain,
                    },
                ),
            },
        }
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#same-site
    pub fn is_same_site(&self, other: &Self) -> bool {
        // 1. Let siteA be the result of obtaining a site given A.
        let site_a = self.site();

        // 2. Let siteB be the result of obtaining a site given B.
        let site_b = other.site();

        // 3. If siteA is same site with siteB, then return true.
        // 4. Return false.
        // https://html.spec.whatwg.org/multipage/browsers.html#concept-site-same-site
        match (site_a, site_b) {
            // 1. If A and B are the same opaque origin, then return true.
            (Site::Opaque(a), Site::Opaque(b)) => a == b,
            // 2. If A or B is an opaque origin, then return false.
            (Site::Opaque(_), _) | (_, Site::Opaque(_)) => false,
            // 3. If A's and B's scheme values are different, then return false.
            // 4. If A's and B's host values are not equal, then return false.
            // 5. Return true.
            (Site::SchemeAndHost(scheme_a, host_a), Site::SchemeAndHost(scheme_b, host_b)) => {
                scheme_a == scheme_b && host_a == host_b
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/origin.html#ascii-serialisation-of-an-origin
    pub fn serialize(&self) -> String {
        match self {
            // 1. If origin is an opaque origin, then return "null"
            Self::Opaque { .. } => "null".to_owned(),
            Self::Tuple { scheme, host, port, .. } => {
                // 2. Otherwise, let result be origin's scheme.
                let mut buffer = [0; 6];
                let port = port.map_or("", |port| serialize_port(port, &mut buffer));
                let mut result = String::with_capacity(scheme.len() + 3 + host.serialization.len() + port.len());
                result.push_str(scheme);

                // 3. Append "://" to result.
                result.push_str("://");

                // 4. Append origin's host, serialized, to result.
                result.push_str(&host.serialization);

                // 5. If origin's port is non-null, append a U+003A COLON character (:), and origin's port, serialized,
                //    to result.
                result.push_str(port);

                // 6. Return result
                result
            }
        }
    }
}

// Both origin algorithms use the same classification. Serializing an origin needs neither
// a fresh nonce for opaque origins nor copies of the components of a tuple origin.
enum UrlOrigin {
    Tuple,
    EmptyHost,
    Opaque(OpaqueOriginKind),
    Blob,
}

impl<Serialization: AsRef<str>, Slot: BlobUrlEntrySlot> Url<Serialization, Slot> {
    fn host(&self) -> Host {
        Host {
            kind: self.host_kind(),
            serialization: self.serialized_host().unwrap_or("").to_owned(),
        }
    }

    pub fn origin(&self) -> Origin {
        match self.origin_kind() {
            UrlOrigin::Tuple => Origin::new_tuple(self.scheme(), self.host(), self.port()),
            UrlOrigin::EmptyHost => Origin::new_tuple(self.scheme(), empty_host(), None),
            UrlOrigin::Opaque(kind) => Origin::new_opaque(kind),
            UrlOrigin::Blob => self.blob_origin(),
        }
    }

    /// The ASCII serialization of this URL’s origin. Most tuple origins are a prefix of the URL.
    #[inline]
    pub fn serialize_origin(&self) -> Cow<'_, str> {
        match self.origin_kind() {
            UrlOrigin::Tuple if self.host_kind() != HostKind::Null => {
                self.serialize_without_credentials(self.components.path_start)
            }
            UrlOrigin::Tuple | UrlOrigin::EmptyHost => Cow::Owned([self.scheme(), "://"].concat()),
            UrlOrigin::Opaque(_) => Cow::Borrowed("null"),
            UrlOrigin::Blob => Cow::Owned(self.blob_origin().serialize()),
        }
    }

    // https://url.spec.whatwg.org/#concept-url-origin
    #[inline]
    fn origin_kind(&self) -> UrlOrigin {
        match self.scheme_type() {
            // -> "blob"
            SchemeType::NotSpecial if self.scheme() == "blob" => UrlOrigin::Blob,
            // -> "ftp"
            // -> "http"
            // -> "https"
            // -> "ws"
            // -> "wss"
            // Return the tuple origin (url’s scheme, url’s host, url’s port, null).
            SchemeType::Ftp | SchemeType::Http | SchemeType::Https | SchemeType::Ws | SchemeType::Wss => {
                UrlOrigin::Tuple
            }
            // AD-HOC: resource:// URLs are internal browser resources; give them a shared tuple origin
            // so that same-origin checks pass between any two resource:// documents or worker scripts.
            SchemeType::NotSpecial if self.scheme() == "resource" => UrlOrigin::EmptyHost,
            // AD-HOC: A WebExtension's URL has the tuple origin of the extension, which the host of the URL names. A URL
            //         of the scheme with no such host, or with a port, is no extension's.
            SchemeType::NotSpecial if is_extension_scheme(self.scheme()) => {
                if self.host_kind() == HostKind::Opaque && !self.has_empty_host() && self.port().is_none() {
                    UrlOrigin::Tuple
                } else {
                    UrlOrigin::Opaque(OpaqueOriginKind::Standard)
                }
            }
            // -> "file"
            SchemeType::File => {
                // Unfortunate as it is, this is left as an exercise to the reader. When in doubt, return a new opaque origin.

                // Our implementation-defined behavior is to return an opaque origin for file:// URLs,
                // tagged explicitly as a "file" opaque origin rather than a fully anonymous one.
                //
                // This keeps file:// URLs opaque by default while still allowing downstream code to
                // identify and special-case them where needed - for example, to match cases where
                // other browsers treat a file:// origin as if it were a tuple origin.
                //
                // A process-wide flag can opt into tuple origins for file:// URLs instead. This is
                // intended for development/testing scenarios where web features requiring a non-opaque
                // origin (such as localStorage) need to work with file:// pages.
                // SAFETY: LibURL defines the function, which only reads a flag.
                if unsafe { url_rust_file_scheme_urls_have_tuple_origins() } {
                    return UrlOrigin::EmptyHost;
                }

                UrlOrigin::Opaque(OpaqueOriginKind::File)
            }
            // -> Otherwise
            // Return a new opaque origin.
            SchemeType::NotSpecial => UrlOrigin::Opaque(OpaqueOriginKind::Standard),
        }
    }

    fn blob_origin(&self) -> Origin {
        // 1. If url’s blob URL entry is non-null, then return url’s blob URL entry’s environment’s origin.
        if let Some(blob_url_entry) = self.blob_url_entry.entry() {
            return blob_url_entry.environment_origin();
        }

        // 2. Let pathURL be the result of parsing the result of URL path serializing url.
        let Some(path_url) = basic_parse(self.serialize_path(), BasicParseOptions::new()) else {
            // 3. If pathURL is failure, then return a new opaque origin.
            return Origin::new_opaque(OpaqueOriginKind::Standard);
        };

        // 4. If pathURL’s scheme is "http", "https", or "file", then return pathURL’s origin.
        // AD-HOC: So is the origin of a WebExtension's URL, since the extension's pages make blob: URLs too.
        if matches!(path_url.scheme(), "http" | "https" | "file") || is_extension_scheme(path_url.scheme()) {
            return path_url.origin();
        }

        // 5. Return a new opaque origin.
        Origin::new_opaque(OpaqueOriginKind::Standard)
    }
}

fn empty_host() -> Host {
    Host {
        kind: HostKind::Domain,
        serialization: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::url::{BlobUrlEntry, ExtensionFlavor};

    const EXTENSION_ID: &str = "0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51";

    fn origin_of(input: &str) -> Origin {
        basic_parse(input, BasicParseOptions::new())
            .unwrap_or_else(|| panic!("{input} parses"))
            .origin()
    }

    #[test]
    fn extension_urls_have_the_tuple_origin_of_their_host() {
        let origin = origin_of(&format!("moz-extension://{EXTENSION_ID}/pages/options.html?x#y"));
        assert!(!origin.is_opaque());
        assert_eq!(origin.serialize(), format!("moz-extension://{EXTENSION_ID}"));
        assert!(origin.is_same_origin(&origin_of(&format!("moz-extension://{EXTENSION_ID}/other.js"))));
        assert!(origin.is_same_origin(&origin_of(&format!("moz-extension://user:password@{EXTENSION_ID}/"))));
        assert!(!origin.is_same_origin(&origin_of(
            "moz-extension://8f1c0a4e-2b0d-4a8e-9e5b-3c7d1f0e6a29/other.js"
        )));
        assert!(!origin.is_same_origin(&origin_of(&format!("http://{EXTENSION_ID}/"))));
    }

    #[test]
    fn extension_url_hosts_are_not_case_folded() {
        // NB: The host of a URL of a scheme that is not special is opaque, so another case is another extension.
        let upper = EXTENSION_ID.to_ascii_uppercase();
        assert!(
            !origin_of(&format!("moz-extension://{upper}/"))
                .is_same_origin(&origin_of(&format!("moz-extension://{EXTENSION_ID}/")))
        );
    }

    #[test]
    fn extension_urls_that_name_no_extension_have_an_opaque_origin() {
        for input in [
            "moz-extension:///path",
            "moz-extension:path",
            "moz-extension:",
            "moz-extension://[::1]/",
            "moz-extension://0b4e6b7a-6c1e-4f43-a8cf-7a5e2f2c8a51:8080/",
            "MOZ-EXTENSION:",
        ] {
            assert!(origin_of(input).is_opaque(), "{input}");
        }
        // NB: The URL parser lowercases the scheme.
        assert!(!origin_of(&format!("MOZ-EXTENSION://{EXTENSION_ID}/")).is_opaque());
    }

    #[test]
    fn urls_of_schemes_that_no_flavor_has_are_no_extension_urls() {
        // NB: No extension that the browser loads has these schemes, so their URLs have the opaque origin of any
        //     other scheme that is not special.
        for scheme in ["ladybird-extension", "chrome-extension"] {
            assert!(!is_extension_scheme(scheme), "{scheme}");
            assert!(
                origin_of(&format!("{scheme}://{EXTENSION_ID}/")).is_opaque(),
                "{scheme}"
            );
            assert!(
                origin_of(&format!("blob:{scheme}://{EXTENSION_ID}/x")).is_opaque(),
                "{scheme}"
            );
        }
        assert_eq!(
            ExtensionFlavor::of_scheme("moz-extension"),
            Some(ExtensionFlavor::Firefox)
        );
        assert_eq!(ExtensionFlavor::Firefox.scheme(), "moz-extension");
    }

    #[test]
    fn blob_urls_of_extension_pages_have_the_extension_origin() {
        let origin = origin_of(&format!(
            "blob:moz-extension://{EXTENSION_ID}/5d6f4a3e-0000-4000-8000-000000000000"
        ));
        assert_eq!(origin.serialize(), format!("moz-extension://{EXTENSION_ID}"));
        assert!(origin_of("blob:moz-extension:///5d6f4a3e-0000-4000-8000-000000000000").is_opaque());
    }

    #[test]
    fn blob_urls_have_the_origin_of_the_environment_of_their_entry() {
        let environment_origin = origin_of("resource://ladybird/page.html");
        let mut url = basic_parse(
            "blob:resource:///5d6f4a3e-0000-4000-8000-000000000000",
            BasicParseOptions::new(),
        )
        .expect("the URL parses");
        assert!(url.origin().is_opaque());

        // SAFETY: The entry of a unit test is a live origin.
        url.blob_url_entry = unsafe { BlobUrlEntry::from_borrowed((&raw const environment_origin).cast()) };
        assert!(url.origin().is_same_origin(&environment_origin));
    }
}
