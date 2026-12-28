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

#[test]
fn serialize_origin_without_constructing_a_tuple() {
    for (input, expected) in [
        ("https://user:pass@host:8080/a?q#f", "https://host:8080"),
        ("http://[::1]:80/foo", "http://[::1]"),
        ("resource://some-host/path", "resource://"),
        ("blob:https://example.org/uuid", "https://example.org"),
        ("data:,x", "null"),
    ] {
        let url = parse(input);
        assert_eq!(url.serialize_origin(), expected);
        assert_eq!(url.origin().serialize(), expected);
    }
}

#[test]
fn percent_decoding_across_block_boundaries() {
    // Each escape can begin in either of the last two lanes. Invalid
    // escapes must not hide a valid escape starting at the next byte.
    for offset in 0..=64 {
        let prefix = "a".repeat(offset);
        let suffix = "z".repeat(64);
        let encoded = format!("{prefix}%2B+%%32%aF%00%2x%G9%%{suffix}%0");
        let mut expected = prefix.as_bytes().to_vec();
        expected.extend_from_slice(b"++%2\xaf\0%2x%G9%%");
        expected.extend_from_slice(suffix.as_bytes());
        expected.extend_from_slice(b"%0");
        assert_eq!(percent_decode_bytes(encoded.as_bytes()), expected);
        let data = format!("key={prefix}%2B+%%32%ff%2x%G9%%{suffix}%0");
        assert_eq!(
            form_urlencoded::parse(data.as_bytes()),
            [("key".to_owned(), format!("{prefix}+ %2\u{fffd}%2x%G9%%{suffix}%0"))]
        );
    }
}

#[test]
fn form_fields_across_block_boundaries() {
    for length in 0..=130 {
        let name = "n".repeat(length);
        let query = format!("&&{name}=one=two&&key&=+&&+=%2B&=&&a%26b=c%3Dd&&");
        let expected = [
            (name.as_str(), "one=two"),
            ("key", ""),
            ("", " "),
            (" ", "+"),
            ("", ""),
            ("a&b", "c=d"),
        ];
        let pairs = form_urlencoded::parse(query.as_bytes());
        let fields = pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(fields, expected);
    }
}

#[test]
fn encode_utf8_at_block_boundaries() {
    for length in 0..=130 {
        let prefix = "a".repeat(length);
        let suffix = "b".repeat(64);
        let input = format!("{prefix}é🚀 ?#/%{suffix}");
        assert_eq!(
            utf8_percent_encode_path(&input),
            format!("{prefix}%C3%A9%F0%9F%9A%80%20%3F%23/%{suffix}")
        );
    }
}

#[test]
fn serialize_native_form_fields() {
    use ak::Utf16StringUnits::{Ascii, Latin1, Utf16};
    for n in [0, 1, 16, 128, 169, 170, 171, 508, 509, 510, 511, 512, 513, 1024] {
        let name = "n".repeat(n);
        let pairs = [
            (Ascii(name.as_bytes()), Latin1(b"\xe9 +%")),
            (Utf16(&[0xD83D, 0xDE80]), Utf16(&[0xD800, 0x26, 0xDC00])),
            (Ascii(b""), Ascii(b"")),
        ];
        form_urlencoded::serialize_utf16_with(pairs, |encoded| {
            assert_eq!(
                encoded,
                format!("{name}=%C3%A9+%2B%25&%F0%9F%9A%80=%EF%BF%BD%26%EF%BF%BD&=")
            );
        });
    }
}

#[test]
fn setters_update_component_ranges() {
    let mut url = parse("https://a:pw@host:8000/path?#");
    assert_eq!(url.query(), Some(""));
    assert_eq!(url.fragment(), Some(""));
    assert_eq!(url.part(UrlPart::Search), b"");
    assert_eq!(url.part(UrlPart::Hash), b"");
    assert!(!basic_parse_with_state_override(
        "newhost:99999",
        &mut url,
        State::Host,
        None
    ));
    assert_eq!(url.part(UrlPart::Host), b"newhost:8000");
    assert!(!basic_parse_with_state_override(
        "invalid:123",
        &mut url,
        State::Hostname,
        None
    ));
    assert_eq!(url.part(UrlPart::Host), b"newhost:8000");
    assert!(basic_parse_with_state_override(
        "443suffix",
        &mut url,
        State::Port,
        None
    ));
    url.set_username("");
    url.set_password("a:b");
    url.set_query(Some("a=1"));
    url.set_fragment(Some("frag"));
    assert_eq!(url.as_str(), "https://:a%3Ab@newhost/path?a=1#frag");
    assert_eq!(url.serialize_origin(), "https://newhost");
    assert_eq!(url.part(UrlPart::Protocol), b"https:");
    assert_eq!(url.part(UrlPart::Port), b"");
    assert_eq!(url.part(UrlPart::Search), b"?a=1");
    assert_eq!(url.part(UrlPart::Hash), b"#frag");
    assert_eq!(url.serialize(ExcludeFragment::Yes), "https://:a%3Ab@newhost/path?a=1");
    assert_eq!(url, parse(url.as_str()));
}

#[test]
fn legacy_query_encoding_only_applies_to_the_query_of_an_eligible_url() {
    for (input, expected) in [
        ("https://host/é?é#é", "https://host/%C3%A9?%E9#%C3%A9"),
        ("file:///é?é#é", "file:///%C3%A9?%E9#%C3%A9"),
        ("wss://host/é?é#é", "wss://host/%C3%A9?%C3%A9#%C3%A9"),
        ("data:,é?é#é", "data:,%C3%A9?%C3%A9#%C3%A9"),
        ("http://host/?😀", "http://host/?%26%23128512%3B"),
    ] {
        let url = basic_parse(input, BasicParseOptions::new().encoding("windows-1252")).unwrap();
        assert_eq!(url.as_str(), expected);
    }
}

#[test]
fn remove_dot_segments_across_block_boundaries() {
    for n in 0..=96 {
        let name = "x".repeat(n);
        let input = format!("https://example.org/{name}/./p/.../../%2E%2e/q^/..\\café /%2e?x=/../#..");
        let expected = format!("https://example.org/{name}/caf%C3%A9%20/?x=/../#..");
        assert_eq!(parse(&input).as_str(), expected);
        let input = format!("x://a/{name}/../b//../.%2E/.%2ea/../end/");
        assert_eq!(parse(&input).as_str(), "x://a/end/");
    }
}

#[test]
fn state_overrides_append_to_existing_components() {
    let mut url = parse("https://example.org/a?b#c");
    assert!(basic_parse_with_state_override("d?#", &mut url, State::PathStart, None));
    assert_eq!(url.as_str(), "https://example.org/a/d%3F%23?b#c");
    assert!(basic_parse_with_state_override("e#f", &mut url, State::Query, None));
    assert_eq!(url.as_str(), "https://example.org/a/d%3F%23?be%23f#c");
    assert!(basic_parse_with_state_override("g h", &mut url, State::Fragment, None));
    assert_eq!(url.as_str(), "https://example.org/a/d%3F%23?be%23f#cg%20h");
}

#[test]
fn replacing_a_component_preserves_the_following_components() {
    let mut url = parse("https://user@example.org/a?b#c");
    url.parse_and_set_path("x/../y?#");
    assert_eq!(url.as_str(), "https://user@example.org/y%3F%23?b#c");
    url.parse_and_set_query("q\t=#é", None);
    assert_eq!(url.as_str(), "https://user@example.org/y%3F%23?q=%23%C3%A9#c");
    url.parse_and_set_fragment(" part\n#2 ");
    assert_eq!(
        url.as_str(),
        "https://user@example.org/y%3F%23?q=%23%C3%A9#%20part#2%20"
    );
    assert!(url.set_protocol("http"));
    assert_eq!(url.scheme(), "http");
}

#[test]
fn host_validation_after_decoding() {
    for input in [
        "http://%ff/",
        "http://%EF%BF%BD/",
        "http://%2f/",
        "http://%40/",
        "http://[::1]:65536/",
        "http://1.2.3.256/",
    ] {
        assert!(basic_parse(input, Default::default()).is_none(), "{input}");
    }
    assert_eq!(parse("http://%65xample.%6frg/").as_str(), "http://example.org/");
    assert_eq!(parse("http://%30%78%37%66%2e1/").as_str(), "http://127.0.0.1/");
}

#[test]
fn numeric_host_forms() {
    for (input, expected) in [
        ("127.0.0.1.", "127.0.0.1"),
        ("0x7f.01", "127.0.0.1"),
        ("0177.0.1", "127.0.0.1"),
        ("4294967295", "255.255.255.255"),
        ("0", "0.0.0.0"),
        ("EXAMPLE.123a", "example.123a"),
    ] {
        assert_eq!(parse_host(input).unwrap().serialization, expected);
    }
    for input in ["1.2.3.4.5", "1.2.65536", "08", "0x100000000", "1..2"] {
        assert!(parse_host(input).is_none(), "{input}");
    }
}

#[test]
fn ipv6_zero_run_selection() {
    for mask in 0..=255_u32 {
        let pieces = (0..8)
            .map(|i| if mask & (1 << i) == 0 { "00AB" } else { "0000" })
            .collect::<Vec<_>>();
        let literal = pieces.join(":");
        let address: std::net::Ipv6Addr = literal.parse().unwrap();
        let url = parse(&format!("https://[{literal}]/"));
        assert_eq!(url.as_str(), format!("https://[{address}]/"));
        assert_eq!(url, parse(url.as_str()));
    }
}

#[test]
fn embedded_ipv4_requires_four_decimal_octets() {
    for input in [
        "1.",
        "1.2.3",
        "1.2.3.",
        "1.2.3.4.",
        "1.2.3.4.5",
        "1.00.3.4",
        "0x1.2.3.4",
        "1.2.256.4",
        "1.2.3.99999",
    ] {
        let text = format!("https://[::{input}]/");
        assert!(basic_parse(&text, Default::default()).is_none(), "{input}");
    }
    assert_eq!(
        parse("http://[0:0:0:0:0:0:13.1.68.3]/").as_str(),
        "http://[::d01:4403]/"
    );
    assert_eq!(
        parse("http://[::ffff:255.0.128.1]/").as_str(),
        "http://[::ffff:ff00:8001]/"
    );
}

#[test]
fn ipv6_piece_and_compression_boundaries() {
    for input in [
        "",
        ":",
        "1:",
        ":1",
        ":::1",
        "1:::",
        "::1::",
        "1:2:3:4:5:6:7",
        "1:2:3:4:5:6:7:8:9",
        "1:2:3:4:5:6:7::8",
        "00000::",
        "1::G",
        "::12345",
        "1:2:3:4:5:6::1.2.3.4",
        "1:2:3:4:5:1.2.3.4",
        "::1.2.3.04",
    ] {
        let text = format!("https://[{input}]/");
        assert!(basic_parse(&text, Default::default()).is_none(), "{input}");
    }
    for (input, expected) in [
        ("::", "::"),
        ("::AB", "::ab"),
        ("A:b:C:d:E:f:0:1", "a:b:c:d:e:f:0:1"),
        ("A:00::3:4:5:6:7", "a::3:4:5:6:7"),
        ("1:2:3:4:5:6:7::", "1:2:3:4:5:6:7:0"),
        (
            "ABCD:EF01:2345:6789:1111:2222:255.255.255.255",
            "abcd:ef01:2345:6789:1111:2222:ffff:ffff",
        ),
    ] {
        let url = parse(&format!("https://[{input}]:443/?q"));
        assert_eq!(url.as_str(), format!("https://[{expected}]/?q"));
    }
}

#[test]
fn map_before_rejecting_forbidden_domain_characters() {
    // The mark combines with '<' before the check for forbidden domain code points.
    assert_eq!(parse("http://<\u{0338}/"), parse("http://≮/"));
    assert_eq!(
        parse("http://BÜCHER.example/").as_str(),
        "http://xn--bcher-kva.example/"
    );
}

#[test]
fn host_mapping_agrees_with_uts46() {
    use ::idna::uts46::{AsciiDenyList, DnsLength, Hyphens, Uts46};
    // Exercise mapping and composition boundaries, joiner and bidi checks,
    // a name that becomes an A-label after mapping, and both scratch sizes.
    for prefix in ["", "a.", "a.XN--bcher-kva.", &"A".repeat(132)] {
        for suffix in [
            "ß",
            "ΣΊΣ",
            "ＡＢＣ。例え",
            "ⓧⓝ－－bcher-kva",
            "xn--ä",
            "e\u{301}",
            "<\u{338}",
            "\u{1100}\u{1161}\u{11a8}",
            "A\u{ad}\u{308}",
            "\u{301}a",
            "\u{200c}",
            "ب\u{200c}ت",
            "क्\u{200d}ष",
            "ب.123",
            "ب١2",
            "بA",
            "BÜCHER.😀",
            "a\u{80}",
            "a\u{fffd}",
            &"界".repeat(300),
        ] {
            let domain = format!("{prefix}{suffix}");
            let expected = Uts46::new()
                .to_ascii(domain.as_bytes(), AsciiDenyList::URL, Hyphens::Allow, DnsLength::Ignore)
                .ok()
                .filter(|value| !value.is_empty());
            let mut output = String::from("//");
            let ok = super::idna::domain_to_ascii_into(domain.as_str().into(), &mut output);
            assert_eq!(ok, expected.is_some(), "{domain:?}");
            assert_eq!(&output[2..], expected.as_deref().unwrap_or(""), "{domain:?}");
        }
    }
}

#[test]
fn validate_a_labels_after_mapping() {
    // All-ASCII domains bypass ToASCII. In a Unicode domain, an A-label
    // must not itself decode to a label starting with the ACE prefix.
    assert_eq!(parse("https://xn--xn--x-xbb/").serialized_host(), Some("xn--xn--x-xbb"));
    assert!(parse_host("xn--xn--x-xbb.é").is_none());
    assert!(parse_host("é.xn－－xn--2-koc").is_none());
    // An RTL character in a decoded A-label triggers the bidi rules for
    // every label, including those that precede it in the domain.
    assert!(parse_host("1.xn--4db.é").is_none());
    assert!(parse_host("é.xn--4db.1").is_none());
    assert!(parse_host("é.xn--4db").is_some());
}

#[test]
fn borrow_an_opaque_url() {
    let input = "data:text/plain,Hello%20world?x#f";
    let url = basic_parse_cow(input, BasicParseOptions::new()).unwrap();
    assert!(url.borrows_input());
    assert_eq!(url.as_str().as_ptr(), input.as_ptr());
    assert_eq!(url.into_owned(), parse(input));
    let url = basic_parse_cow("da\tta:,a b ", BasicParseOptions::new()).unwrap();
    assert!(!url.borrows_input());
    assert_eq!(url.as_str(), "data:,a b");
}

#[test]
fn borrow_an_unchanged_serialization() {
    for input in [
        "https://example.org/a%20b/path?query#fragment",
        "http://127.0.0.1:8000/",
        "https://[2001:db8::1]/",
        "ftp://user:password@host:123/file",
        "ws://host/?#",
        "blob:https://example.org/uuid",
        "data:,hello",
        "custom://Example/Path#hash",
    ] {
        let parsed = basic_parse_cow(input, BasicParseOptions::new()).unwrap();
        assert!(parsed.borrows_input(), "{input}");
        assert_eq!(parsed.as_str().as_ptr(), input.as_ptr());
        assert_eq!(parsed.as_str(), input);
        assert_eq!(parsed.into_owned(), parse(input));
    }
}

#[test]
fn rewritten_serializations_own_their_bytes() {
    for (input, expected) in [
        ("https://example.org?q#f", "https://example.org/?q#f"),
        ("http://User:A:B@Foo:080/a", "http://User:A%3AB@foo/a"),
        ("https://a@b:c@d:00444", "https://a%40b:c@d:444/"),
        ("http://0/a", "http://0.0.0.0/a"),
        ("http://u@0/a?q#f", "http://u@0.0.0.0/a?q#f"),
        ("http://0x7f.01:00000/", "http://127.0.0.1:0/"),
        ("https://[ABCD:0:0:1:0:0:2:3]/", "https://[abcd::1:0:0:2:3]/"),
        (" \x01Ht\ntPs://E\txamPle.org\r/abc ", "https://example.org/abc"),
        ("file://localhost/c|/../a%3Fb", "file:///c:/a%3Fb"),
        ("custom:/a/..//x", "custom:/.//x"),
        ("data:a  ?b#c", "data:a %20?b#c"),
    ] {
        let url = basic_parse_cow(input, BasicParseOptions::new()).unwrap();
        assert!(!url.borrows_input(), "{input}");
        assert_eq!(url.as_str(), expected);
        assert_eq!(url.components(), parse(expected).components());
    }
}

#[test]
fn relative_references_inherit_the_right_prefix() {
    for (base, input, expected) in [
        ("https://u:p@h:99/a/b/c?q#f", ".././../d?#g", "https://u:p@h:99/d?#g"),
        ("https://h/a/b/c?q#f", "..%2f/../%2E./d", "https://h/a/d"),
        ("https://h/a//c?q#f", "../", "https://h/a/"),
        ("https://h/a/b/c?q#f", "https:?Q#", "https://h/a/b/c?Q#"),
        ("https://h/p?old#x", "?q#needs space", "https://h/p?q#needs%20space"),
        (
            "https://h/a/b/c?q#f",
            " \t#new fragment",
            "https://h/a/b/c?q#new%20fragment",
        ),
        ("file:///c:/a/b", "//0/a", "file://0.0.0.0/a"),
        ("file:///c:/a/b", "/d", "file:///c:/d"),
        ("file:///c:/a/b", "/D|/d", "file:///D:/d"),
        ("file:///c:/a/b", "../../../d", "file:///c:/d"),
        ("custom:/.//x", "z", "custom:/.//z"),
        ("custom:/.//x", "/z", "custom:/z"),
        ("custom:p?x#f", "#", "custom:p?x#"),
    ] {
        let base = parse(base);
        let url = basic_parse(input, BasicParseOptions::new().base_url(&base)).unwrap();
        assert_eq!(url.as_str(), expected, "base {base:?} reference {input}");
        assert_eq!(url.components(), parse(expected).components());
    }
    let base = parse("opaque:value");
    for reference in ["", "?", "/path", "../x"] {
        assert!(basic_parse(reference, BasicParseOptions::new().base_url(&base)).is_none());
    }
}

#[test]
fn credentials_and_network_references() {
    let base = parse("https://a:b@old:82/a?b#c");
    for (input, expected) in [
        ("//////////host/path", "https://host/path"),
        ("//////////@host:00443/a/../b", "https://host/b"),
        ("//////////127.1:00444/a", "https://127.0.0.1:444/a"),
        ("//u@v:p@host/a", "https://u%40v:p@host/a"),
        ("//u @v:@host", "https://u%20%40v@host/"),
        ("//:p:q@127.1:00443", "https://:p%3Aq@127.0.0.1/"),
        ("//\tu\n:\rp@host\\..\\x", "https://u:p@host/x"),
        ("/\\//host/../../x", "https://host/x"),
        ("//0.0.0.0\r/../", "https://0.0.0.0/"),
        ("wss://\t@z/new", "wss://z/new"),
        ("file://d:/..", "file:///d:/"),
        ("custom://É/a\\b", "custom://%C3%89/a\\b"),
    ] {
        let parsed = basic_parse(input, BasicParseOptions::new().base_url(&base)).unwrap();
        assert_eq!(parsed.as_str(), expected, "{input:?}");
        assert_eq!(parsed.components(), parse(expected).components());
    }
}

#[test]
fn input_storage_and_transcoding_boundaries() {
    use ak::Utf16StringUnits;
    for length in [
        0, 1, 15, 16, 31, 32, 63, 64, 127, 224, 238, 239, 240, 241, 242, 243, 244, 245, 255, 256, 257, 512,
    ] {
        let prefix = format!("https://host/{}", "a".repeat(length));
        let expected = parse(&format!("{prefix}é?q=ñ#ÿ"));
        let mut bytes = prefix.clone().into_bytes();
        bytes.extend_from_slice(b"\xe9?q=\xf1#\xff");
        assert_eq!(
            basic_parse(Utf16StringUnits::Latin1(&bytes), Default::default()).unwrap(),
            expected
        );
        let mut units: Vec<_> = prefix.encode_utf16().collect();
        units.extend([0xd800, b'?' as u16, 0xd83d, 0xde00, b'#' as u16, 0xdc00]);
        let actual = basic_parse(Utf16StringUnits::Utf16(&units), Default::default()).unwrap();
        assert_eq!(actual.as_str(), format!("{prefix}%EF%BF%BD?%F0%9F%98%80#%EF%BF%BD"));
    }
}

#[test]
fn validation_shortcuts_agree_with_the_parser() {
    use ak::Utf16StringUnits;
    let network = parse("https://a/b?c#d");
    let opaque = parse("data:,example");
    fn check(units: Utf16StringUnits<'_>, base: Option<&Url>) {
        let options = base.map_or_else(BasicParseOptions::new, |url| BasicParseOptions::new().base_url(url));
        if let Some(result) = super::parser::can_parse_prefix(units, options.base_url.as_ref()) {
            assert_eq!(basic_parse(units, options).is_some(), result);
        }
    }
    for base in [None, Some(&network), Some(&opaque)] {
        for input in [
            "",
            "#",
            "?",
            "./",
            ".",
            "a/b",
            "/\\[invalid",
            "/\t/[",
            "\\\r\\[",
            "//:1",
            "x\t:opaque",
            "http://exaMPLE.test:8080/?#",
            "https://[::1]:65536/",
            "http://example.test:ab@other",
            "https://1.2.3.256/",
            "http://x.a8/",
            "https://xn--/",
            "https://a/é#x",
            "https://é.invalid/ß",
            "wss://x:00080",
            &format!("http://{}:65536/界", "a".repeat(75)),
            &format!("{}:value", "a".repeat(70)),
        ] {
            if input.is_ascii() {
                check(Utf16StringUnits::Ascii(input.as_bytes()), base);
            }
            check(Utf16StringUnits::Latin1(input.as_bytes()), base);
            check(Utf16StringUnits::Utf16(&input.encode_utf16().collect::<Vec<_>>()), base);
        }
    }
}
