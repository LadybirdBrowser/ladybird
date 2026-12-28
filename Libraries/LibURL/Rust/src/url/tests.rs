/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

fn parse(input: &str) -> Url {
    basic_parse(input, BasicParseOptions::new()).unwrap()
}

#[test]
fn serialized_url_parts() {
    let url = parse("https://a:b@host:8080/a%20b?q#f");
    for (part, expected) in [
        (UrlPart::Protocol, "https:"),
        (UrlPart::Username, "a"),
        (UrlPart::Password, "b"),
        (UrlPart::Host, "host:8080"),
        (UrlPart::Hostname, "host"),
        (UrlPart::Port, "8080"),
        (UrlPart::Pathname, "/a%20b"),
        (UrlPart::Search, "?q"),
        (UrlPart::Hash, "#f"),
    ] {
        assert_eq!(url.part(part), expected.as_bytes());
    }
    assert_eq!(
        url.serialize_bytes(ExcludeFragment::Yes),
        b"https://a:b@host:8080/a%20b?q"
    );
    for input in ["https://host/", "https://host/?#", "data:,x?#", "custom:/a"] {
        let url = parse(input);
        for part in [
            UrlPart::Username,
            UrlPart::Password,
            UrlPart::Port,
            UrlPart::Search,
            UrlPart::Hash,
        ] {
            assert!(url.part(part).is_empty(), "{input}");
        }
    }
}
