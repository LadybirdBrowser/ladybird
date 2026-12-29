/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether two requests send the same header fields, as far as a response varies on them.

use libhttp_rust::cache::normalize_request_vary_header_values;
use libhttp_rust::header_list::HeaderList;

/// The header fields that a request sends, as far as they can differ from those of another request of the same document
/// that has the same preload key.
pub(crate) struct RequestFields(pub(super) HeaderList);

impl RequestFields {
    /// Whether a request with these fields and one with `other` send the same field for each of the lowercase `names`.
    pub(super) fn match_for(&self, other: &Self, names: &[Vec<u8>]) -> bool {
        let is_alike = |name: &[u8]| {
            normalize_request_vary_header_values(name, &self.0) == normalize_request_vary_header_values(name, &other.0)
        };
        names.iter().all(|name| {
            match name.as_slice() {
                // NB: What these hold is not known here: RequestServer has the authentication entries, and the cache
                //     mode of a request can depend on whether its document is still loading.
                b"authorization" | b"cache-control" | b"pragma" => false,
                // NB: The client hints tell what the user agent does.
                name if name.starts_with(b"sec-ch-") => is_alike(b"user-agent") && is_alike(name),
                // NB: Any other field that neither has here is one that both send alike, such as Accept-Encoding and
                //     Origin, or that neither sends, such as those of a CORS preflight.
                name => is_alike(name),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use libhttp_rust::header::Header;

    use super::*;

    fn fields(fields: &[(&str, &str)]) -> RequestFields {
        let mut headers = HeaderList::new();
        for (name, value) in fields {
            headers.append(Header::new(*name, *value));
        }
        RequestFields(headers)
    }

    #[test]
    fn matches_the_fields_that_a_response_varies_on() {
        let speculative = fields(&[
            ("Referer", "https://a.example/"),
            ("User-Agent", "Agent/1.0"),
            ("Accept-Language", "en,de"),
        ]);
        let consumer = fields(&[
            ("Referer", "https://a.example/changed"),
            ("User-Agent", "Agent/1.0"),
            ("Accept-Language", "de, en"),
        ]);
        let matches = |names: &[&str]| {
            let names: Vec<Vec<u8>> = names.iter().map(|name| name.as_bytes().to_vec()).collect();
            consumer.match_for(&speculative, &names)
        };

        assert!(matches(&[]));
        assert!(matches(&["accept-encoding", "origin", "user-agent"]));
        assert!(matches(&["accept-language", "sec-ch-ua", "sec-fetch-site"]));
        assert!(matches(&["access-control-request-headers"]));
        assert!(!matches(&["referer"]));
        assert!(!matches(&["origin", "referer"]));
        assert!(!matches(&["authorization"]));
        assert!(!matches(&["cache-control"]));
    }

    #[test]
    fn client_hints_differ_as_the_user_agent_does() {
        let speculative = fields(&[("User-Agent", "Agent/1.0")]);
        let consumer = fields(&[("User-Agent", "Agent/2.0")]);

        assert!(!consumer.match_for(&speculative, &[b"sec-ch-ua".to_vec()]));
    }
}
