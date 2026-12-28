/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod blob_url_entry;
pub mod form_urlencoded;
mod host;
mod idna;
mod input;
mod parser;
mod percent_encoding;
mod scan;
mod scheme;
mod serialize;
mod storage;
#[cfg(test)]
mod tests;
mod types;

use crate::origin::Host;

pub use self::blob_url_entry::{BlobUrlEntry, BlobUrlEntrySlot};
pub(crate) use self::host::parse_host_into;
pub use self::input::UrlInput;
pub use self::parser::{is_double_dot_path_segment, is_single_dot_path_segment};
pub use self::percent_encoding::percent_decode_bytes;
pub use self::percent_encoding::utf8_percent_encode_utf16_with_component_set;
pub use self::scheme::SchemeType;
pub use self::scheme::default_port_for_scheme;
pub(crate) use self::scheme::is_special_scheme;
pub(crate) use self::scheme::special_schemes;
pub use self::scheme::{ExtensionFlavor, is_extension_scheme, is_url_scheme_string};
pub(crate) use self::serialize::serialize_port;
pub use self::storage::UrlStorage;
pub use self::types::ExcludeFragment;
pub use self::types::HostKind;
pub use self::types::ParsedUrl;
pub use self::types::State;
pub use self::types::URL_OFFSET_NONE;
pub use self::types::Url;
pub use self::types::UrlComponents;
pub use self::types::UrlPart;
pub use self::types::UrlRef;

#[derive(Debug, Default)]
pub struct BasicParseOptions<'a> {
    base_url: Option<UrlRef<'a>>,
    encoding: Option<&'a str>,
}

impl<'a> BasicParseOptions<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn base_url(mut self, base_url: impl Into<UrlRef<'a>>) -> Self {
        self.base_url = Some(base_url.into());
        self
    }

    pub fn encoding(mut self, encoding: impl Into<Option<&'a str>>) -> Self {
        self.encoding = encoding.into();
        self
    }
}

// https://url.spec.whatwg.org/#concept-basic-url-parser
#[inline]
pub fn basic_parse<'a>(input: impl Into<UrlInput<'a>>, options: BasicParseOptions<'_>) -> Option<Url> {
    basic_parse_cow(input, options).map(ParsedUrl::into_owned)
}

/// Parse without copying input that is already in its serialized form. Useful for temporary
/// URLs, e.g. a base URL or a URL passed directly to a consumer that makes its own copy.
#[inline]
pub fn basic_parse_cow<'a>(input: impl Into<UrlInput<'a>>, options: BasicParseOptions<'_>) -> Option<ParsedUrl<'a>> {
    parser::basic_parse(input.into(), options.base_url, options.encoding)
}

// https://url.spec.whatwg.org/#concept-host-parser
pub fn parse_host<'a>(input: impl Into<UrlInput<'a>>) -> Option<Host> {
    let mut serialization = String::new();
    let kind = parse_host_into(input.into(), false, &mut serialization)?;
    Some(Host { kind, serialization })
}

// https://url.spec.whatwg.org/#string-utf-8-percent-encode
// To UTF-8 percent-encode a scalar value string input using a percentEncodeSet, return the result of running percent-encode after encoding with UTF-8, input, and percentEncodeSet.
// NB: This is that, with the path percent-encode set.
pub fn utf8_percent_encode_path<'a>(input: impl Into<UrlInput<'a>>) -> String {
    let mut output = String::new();
    percent_encoding::percent_encode_input_into(
        input.into(),
        percent_encoding::PercentEncodeSet::Path,
        false,
        &mut output,
    );
    output
}

pub fn create_with_data(mime_type: &str, payload: &str, is_base64: bool) -> Url {
    let mut builder = String::from(mime_type);
    if is_base64 {
        builder.push_str(";base64");
    }
    builder.push(',');
    builder.push_str(payload);
    let mut url = String::from("data:");
    percent_encoding::percent_encode_input_into(
        UrlInput::from(builder.as_str()),
        percent_encoding::PercentEncodeSet::Path,
        false,
        &mut url,
    );
    basic_parse(url.as_str(), BasicParseOptions::new()).expect("a data: URL parses")
}

// https://url.spec.whatwg.org/#concept-basic-url-parser
pub fn basic_parse_with_state_override<'a, Slot>(
    input: impl Into<UrlInput<'a>>,
    url: &mut Url<String, Slot>,
    state_override: State,
    encoding: Option<&str>,
) -> bool {
    parser::basic_parse_with_state_override(input.into(), url, state_override, encoding)
}
