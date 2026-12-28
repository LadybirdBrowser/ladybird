/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SchemeType {
    #[default]
    NotSpecial,
    Ftp,
    File,
    Http,
    Https,
    Ws,
    Wss,
}

impl SchemeType {
    #[inline]
    pub(super) fn authority_prefix(self) -> Option<&'static str> {
        match self {
            Self::Ftp => Some("ftp://"),
            Self::File => Some("file://"),
            Self::Http => Some("http://"),
            Self::Https => Some("https://"),
            Self::Ws => Some("ws://"),
            Self::Wss => Some("wss://"),
            Self::NotSpecial => None,
        }
    }

    #[inline]
    pub(crate) fn from_scheme(scheme: &str) -> Self {
        match scheme {
            "ftp" => Self::Ftp,
            "file" => Self::File,
            "http" => Self::Http,
            "https" => Self::Https,
            "ws" => Self::Ws,
            "wss" => Self::Wss,
            _ => Self::NotSpecial,
        }
    }

    // https://url.spec.whatwg.org/#is-special
    pub(crate) fn is_special(self) -> bool {
        self != Self::NotSpecial
    }

    // https://url.spec.whatwg.org/#default-port
    pub(crate) fn default_port(self) -> Option<u16> {
        match self {
            Self::Ftp => Some(21),
            Self::Http | Self::Ws => Some(80),
            Self::Https | Self::Wss => Some(443),
            Self::File | Self::NotSpecial => None,
        }
    }
}

/// The kind of a WebExtension, which decides the scheme of the URLs that it serves its files under, as
/// <scheme>://<extension UUID>/<path>. None of these schemes is special.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtensionFlavor {
    /// An extension in the format of Firefox, whose files are moz-extension: URLs.
    Firefox,
    // FIXME: Add the flavor of extensions in the format of Chrome, whose files are chrome-extension: URLs, once the
    //        browser loads them. The Hub then has to check that the scheme of a document's origin is that of the
    //        extension that the host of the origin names, wherever it finds an extension by the UUID of a document.
}

impl ExtensionFlavor {
    const ALL: [Self; 1] = [Self::Firefox];

    /// The scheme of the URLs of the extensions of the flavor. This is the one place that names these schemes: all
    /// other code finds them through this function.
    pub const fn scheme(self) -> &'static str {
        match self {
            Self::Firefox => "moz-extension",
        }
    }

    /// The flavor whose extensions have URLs of the scheme, if any.
    pub fn of_scheme(scheme: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|flavor| flavor.scheme() == scheme)
    }
}

/// Whether the scheme is that of the URLs of WebExtensions of some flavor.
pub fn is_extension_scheme(scheme: &str) -> bool {
    ExtensionFlavor::of_scheme(scheme).is_some()
}

// https://url.spec.whatwg.org/#url-scheme-string
pub fn is_url_scheme_string(input: &str) -> bool {
    // A URL-scheme string must be one ASCII alpha, followed by zero or more of ASCII alphanumeric, U+002B (+),
    // U+002D (-), and U+002E (.).
    let mut bytes = input.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

// https://url.spec.whatwg.org/#special-scheme
pub(crate) fn special_schemes() -> &'static [&'static str] {
    &["ftp", "file", "http", "https", "ws", "wss"]
}

// https://url.spec.whatwg.org/#is-special
pub(crate) fn is_special_scheme(scheme: &[u8]) -> bool {
    special_schemes()
        .iter()
        .any(|special_scheme| scheme == special_scheme.as_bytes())
}

// https://url.spec.whatwg.org/#default-port
pub fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    SchemeType::from_scheme(scheme).default_port()
}
