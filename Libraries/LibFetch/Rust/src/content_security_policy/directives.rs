/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The source lists of directives and the checks of the fetch directives, https://w3c.github.io/webappsec-csp/

use ak::Utf16StringUnits;
use liburl_rust::Url;
use liburl_rust::origin::Origin;
use liburl_rust::url::{HostKind, default_port_for_scheme, is_extension_scheme, percent_decode_bytes};

use crate::content_security_policy::source_expression::{
    Part, Production, equals, equals_ignoring_ascii_case, parse_source_expression, units_of,
};
use crate::infrastructure::http::request::{Destination, Initiator, ParserMetadata};
use crate::sri;

/// https://w3c.github.io/webappsec-csp/#directives
// NB: The values are those of Directive::Kind of LibWebCommon, which follows the order of ENUMERATE_DIRECTIVE_NAMES.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectiveKind {
    BaseUri = 0,
    ChildSrc = 1,
    ConnectSrc = 2,
    DefaultSrc = 3,
    FontSrc = 4,
    FormAction = 5,
    FrameAncestors = 6,
    FrameSrc = 7,
    ImgSrc = 8,
    ManifestSrc = 9,
    MediaSrc = 10,
    ObjectSrc = 11,
    ReportTo = 12,
    ReportUri = 13,
    RequireTrustedTypesFor = 14,
    Sandbox = 15,
    ScriptSrc = 16,
    ScriptSrcElem = 17,
    ScriptSrcAttr = 18,
    StyleSrc = 19,
    StyleSrcElem = 20,
    StyleSrcAttr = 21,
    TrustedTypes = 22,
    UpgradeInsecureRequests = 23,
    WebRTC = 24,
    WorkerSrc = 25,
    Unrecognized = 26,
}

/// A source list: the value of a directive, https://w3c.github.io/webappsec-csp/#source-lists
pub type SourceList<'a> = [Utf16StringUnits<'a>];

/// A directive of a policy, https://w3c.github.io/webappsec-csp/#directives
#[derive(Clone, Copy)]
pub struct Directive<'a> {
    pub kind: DirectiveKind,
    pub value: &'a SourceList<'a>,
}

/// What the checks read of a policy, https://w3c.github.io/webappsec-csp/#content-security-policy-object
pub struct Policy<'a> {
    pub directives: &'a [Directive<'a>],
    pub self_origin: &'a Origin,
}

impl Policy<'_> {
    fn directive_names(&self) -> impl Iterator<Item = DirectiveKind> + Clone {
        self.directives.iter().map(|directive| directive.kind)
    }
}

/// What the checks read of a request, https://fetch.spec.whatwg.org/#concept-request
pub struct Request<'a> {
    pub current_url: &'a Url,
    pub redirect_count: u8,
    pub initiator: Option<Initiator>,
    pub destination: Option<Destination>,
    pub parser_metadata: Option<ParserMetadata>,
    pub cryptographic_nonce_metadata: Utf16StringUnits<'a>,
    pub integrity_metadata: Utf16StringUnits<'a>,
}

impl Request<'_> {
    // https://fetch.spec.whatwg.org/#request-destination-script-like
    fn destination_is_script_like(&self) -> bool {
        // A request’s destination is script-like if it is "audioworklet", "paintworklet", "script", "serviceworker",
        // "sharedworker", or "worker".
        matches!(
            self.destination,
            Some(
                Destination::AudioWorklet
                    | Destination::PaintWorklet
                    | Destination::Script
                    | Destination::ServiceWorker
                    | Destination::SharedWorker
                    | Destination::Worker
            )
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchResult {
    DoesNotMatch,
    Matches,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShouldExecute {
    No,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectiveResult {
    Blocked,
    Allowed,
}

fn is_http_or_https_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https")
}

// https://w3c.github.io/webappsec-csp/#effective-directive-for-a-request
pub fn get_the_effective_directive_for_request(
    initiator: Option<Initiator>,
    destination: Option<Destination>,
) -> Option<DirectiveKind> {
    // Each fetch directive controls a specific destination of request. Given a request request, the following algorithm
    // returns either null or the name of the request’s effective directive:
    // AD-HOC: A download has the empty string as its destination, which would make connect-src control it. Pages
    //         whose policy only lists 'self' save the blob: and data: URLs they generate through a link with a
    //         download attribute, so no fetch directive controls a download.
    if initiator == Some(Initiator::Download) {
        return None;
    }

    // 1. If request’s initiator is "prefetch" or "prerender", return default-src.
    if matches!(initiator, Some(Initiator::Prefetch | Initiator::Prerender)) {
        return Some(DirectiveKind::DefaultSrc);
    }

    // 2. Switch on request’s destination, and execute the associated steps:
    // the empty string
    //      1. Return connect-src.
    let Some(destination) = destination else {
        return Some(DirectiveKind::ConnectSrc);
    };

    match destination {
        // https://html.spec.whatwg.org/multipage/browsing-the-web.html#process-a-navigate-fetch
        // destination
        //     "document" (NOTE: The destination is updated below when navigable has a container.)
        // If navigable's container is non-null:
        //     2. Set request's destination to navigable's container's local name.
        // AD-HOC: CSP's effective directive algorithm does not have a "document" case, but falling through to
        //         connect-src applies fetch directives to top-level document navigations. Treat these navigation
        //         requests as not having a fetch directive.
        Destination::Document => None,
        // "manifest"
        //      1. Return manifest-src.
        Destination::Manifest => Some(DirectiveKind::ManifestSrc),
        // "object"
        // "embed"
        //      1. Return object-src.
        Destination::Object | Destination::Embed => Some(DirectiveKind::ObjectSrc),
        // "frame"
        // "iframe"
        //      1. Return frame-src.
        Destination::Frame | Destination::IFrame => Some(DirectiveKind::FrameSrc),
        // "audio"
        // "track"
        // "video"
        //      1. Return media-src.
        Destination::Audio | Destination::Track | Destination::Video => Some(DirectiveKind::MediaSrc),
        // "font"
        //      1. Return font-src.
        Destination::Font => Some(DirectiveKind::FontSrc),
        // "image"
        //      1. Return img-src.
        Destination::Image => Some(DirectiveKind::ImgSrc),
        // "style"
        //      1. Return style-src-elem.
        Destination::Style => Some(DirectiveKind::StyleSrcElem),
        // "script"
        // "xslt"
        // "audioworklet"
        // "paintworklet"
        //      1. Return script-src-elem.
        Destination::Script | Destination::Xslt | Destination::AudioWorklet | Destination::PaintWorklet => {
            Some(DirectiveKind::ScriptSrcElem)
        }
        // "serviceworker"
        // "sharedworker"
        // "worker"
        //      1. Return worker-src.
        Destination::ServiceWorker | Destination::SharedWorker | Destination::Worker => Some(DirectiveKind::WorkerSrc),
        // "json"
        // "webidentity"
        //      1. Return connect-src.
        Destination::Json | Destination::WebIdentity => Some(DirectiveKind::ConnectSrc),
        // "report"
        //      1. Return null.
        Destination::Report => None,
        // 3. Return connect-src.
        // Spec Note: The algorithm returns connect-src as a default fallback. This is intended for new fetch
        //            destinations that are added and which don’t explicitly fall into one of the other categories.
        Destination::Text => Some(DirectiveKind::ConnectSrc),
    }
}

// https://w3c.github.io/webappsec-csp/#directive-fallback-list
// Will return an ordered set of the fallback directives for a specific directive.
// The returned ordered set is sorted from most relevant to least relevant and it includes the effective directive
// itself.
pub fn get_fetch_directive_fallback_list(directive_name: Option<DirectiveKind>) -> &'static [DirectiveKind] {
    use DirectiveKind::*;

    match directive_name {
        // "script-src-elem"
        //      1. Return << "script-src-elem", "script-src", "default-src" >>.
        Some(ScriptSrcElem) => &[ScriptSrcElem, ScriptSrc, DefaultSrc],
        // "script-src-attr"
        //      1. Return << "script-src-attr", "script-src", "default-src" >>.
        Some(ScriptSrcAttr) => &[ScriptSrcAttr, ScriptSrc, DefaultSrc],
        // "style-src-elem"
        //      1. Return << "style-src-elem", "style-src", "default-src" >>.
        Some(StyleSrcElem) => &[StyleSrcElem, StyleSrc, DefaultSrc],
        // "style-src-attr"
        //      1. Return << "style-src-attr", "style-src", "default-src" >>.
        Some(StyleSrcAttr) => &[StyleSrcAttr, StyleSrc, DefaultSrc],
        // "worker-src"
        //      1. Return << "worker-src", "child-src", "script-src", "default-src" >>.
        Some(WorkerSrc) => &[WorkerSrc, ChildSrc, ScriptSrc, DefaultSrc],
        // "connect-src"
        //      1. Return << "connect-src", "default-src" >>.
        Some(ConnectSrc) => &[ConnectSrc, DefaultSrc],
        // "manifest-src"
        //      1. Return << "manifest-src", "default-src" >>.
        Some(ManifestSrc) => &[ManifestSrc, DefaultSrc],
        // "object-src"
        //      1. Return << "object-src", "default-src" >>.
        Some(ObjectSrc) => &[ObjectSrc, DefaultSrc],
        // "frame-src"
        //      1. Return << "frame-src", "child-src", "default-src" >>.
        Some(FrameSrc) => &[FrameSrc, ChildSrc, DefaultSrc],
        // "media-src"
        //      1. Return << "media-src", "default-src" >>.
        Some(MediaSrc) => &[MediaSrc, DefaultSrc],
        // "font-src"
        //      1. Return << "font-src", "default-src" >>.
        Some(FontSrc) => &[FontSrc, DefaultSrc],
        // "img-src"
        //      1. Return << "img-src", "default-src" >>.
        Some(ImgSrc) => &[ImgSrc, DefaultSrc],
        _ => &[],
    }
}

// https://w3c.github.io/webappsec-csp/#should-directive-execute
pub fn should_fetch_directive_execute(
    effective_directive_name: Option<DirectiveKind>,
    directive_name: DirectiveKind,
    policy_directive_names: impl Iterator<Item = DirectiveKind> + Clone,
) -> ShouldExecute {
    // 1. Let directive fallback list be the result of executing § 6.8.3 Get fetch directive fallback list on effective
    //    directive name.
    let directive_fallback_list = get_fetch_directive_fallback_list(effective_directive_name);

    // 2. For each fallback directive of directive fallback list:
    for &fallback_directive in directive_fallback_list {
        // 1. If directive name is fallback directive, Return "Yes".
        if directive_name == fallback_directive {
            return ShouldExecute::Yes;
        }

        // 2. If policy contains a directive whose name is fallback directive, Return "No".
        if policy_directive_names.clone().any(|name| name == fallback_directive) {
            return ShouldExecute::No;
        }
    }

    // 3. Return "No".
    ShouldExecute::No
}

// https://w3c.github.io/webappsec-csp/#scheme-part-match
// An ASCII string scheme-part matches another ASCII string if a CSP source expression that contained the first as a
// scheme-part could potentially match a URL containing the latter as a scheme. For example, we say that "http"
// scheme-part matches "https".
// More formally, two ASCII strings A and B are said to scheme-part match if the following algorithm returns "Matches":
// Spec Note: The matching relation is asymmetric. For example, the source expressions https: and https://example.com/
//            do not match the URL http://example.com/. We always allow a secure upgrade from an explicitly insecure
//            expression. script-src http: is treated as equivalent to script-src http: https:,
//            script-src http://example.com to script-src http://example.com https://example.com,
//            and connect-src ws: to connect-src ws: wss:.
fn scheme_part_matches(a: Utf16StringUnits<'_>, b: &str) -> MatchResult {
    let b_is = |string: &str| b.eq_ignore_ascii_case(string);

    // 1. If one of the following is true, return "Matches":
    //    1. A is an ASCII case-insensitive match for B.
    //    2. A is an ASCII case-insensitive match for "http", and B is an ASCII case-insensitive match for "https".
    //    3. A is an ASCII case-insensitive match for "ws", and B is an ASCII case-insensitive match for "wss", "http",
    //       or "https".
    //    4. A is an ASCII case-insensitive match for "wss", and B is an ASCII case-insensitive match for "https".
    if equals_ignoring_ascii_case(a, b.as_bytes())
        || (equals_ignoring_ascii_case(a, b"http") && b_is("https"))
        || (equals_ignoring_ascii_case(a, b"ws") && (b_is("wss") || b_is("http") || b_is("https")))
        || (equals_ignoring_ascii_case(a, b"wss") && b_is("https"))
    {
        return MatchResult::Matches;
    }

    // 2. Return "Does Not Match".
    MatchResult::DoesNotMatch
}

// https://w3c.github.io/webappsec-csp/#host-part-match
// An ASCII string host-part matches a host if a CSP source expression that contained the first as a host-part could
// potentially match the latter. For example, we say that "www.example.com" host-part matches "www.example.com".
// More formally, ASCII string pattern and host host are said to host-part match if the following algorithm returns
// "Matches":
// Spec Note: The matching relation is asymmetric. That is, pattern matching host does not mean that host will match
//            pattern. For example, *.example.com host-part matches www.example.com, but www.example.com does not
//            host-part match *.example.com.
fn host_part_matches(pattern: Utf16StringUnits<'_>, url: &Url) -> MatchResult {
    // 1. If host is not a domain, return "Does Not Match".
    // Spec Note: A future version of this specification may allow literal IPv6 and IPv4 addresses, depending on usage
    //            and demand. Given the weak security properties of IP addresses in relation to named hosts, however,
    //            authors are encouraged to prefer the latter whenever possible.
    let Some(host) = url.serialized_host() else {
        return MatchResult::DoesNotMatch;
    };

    // INTEROP: All major engines match IP addresses as well, comparing the pattern against the serialized host as a
    //          plain string, including "*." suffix matching. IPv6 addresses serialize with brackets, which a host-part
    //          cannot contain, so only "*" matches them.
    // AD-HOC: The host of an extension, its UUID, matches as a string as well, so that frame-ancestors can name one.
    if (url.host_kind() == HostKind::Opaque && !is_extension_scheme(url.scheme())) || host.is_empty() {
        return MatchResult::DoesNotMatch;
    }

    // 2. If pattern is "*", return "Matches".
    if equals(pattern, b"*") {
        return MatchResult::Matches;
    }

    // 3. If pattern starts with "*.":
    if pattern.len() >= 2 && equals(units_of(pattern, Part { start: 0, end: 2 }), b"*.") {
        // 1. Let remaining be pattern with the leading U+002A (*) removed and ASCII lowercased.
        let remaining = units_of(
            pattern,
            Part {
                start: 1,
                end: pattern.len(),
            },
        );

        // 2. If host to ASCII lowercase ends with remaining, then return "Matches".
        let host = host.as_bytes();
        if host.len() >= remaining.len() && equals_ignoring_ascii_case(remaining, &host[host.len() - remaining.len()..])
        {
            return MatchResult::Matches;
        }

        // 3. Return "Does Not Match".
        return MatchResult::DoesNotMatch;
    }

    // 4. If pattern is not an ASCII case-insensitive match for host, return "Does Not Match".
    if !equals_ignoring_ascii_case(pattern, host.as_bytes()) {
        return MatchResult::DoesNotMatch;
    }

    // 5. Return "Matches".
    MatchResult::Matches
}

// https://w3c.github.io/webappsec-csp/#port-part-matches
// An ASCII string input port-part matches URL url if a CSP source expression that contained the first as a port-part
// could potentially match a URL containing the latter’s port and scheme. For example, "80" port-part matches
// matches http://example.com.
fn port_part_matches(input: Option<Utf16StringUnits<'_>>, url: &Url) -> MatchResult {
    // 1. Assert: input is the empty string, "*", or a sequence of ASCII digits.
    // NB: The host-source grammar gives one of those.

    // 2. If input is equal to "*", return "Matches".
    if input.is_some_and(|input| equals(input, b"*")) {
        return MatchResult::Matches;
    }

    // 3. Let normalizedInput be null if input is the empty string; otherwise input interpreted as decimal number.
    let normalized_input = match input {
        None => None,
        Some(input) => {
            assert!(!input.is_empty());
            let mut port: u32 = 0;
            for index in 0..input.len() {
                let code_unit = input.code_unit_at(index);
                assert!((u16::from(b'0')..=u16::from(b'9')).contains(&code_unit));
                port = port * 10 + u32::from(code_unit - u16::from(b'0'));

                // NB: If the port overflows u16, it can never match the URL's port, which is only within the u16 range.
                if port > u32::from(u16::MAX) {
                    return MatchResult::DoesNotMatch;
                }
            }
            Some(port as u16)
        }
    };

    // 4. If normalizedInput equals url’s port, return "Matches".
    if normalized_input == url.port() {
        return MatchResult::Matches;
    }

    // 5. If url’s port is null:
    if url.port().is_none() {
        // 1. Let defaultPort be the default port for url’s scheme.
        let default_port = default_port_for_scheme(url.scheme());

        // 2. If normalizedInput equals defaultPort, return "Matches".
        if normalized_input == default_port {
            return MatchResult::Matches;
        }
    }

    // 6. Return "Does Not Match".
    MatchResult::DoesNotMatch
}

// https://w3c.github.io/webappsec-csp/#path-part-match
// An ASCII string path A path-part matches another ASCII string path B if a CSP source expression that contained the
// first as a path-part could potentially match a URL containing the latter as a path. For example, we say that
// "/subdirectory/" path-part matches "/subdirectory/file".
// Spec Note: The matching relation is asymmetric. That is, path A matching path B does not mean that path B will
//            match path A.
fn path_part_matches(a: Utf16StringUnits<'_>, b: &[u8]) -> MatchResult {
    // 1. If path A is the empty string, return "Matches".
    if a.is_empty() {
        return MatchResult::Matches;
    }

    // 2. If path A consists of one character that is equal to the U+002F SOLIDUS character (/) and path B is the empty
    //    string, return "Matches".
    if equals(a, b"/") && b.is_empty() {
        return MatchResult::Matches;
    }

    // 3. Let exact match be false if the final character of path A is the U+002F SOLIDUS character (/), and true
    //    otherwise.
    let exact_match = a.code_unit_at(a.len() - 1) != u16::from(b'/');

    // 4. Let path list A and path list B be the result of strictly splitting path A and path B respectively on the
    //    U+002F SOLIDUS character (/).
    // NB: The path-part grammar only allows ASCII.
    let path_a: Vec<u8> = (0..a.len())
        .map(|index| u8::try_from(a.code_unit_at(index)).expect("a path-part is ASCII"))
        .collect();
    let mut path_list_a: Vec<&[u8]> = path_a.split(|&byte| byte == b'/').collect();
    let path_list_b: Vec<&[u8]> = b.split(|&byte| byte == b'/').collect();

    // 5. If path list A has more items than path list B, return "Does Not Match".
    if path_list_a.len() > path_list_b.len() {
        return MatchResult::DoesNotMatch;
    }

    // 6. If exact match is true, and path list A does not have the same number of items as path list B,
    //    return "Does Not Match".
    if exact_match && path_list_a.len() != path_list_b.len() {
        return MatchResult::DoesNotMatch;
    }

    // 7. If exact match is false:
    if !exact_match {
        // 1. Assert: the final item in path list A is the empty string.
        assert!(path_list_a.last().is_some_and(|piece| piece.is_empty()));

        // 2. Remove the final item from path list A.
        path_list_a.pop();
    }

    // 8. For each piece A of path list A:
    for (piece_a, piece_b) in path_list_a.iter().zip(&path_list_b) {
        // 1. Let piece B be the next item in path list B.
        // 2. Let decoded piece A be the percent-decoding of piece A.
        // 3. Let decoded piece B be the percent-decoding of piece B.
        // 4. If decoded piece A is not decoded piece B, return "Does Not Match".
        if percent_decode_bytes(piece_a) != percent_decode_bytes(piece_b) {
            return MatchResult::DoesNotMatch;
        }
    }

    // 9. Return "Matches".
    MatchResult::Matches
}

// https://w3c.github.io/webappsec-csp/#match-url-to-source-expression
pub fn does_url_match_expression_in_origin_with_redirect_count(
    url: &Url,
    expression: Utf16StringUnits<'_>,
    origin: &Origin,
    redirect_count: u8,
) -> MatchResult {
    // Spec Note: origin is the origin of the resource relative to which the expression should be resolved.
    //            "'self'", for instance, will have distinct meaning depending on that bit of context.

    // 1. If expression is the string "*", return "Matches" if one or more of the following conditions is met:
    //    1. url’s scheme is an HTTP(S) scheme.
    //    2. url’s scheme is the same as origin’s scheme.
    // Spec Note: This logic means that in order to allow a resource from a non-HTTP(S) scheme, it has to be either
    //            explicitly specified (e.g. default-src * data: custom-scheme-1: custom-scheme-2:), or the protected
    //            resource must be loaded from the same scheme.
    // NB: An opaque origin has the empty string as its scheme here.
    let origin_scheme = match origin {
        Origin::Opaque { .. } => "",
        Origin::Tuple { scheme, .. } => scheme.as_str(),
    };

    if equals(expression, b"*") && (is_http_or_https_scheme(url.scheme()) || url.scheme() == origin_scheme) {
        return MatchResult::Matches;
    }

    // 2. If expression matches the scheme-source or host-source grammar:
    let scheme_source_parse_result = parse_source_expression(Production::SchemeSource, expression);
    let host_source_parse_result = parse_source_expression(Production::HostSource, expression);
    if let Some(parse_result) = scheme_source_parse_result.or(host_source_parse_result) {
        // 1. If expression has a scheme-part, and it does not scheme-part match url’s scheme, return "Does Not Match".
        if let Some(scheme_part) = parse_result.scheme_part
            && scheme_part_matches(units_of(expression, scheme_part), url.scheme()) == MatchResult::DoesNotMatch
        {
            return MatchResult::DoesNotMatch;
        }

        // 2. If expression matches the scheme-source grammar, return "Matches".
        if scheme_source_parse_result.is_some() {
            return MatchResult::Matches;
        }
    }

    // 3. If expression matches the host-source grammar:
    if let Some(host_source) = host_source_parse_result {
        // 1. If url’s host is null, return "Does Not Match".
        if url.host_kind() == HostKind::Null {
            return MatchResult::DoesNotMatch;
        }

        // 2. If expression does not have a scheme-part, and origin’s scheme does not scheme-part match url’s scheme,
        //    return "Does Not Match".
        // Spec Note: As with scheme-part above, we allow schemeless host-source expressions to be upgraded from
        //            insecure schemes to secure schemes.
        if host_source.scheme_part.is_none()
            && scheme_part_matches(Utf16StringUnits::Ascii(origin_scheme.as_bytes()), url.scheme())
                == MatchResult::DoesNotMatch
        {
            return MatchResult::DoesNotMatch;
        }

        // 3. If expression’s host-part does not host-part match url’s host, return "Does Not Match".
        let host_part = host_source.host_part.expect("a host-source has a host-part");
        if host_part_matches(units_of(expression, host_part), url) == MatchResult::DoesNotMatch {
            return MatchResult::DoesNotMatch;
        }

        // 4. Let port-part be expression’s port-part if present, and null otherwise.
        let port_part = host_source.port_part.map(|port_part| units_of(expression, port_part));

        // 5. If port-part does not port-part match url, return "Does Not Match".
        if port_part_matches(port_part, url) == MatchResult::DoesNotMatch {
            return MatchResult::DoesNotMatch;
        }

        // 6. If expression contains a non-empty path-part, and redirect count is 0, then:
        if let Some(path_part) = host_source.path_part
            && !path_part.is_empty()
            && redirect_count == 0
        {
            // 1. Let path be the resulting of joining url’s path on the U+002F SOLIDUS character (/).
            // FIXME: File spec issue that if path_part is only '/', then plainly joining will always fail to match.
            //        It should likely use the URL path serializer instead.
            // NB: So this joins "/" and the path segments on "/".
            let mut path = vec![b'/'];
            for (index, segment) in url.path_segments().enumerate() {
                if index > 0 {
                    path.push(b'/');
                }
                path.extend_from_slice(segment.as_bytes());
            }

            // 2. If expression’s path-part does not path-part match path, return "Does Not Match".
            if path_part_matches(units_of(expression, path_part), &path) == MatchResult::DoesNotMatch {
                return MatchResult::DoesNotMatch;
            }
        }

        // 7. Return "Matches".
        return MatchResult::Matches;
    }

    // 4. If expression is an ASCII case-insensitive match for "'self'", then:
    // Spec Note: Like the scheme-part logic above, the "'self'" matching algorithm allows upgrades to secure schemes
    //            when it is safe to do so. We limit these upgrades to endpoints running on the default port for a
    //            particular scheme or a port that matches the origin of the protected resource, as this seems
    //            sufficient to deal with upgrades that can be reasonably expected to succeed.
    if equals_ignoring_ascii_case(expression, b"'self'") {
        // 1. If url’s scheme is "blob", return "Does Not Match".
        if url.scheme() == "blob" {
            return MatchResult::DoesNotMatch;
        }

        // 2. Return "Matches" if one or more of the following conditions is met:
        //    1. origin and url’s origin are same origin
        // NB: A URL whose scheme is not "blob" has the origin that the URL crate gives.
        if origin.is_same_origin(&url.origin()) {
            return MatchResult::Matches;
        }

        //    2. origin’s host is the same as url’s host, origin’s port and url’s port are either the same or the
        //       default ports for their respective schemes, and one or more of the following conditions is met:
        // NB: An opaque origin has a null host and a null port here.
        let origin_default_port = default_port_for_scheme(origin_scheme);
        let url_default_port = default_port_for_scheme(url.scheme());

        let (origin_host, origin_port) = match origin {
            Origin::Opaque { .. } => (None, None),
            Origin::Tuple { host, port, .. } => (Some((host.kind, host.serialization.as_str())), *port),
        };
        let url_host = url.serialized_host().map(|host| (url.host_kind(), host));

        if origin_host == url_host
            && (origin_port == url.port() || (origin_port == origin_default_port && url.port() == url_default_port))
        {
            //    1. url’s scheme is "https" or "wss"
            if matches!(url.scheme(), "https" | "wss") {
                return MatchResult::Matches;
            }

            //    2. origin’s scheme is "http" and url’s scheme is "http" or "ws"
            if origin_scheme == "http" && matches!(url.scheme(), "http" | "ws") {
                return MatchResult::Matches;
            }
        }
    }

    // 5. Return "Does Not Match".
    MatchResult::DoesNotMatch
}

// https://w3c.github.io/webappsec-csp/#match-url-to-source-list
pub fn does_url_match_source_list_in_origin_with_redirect_count(
    url: &Url,
    source_list: &SourceList<'_>,
    origin: &Origin,
    redirect_count: u8,
) -> MatchResult {
    // 1. Assert: source list is not null.

    // 2. If source list is empty, return "Does Not Match".
    // Spec Note: An empty source list (that is, a directive without a value: script-src, as opposed to script-src
    //            host1) is equivalent to a source list containing 'none', and will not match any URL.
    if source_list.is_empty() {
        return MatchResult::DoesNotMatch;
    }

    // 3. If source list’s size is 1, and source list[0] is an ASCII case-insensitive match for the string "'none'",
    //    return "Does Not Match".
    // Spec Note: The 'none' keyword has no effect when other source expressions are present. That is, the list
    //            « 'none' » does not match any URL. A list consisting of « 'none', https://example.com », on the
    //            other hand, would match https://example.com/.
    if source_list.len() == 1 && equals_ignoring_ascii_case(source_list[0], b"'none'") {
        return MatchResult::DoesNotMatch;
    }

    // 4. For each expression of source list:
    for &expression in source_list {
        // 1. If § 6.7.2.8 Does url match expression in origin with redirect count? returns "Matches" when executed
        //    upon url, expression, origin, and redirect count, return "Matches".
        if does_url_match_expression_in_origin_with_redirect_count(url, expression, origin, redirect_count)
            == MatchResult::Matches
        {
            return MatchResult::Matches;
        }
    }

    // 5. Return "Does Not Match".
    MatchResult::DoesNotMatch
}

// https://w3c.github.io/webappsec-csp/#match-request-to-source-list
fn does_request_match_source_list(
    request: &Request<'_>,
    source_list: &SourceList<'_>,
    policy: &Policy<'_>,
) -> MatchResult {
    // Given a request request, a source list source list, and a policy policy, this algorithm returns the result of
    // executing § 6.7.2.7 Does url match source list in origin with redirect count? on request’s current url, source
    // list, policy’s self-origin, and request’s redirect count.
    // Spec Note: This is generally used in directives' pre-request check algorithms to verify that a given request is
    //            reasonable.
    does_url_match_source_list_in_origin_with_redirect_count(
        request.current_url,
        source_list,
        policy.self_origin,
        request.redirect_count,
    )
}

// https://w3c.github.io/webappsec-csp/#match-response-to-source-list
fn does_response_match_source_list(
    response_url: Option<&Url>,
    request: &Request<'_>,
    source_list: &SourceList<'_>,
    policy: &Policy<'_>,
) -> MatchResult {
    // Given a request request, and a source list source list, and a policy policy, this algorithm returns the result
    // of executing § 6.7.2.7 Does url match source list in origin with redirect count? on response’s url, source list,
    // policy’s self-origin, and request’s redirect count.
    // Spec Note: This is generally used in directives' post-request check algorithms to verify that a given response
    //            is reasonable.
    // FIXME: File spec issue that it does specify to pass in response here.
    does_url_match_source_list_in_origin_with_redirect_count(
        response_url.expect("a response that a directive checks has a URL"),
        source_list,
        policy.self_origin,
        request.redirect_count,
    )
}

// https://w3c.github.io/webappsec-csp/#match-nonce-to-source-list
fn does_nonce_match_source_list(nonce: Utf16StringUnits<'_>, source_list: &SourceList<'_>) -> MatchResult {
    // 1. Assert: source list is not null.

    // 2. If nonce is the empty string, return "Does Not Match".
    if nonce.is_empty() {
        return MatchResult::DoesNotMatch;
    }

    // 3. For each expression of source list:
    for &expression in source_list {
        // 1. If expression matches the nonce-source grammar, and nonce is identical to expression’s base64-value part,
        //    return "Matches".
        if let Some(nonce_source) = parse_source_expression(Production::NonceSource, expression) {
            let base64_value = units_of(
                expression,
                nonce_source.base64_value.expect("a nonce-source has a base64-value"),
            );
            if nonce.len() == base64_value.len()
                && (0..nonce.len()).all(|index| nonce.code_unit_at(index) == base64_value.code_unit_at(index))
            {
                return MatchResult::Matches;
            }
        }
    }

    // 4. Return "Does Not Match".
    MatchResult::DoesNotMatch
}

// https://w3c.github.io/webappsec-csp/#match-integrity-metadata-to-source-list
// Spec Note: Here, we verify only whether the integrity metadata is a non-empty subset of the hash-source sources in
//            source list. We rely on the browser’s enforcement of Subresource Integrity [SRI] to block non-matching
//            resources upon response.
fn does_integrity_metadata_match_source_list(
    integrity_metadata: Utf16StringUnits<'_>,
    source_list: &SourceList<'_>,
) -> MatchResult {
    // 1. Assert: source list is not null.

    // 2. Let integrity expressions be the set of source expressions in source list that match the hash-source grammar.
    let integrity_expressions: Vec<_> = source_list
        .iter()
        .filter_map(|&expression| {
            let hash_source = parse_source_expression(Production::HashSource, expression)?;
            Some((
                units_of(
                    expression,
                    hash_source.hash_algorithm.expect("a hash-source has a hash-algorithm"),
                ),
                units_of(
                    expression,
                    hash_source.base64_value.expect("a hash-source has a base64-value"),
                ),
            ))
        })
        .collect();

    // 3. If integrity expressions is empty, return "Does Not Match".
    if integrity_expressions.is_empty() {
        return MatchResult::DoesNotMatch;
    }

    // 4. Let integrity sources be the result of executing the algorithm defined in SRI § 3.3.3 Parse metadata. on
    //    integrity metadata. [SRI]
    let integrity_metadata: Vec<u16> = (0..integrity_metadata.len())
        .map(|index| integrity_metadata.code_unit_at(index))
        .collect();
    let integrity_sources = sri::parse_metadata(&integrity_metadata);

    // 5. If integrity sources is "no metadata" or an empty set, return "Does Not Match".
    // FIXME: File a spec issue stating that this is targetting an older version of the SRI spec, which does not return
    //        "no metadata", but instead simply just returns an empty list if there is no metadata.
    //        The up-to-date spec is located at https://w3c.github.io/webappsec-subresource-integrity/
    if integrity_sources.is_empty() {
        return MatchResult::DoesNotMatch;
    }

    // 6. For each source of integrity sources:
    for source in &integrity_sources {
        // 1. If integrity expressions does not contain a source expression whose hash-algorithm is an ASCII
        //    case-insensitive match for source’s hash-algorithm, and whose base64-value is identical to source’s
        //    base64-value, return "Does Not Match".
        let contains_match = integrity_expressions.iter().any(|&(hash_algorithm, base64_value)| {
            equals_ignoring_ascii_case(hash_algorithm, source.algorithm.name().as_bytes())
                && equals(base64_value, &source.base64_value)
        });
        if !contains_match {
            return MatchResult::DoesNotMatch;
        }
    }

    // 7. Return "Matches".
    MatchResult::Matches
}

fn contains_strict_dynamic(source_list: &SourceList<'_>) -> bool {
    source_list
        .iter()
        .any(|&expression| equals_ignoring_ascii_case(expression, b"'strict-dynamic'"))
}

// https://w3c.github.io/webappsec-csp/#script-pre-request
fn script_directives_pre_request_check(
    request: &Request<'_>,
    directive: &Directive<'_>,
    policy: &Policy<'_>,
) -> DirectiveResult {
    // 1. If request’s destination is script-like:
    if request.destination_is_script_like() {
        // 1. If the result of executing § 6.7.2.3 Does nonce match source list? on request’s cryptographic nonce
        //    metadata and this directive’s value is "Matches", return "Allowed".
        if does_nonce_match_source_list(request.cryptographic_nonce_metadata, directive.value) == MatchResult::Matches {
            return DirectiveResult::Allowed;
        }

        // 2. If the result of executing § 6.7.2.4 Does integrity metadata match source list? on request’s integrity
        //    metadata and this directive’s value is "Matches", return "Allowed".
        if does_integrity_metadata_match_source_list(request.integrity_metadata, directive.value)
            == MatchResult::Matches
        {
            return DirectiveResult::Allowed;
        }

        // 3. If directive’s value contains a source expression that is an ASCII case-insensitive match for the
        //    "'strict-dynamic'" keyword-source:
        // Spec Note: "'strict-dynamic'" is explained in more detail in § 8.2 Usage of "'strict-dynamic'".
        //            https://w3c.github.io/webappsec-csp/#strict-dynamic-usage
        if contains_strict_dynamic(directive.value) {
            // 1. If the request’s parser metadata is "parser-inserted", return "Blocked".
            //    Otherwise, return "Allowed".
            if request.parser_metadata == Some(ParserMetadata::ParserInserted) {
                return DirectiveResult::Blocked;
            }

            return DirectiveResult::Allowed;
        }

        // 4. If the result of executing § 6.7.2.5 Does request match source list? on request, directive’s value, and
        //    policy, is "Does Not Match", return "Blocked".
        if does_request_match_source_list(request, directive.value, policy) == MatchResult::DoesNotMatch {
            return DirectiveResult::Blocked;
        }
    }

    // 2. Return "Allowed".
    DirectiveResult::Allowed
}

// https://w3c.github.io/webappsec-csp/#script-post-request
fn script_directives_post_request_check(
    request: &Request<'_>,
    response_url: Option<&Url>,
    directive: &Directive<'_>,
    policy: &Policy<'_>,
) -> DirectiveResult {
    // 1. If request’s destination is script-like:
    if request.destination_is_script_like() {
        // 1. If the result of executing § 6.7.2.3 Does nonce match source list? on request’s cryptographic nonce
        //    metadata and this directive’s value is "Matches", return "Allowed".
        if does_nonce_match_source_list(request.cryptographic_nonce_metadata, directive.value) == MatchResult::Matches {
            return DirectiveResult::Allowed;
        }

        // 2. If the result of executing § 6.7.2.4 Does integrity metadata match source list? on request’s integrity
        //    metadata and this directive’s value is "Matches", return "Allowed".
        if does_integrity_metadata_match_source_list(request.integrity_metadata, directive.value)
            == MatchResult::Matches
        {
            return DirectiveResult::Allowed;
        }

        // 3. If directive’s value contains "'strict-dynamic'":
        // FIXME: Should this be case insensitive?
        if contains_strict_dynamic(directive.value) {
            // 1. If request’s parser metadata is not "parser-inserted", return "Allowed".
            //    Otherwise, return "Blocked".
            if request.parser_metadata != Some(ParserMetadata::ParserInserted) {
                return DirectiveResult::Allowed;
            }

            return DirectiveResult::Blocked;
        }

        // 4. If the result of executing § 6.7.2.6 Does response to request match source list? on response, request,
        //    directive’s value, and policy, is "Does Not Match", return "Blocked".
        if does_response_match_source_list(response_url, request, directive.value, policy) == MatchResult::DoesNotMatch
        {
            return DirectiveResult::Blocked;
        }
    }

    // 2. Return "Allowed".
    DirectiveResult::Allowed
}

/// § 6.8.4 Should fetch directive execute on the effective directive for request, the name of the directive and
/// policy, which the pre-request and post-request checks of the fetch directives start with.
fn should_execute_for_request(
    request: &Request<'_>,
    directive_name: DirectiveKind,
    policy: &Policy<'_>,
) -> ShouldExecute {
    let name = get_the_effective_directive_for_request(request.initiator, request.destination);
    should_fetch_directive_execute(name, directive_name, policy.directive_names())
}

// https://w3c.github.io/webappsec-csp/#directive-pre-request-check
// A pre-request check, which takes a request and a policy as an argument, and is executed during § 4.1.2 Should
// request be blocked by Content Security Policy?. This algorithm returns "Allowed" unless otherwise specified.
pub fn pre_request_check(directive: &Directive<'_>, request: &Request<'_>, policy: &Policy<'_>) -> DirectiveResult {
    use DirectiveKind::*;

    match directive.kind {
        // https://w3c.github.io/webappsec-csp/#child-src-pre-request
        // https://w3c.github.io/webappsec-csp/#default-src-pre-request
        ChildSrc | DefaultSrc => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            let name = get_the_effective_directive_for_request(request.initiator, request.destination);

            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, child-src (default-src)
            //    and policy is "No", return "Allowed".
            if should_fetch_directive_execute(name, directive.kind, policy.directive_names()) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. Return the result of executing the pre-request check for the directive whose name is name on request
            //    and policy, using this directive’s value for the comparison.
            let kind = name.expect("a fetch directive only executes for a request with an effective directive");
            pre_request_check(&Directive { kind, ..*directive }, request, policy)
        }
        // https://w3c.github.io/webappsec-csp/#connect-src-pre-request
        // https://w3c.github.io/webappsec-csp/#font-src-pre-request
        // https://w3c.github.io/webappsec-csp/#frame-src-pre-request
        // https://w3c.github.io/webappsec-csp/#img-src-pre-request
        // https://w3c.github.io/webappsec-csp/#manifest-src-pre-request
        // https://w3c.github.io/webappsec-csp/#media-src-pre-request
        // https://w3c.github.io/webappsec-csp/#object-src-pre-request
        // https://w3c.github.io/webappsec-csp/#worker-src-pre-request
        ConnectSrc | FontSrc | FrameSrc | ImgSrc | ManifestSrc | MediaSrc | ObjectSrc | WorkerSrc => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, connect-src (this
            //    directive's name) and policy is "No", return "Allowed".
            if should_execute_for_request(request, directive.kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. If the result of executing § 6.7.2.5 Does request match source list? on request, this directive’s
            //    value, and policy, is "Does Not Match", return "Blocked".
            if does_request_match_source_list(request, directive.value, policy) == MatchResult::DoesNotMatch {
                return DirectiveResult::Blocked;
            }

            // 4. Return "Allowed".
            DirectiveResult::Allowed
        }
        // https://w3c.github.io/webappsec-csp/#script-src-pre-request
        // https://w3c.github.io/webappsec-csp/#script-src-elem-pre-request
        ScriptSrc | ScriptSrcElem => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, script-src
            //    (script-src-elem) and policy is "No", return "Allowed".
            if should_execute_for_request(request, directive.kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. Return the result of executing § 6.7.1.1 Script directives pre-request check on request, this
            //    directive, and policy.
            script_directives_pre_request_check(request, directive, policy)
        }
        // https://w3c.github.io/webappsec-csp/#style-src-pre-request
        // https://w3c.github.io/webappsec-csp/#style-src-elem-pre-request
        StyleSrc | StyleSrcElem => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, style-src (style-src-elem)
            //    and policy is "No", return "Allowed".
            if should_execute_for_request(request, directive.kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. If the result of executing § 6.7.2.3 Does nonce match source list? on request’s cryptographic nonce
            //    metadata and this directive’s value is "Matches", return "Allowed".
            if does_nonce_match_source_list(request.cryptographic_nonce_metadata, directive.value)
                == MatchResult::Matches
            {
                return DirectiveResult::Allowed;
            }

            // 4. If the result of executing § 6.7.2.5 Does request match source list? on request, this directive’s
            //    value, and policy, is "Does Not Match", return "Blocked".
            if does_request_match_source_list(request, directive.value, policy) == MatchResult::DoesNotMatch {
                return DirectiveResult::Blocked;
            }

            // 5. Return "Allowed".
            DirectiveResult::Allowed
        }
        _ => DirectiveResult::Allowed,
    }
}

// https://w3c.github.io/webappsec-csp/#directive-post-request-check
// A post-request check, which takes a request, a response, and a policy as arguments, and is executed during § 4.1.3
// Should response to request be blocked by Content Security Policy?. This algorithm returns "Allowed" unless otherwise
// specified.
pub fn post_request_check(
    directive: &Directive<'_>,
    request: &Request<'_>,
    response_url: Option<&Url>,
    policy: &Policy<'_>,
) -> DirectiveResult {
    use DirectiveKind::*;

    match directive.kind {
        // https://w3c.github.io/webappsec-csp/#child-src-post-request
        // https://w3c.github.io/webappsec-csp/#default-src-post-request
        ChildSrc | DefaultSrc => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            let name = get_the_effective_directive_for_request(request.initiator, request.destination);

            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, child-src (default-src)
            //    and policy is "No", return "Allowed".
            if should_fetch_directive_execute(name, directive.kind, policy.directive_names()) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. Return the result of executing the post-request check for the directive whose name is name on
            //    request, response, and policy, using this directive’s value for the comparison.
            let kind = name.expect("a fetch directive only executes for a request with an effective directive");
            post_request_check(&Directive { kind, ..*directive }, request, response_url, policy)
        }
        // https://w3c.github.io/webappsec-csp/#connect-src-post-request
        // https://w3c.github.io/webappsec-csp/#font-src-post-request
        // https://w3c.github.io/webappsec-csp/#frame-src-post-request
        // https://w3c.github.io/webappsec-csp/#img-src-post-request
        // https://w3c.github.io/webappsec-csp/#manifest-src-post-request
        // https://w3c.github.io/webappsec-csp/#media-src-post-request
        // https://w3c.github.io/webappsec-csp/#object-src-post-request
        // https://w3c.github.io/webappsec-csp/#worker-src-post-request
        ConnectSrc | FontSrc | FrameSrc | ImgSrc | ManifestSrc | MediaSrc | ObjectSrc | WorkerSrc => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, connect-src (this
            //    directive's name) and policy is "No", return "Allowed".
            if should_execute_for_request(request, directive.kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. If the result of executing § 6.7.2.6 Does response to request match source list? on response,
            //    request, this directive’s value, and policy, is "Does Not Match", return "Blocked".
            if does_response_match_source_list(response_url, request, directive.value, policy)
                == MatchResult::DoesNotMatch
            {
                return DirectiveResult::Blocked;
            }

            // 4. Return "Allowed".
            DirectiveResult::Allowed
        }
        // https://w3c.github.io/webappsec-csp/#script-src-post-request
        // https://w3c.github.io/webappsec-csp/#script-src-elem-post-request
        ScriptSrc | ScriptSrcElem => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, script-src
            //    (script-src-elem) and policy is "No", return "Allowed".
            if should_execute_for_request(request, directive.kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. Return the result of executing § 6.7.1.2 Script directives post-request check on request, response,
            //    and this directive.
            script_directives_post_request_check(request, response_url, directive, policy)
        }
        // https://w3c.github.io/webappsec-csp/#style-src-post-request
        // https://w3c.github.io/webappsec-csp/#style-src-elem-post-request
        StyleSrc | StyleSrcElem => {
            // 1. Let name be the result of executing § 6.8.1 Get the effective directive for request on request.
            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, style-src (style-src-elem)
            //    and policy is "No", return "Allowed".
            if should_execute_for_request(request, directive.kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. If the result of executing § 6.7.2.3 Does nonce match source list? on request’s cryptographic nonce
            //    metadata and this directive’s value is "Matches", return "Allowed".
            if does_nonce_match_source_list(request.cryptographic_nonce_metadata, directive.value)
                == MatchResult::Matches
            {
                return DirectiveResult::Allowed;
            }

            // 4. If the result of executing § 6.7.2.6 Does response to request match source list? on response,
            //    request, this directive’s value, and policy, is "Does Not Match", return "Blocked".
            if does_response_match_source_list(response_url, request, directive.value, policy)
                == MatchResult::DoesNotMatch
            {
                return DirectiveResult::Blocked;
            }

            // 5. Return "Allowed".
            DirectiveResult::Allowed
        }
        _ => DirectiveResult::Allowed,
    }
}

// https://w3c.github.io/webappsec-csp/#does-resource-hint-violate-policy
fn does_resource_hint_request_violate_policy(request: &Request<'_>, policy: &Policy<'_>) -> bool {
    // 1. Let defaultDirective be policy’s first directive whose name is "default-src".
    // 2. If defaultDirective does not exist, return "Does Not Violate".
    if !policy.directive_names().any(|name| name == DirectiveKind::DefaultSrc) {
        return false;
    }

    // 3. For each directive of policy:
    for directive in policy.directives {
        // 1. If directive’s name is not one of the following:
        //    * child-src
        //    * connect-src
        //    * font-src
        //    * frame-src
        //    * img-src
        //    * manifest-src
        //    * media-src
        //    * object-src
        //    * script-src
        //    * script-src-elem
        //    * style-src
        //    * style-src-elem
        //    * worker-src
        //    then continue.
        use DirectiveKind::*;
        if !matches!(
            directive.kind,
            ChildSrc
                | ConnectSrc
                | FontSrc
                | FrameSrc
                | ImgSrc
                | ManifestSrc
                | MediaSrc
                | ObjectSrc
                | ScriptSrc
                | ScriptSrcElem
                | StyleSrc
                | StyleSrcElem
                | WorkerSrc
        ) {
            continue;
        }

        // 2. Assert: directive’s value is a source list.

        // 3. Let result be the result of executing § 6.7.2.5 Does request match source list? on request, directive’s
        //    value, and self-origin.
        let result = does_request_match_source_list(request, directive.value, policy);

        // 4. If result is "Allowed", then return "Does Not Violate".
        // NB: Does request match source list? returns "Matches" or "Does Not Match", and a request that matches is
        //     allowed.
        if result == MatchResult::Matches {
            return false;
        }
    }

    // AD-HOC: A request that matches the source list of defaultDirective does not violate the policy either, matching
    //         other engines. Otherwise, the policy blocks every resource hint that only defaultDirective allows.
    if let Some(default_directive) = policy
        .directives
        .iter()
        .find(|directive| directive.kind == DirectiveKind::DefaultSrc)
        && does_request_match_source_list(request, default_directive.value, policy) == MatchResult::Matches
    {
        return false;
    }

    // 4. Return defaultDirective.
    true
}

/// Whether the request violates the policy.
// https://w3c.github.io/webappsec-csp/#does-request-violate-policy
pub fn does_request_violate_policy(request: &Request<'_>, policy: &Policy<'_>) -> bool {
    // 1. If request’s initiator is "prefetch", then return the result of executing § 6.7.2.2 Does resource hint
    //    request violate policy? on request and policy.
    if request.initiator == Some(Initiator::Prefetch) {
        return does_resource_hint_request_violate_policy(request, policy);
    }

    // 2. Let violates be "Does Not Violate".
    let mut violates = false;

    // 3. For each directive of policy:
    for directive in policy.directives {
        // 1. Let result be the result of executing directive’s pre-request check on request and policy.
        let result = pre_request_check(directive, request, policy);

        // 2. If result is "Blocked", then let violates be directive.
        if result == DirectiveResult::Blocked {
            violates = true;
        }
    }

    // 4. Return violates.
    violates
}

/// The number of directives of the policy whose post-request check blocks the response to the request.
// https://w3c.github.io/webappsec-csp/#should-block-response
pub fn count_directives_blocking_response(
    request: &Request<'_>,
    response_url: Option<&Url>,
    policy: &Policy<'_>,
) -> usize {
    // 1. For each directive of policy:
    //     1. If the result of executing directive’s post-request check is "Blocked", then:
    policy
        .directives
        .iter()
        .filter(|directive| post_request_check(directive, request, response_url, policy) == DirectiveResult::Blocked)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use liburl_rust::{BasicParseOptions, basic_parse};

    fn url(string: &str) -> Url {
        basic_parse(string, BasicParseOptions::new()).unwrap()
    }

    fn source_list<'a>(expressions: &'a [&'a str]) -> Vec<Utf16StringUnits<'a>> {
        expressions
            .iter()
            .map(|expression| Utf16StringUnits::Ascii(expression.as_bytes()))
            .collect()
    }

    fn matches(url_string: &str, expressions: &[&str], origin: &str, redirect_count: u8) -> bool {
        does_url_match_source_list_in_origin_with_redirect_count(
            &url(url_string),
            &source_list(expressions),
            &url(origin).origin(),
            redirect_count,
        ) == MatchResult::Matches
    }

    const ORIGIN: &str = "https://example.com/";

    #[test]
    fn empty_and_none_source_lists() {
        assert!(!matches("https://example.com/", &[], ORIGIN, 0));
        assert!(!matches("https://example.com/", &["'NONE'"], ORIGIN, 0));
        assert!(matches(
            "https://example.com/",
            &["'none'", "https://example.com"],
            ORIGIN,
            0
        ));
    }

    #[test]
    fn wildcard() {
        assert!(matches("http://other.test/", &["*"], ORIGIN, 0));
        assert!(!matches("data:text/plain,a", &["*"], ORIGIN, 0));
        assert!(matches("data:text/plain,a", &["*"], "data:text/plain,b", 0) == false);
        assert!(matches("ftp://example.com/", &["*"], "ftp://example.com/", 0));
    }

    #[test]
    fn scheme_sources_and_upgrades() {
        assert!(matches("data:text/plain,a", &["DATA:"], ORIGIN, 0));
        assert!(matches("https://a.test/", &["http:"], ORIGIN, 0));
        assert!(!matches("http://a.test/", &["https:"], ORIGIN, 0));
        assert!(matches("wss://a.test/", &["ws:"], ORIGIN, 0));
        assert!(matches("https://a.test/", &["ws:"], ORIGIN, 0));
        assert!(matches("https://a.test/", &["wss:"], ORIGIN, 0));
        assert!(!matches("http://a.test/", &["wss:"], ORIGIN, 0));
    }

    #[test]
    fn host_sources() {
        assert!(matches("https://EXAMPLE.com/", &["Example.COM"], ORIGIN, 0));
        assert!(matches("https://a.example.com/", &["*.example.com"], ORIGIN, 0));
        assert!(!matches("https://example.com/", &["*.example.com"], ORIGIN, 0));
        assert!(matches(
            "https://a.b.example.com/",
            &["https://*.example.com"],
            ORIGIN,
            0
        ));
        // A host-source without a scheme-part takes the scheme of the origin, which may be upgraded.
        assert!(!matches("http://example.com/", &["example.com"], ORIGIN, 0));
        assert!(matches(
            "https://example.com/",
            &["example.com"],
            "http://example.com/",
            0
        ));
        assert!(!matches(
            "https://example.com/",
            &["example.com"],
            "data:text/plain,a",
            0
        ));
        // INTEROP: IP addresses match as strings.
        assert!(matches("http://127.0.0.1/", &["http://127.0.0.1"], ORIGIN, 0));
        assert!(matches("http://10.0.0.1/", &["http://*.0.0.1"], ORIGIN, 0));
        assert!(!matches("http://[::1]/", &["http://::1"], ORIGIN, 0));
        assert!(matches("http://[::1]/", &["http://*"], ORIGIN, 0));
        assert!(!matches("foo://opaque/", &["foo://opaque"], ORIGIN, 0));
        assert!(!matches("foo:///", &["foo://*"], ORIGIN, 0));
    }

    #[test]
    fn host_sources_that_name_an_extension() {
        const EXTENSION: &str = "moz-extension://c0ffee00-0000-4000-8000-000000000001";
        for expression in [
            EXTENSION,
            "MOZ-EXTENSION://C0FFEE00-0000-4000-8000-000000000001",
            "moz-extension://c0ffee00-0000-4000-8000-000000000001/",
            "moz-extension://c0ffee00-0000-4000-8000-000000000001:*",
            "moz-extension://*",
            "moz-extension:",
        ] {
            assert!(matches(EXTENSION, &[expression], ORIGIN, 0), "{expression}");
        }
        for expression in [
            "moz-extension://c0ffee00-0000-4000-8000-000000000002",
            "moz-extension://*.c0ffee00-0000-4000-8000-000000000001",
            "moz-extension://c0ffee00-0000-4000-8000-000000000001:1",
            "https://c0ffee00-0000-4000-8000-000000000001",
            "c0ffee00-0000-4000-8000-000000000001",
            "https://*",
            "*",
        ] {
            assert!(!matches(EXTENSION, &[expression], ORIGIN, 0), "{expression}");
        }
    }

    #[test]
    fn port_parts() {
        assert!(matches("https://example.com/", &["example.com:443"], ORIGIN, 0));
        assert!(matches("https://example.com:8443/", &["example.com:*"], ORIGIN, 0));
        assert!(!matches("https://example.com:8443/", &["example.com"], ORIGIN, 0));
        assert!(matches("https://example.com:8443/", &["example.com:08443"], ORIGIN, 0));
        assert!(!matches(
            "https://example.com:8443/",
            &["example.com:99999999999"],
            ORIGIN,
            0
        ));
        // NB: An explicit port matches the default port of the scheme of the URL, also after an upgrade.
        assert!(matches("https://example.com/", &["http://example.com:443"], ORIGIN, 0));
    }

    #[test]
    fn path_parts() {
        assert!(matches("https://example.com/a/b.js", &["example.com/a/"], ORIGIN, 0));
        assert!(matches(
            "https://example.com/a/b.js",
            &["example.com/a/b.js"],
            ORIGIN,
            0
        ));
        assert!(!matches("https://example.com/a/b.js", &["example.com/a"], ORIGIN, 0));
        assert!(!matches(
            "https://example.com/a/b.js",
            &["example.com/a/c.js"],
            ORIGIN,
            0
        ));
        assert!(matches("https://example.com/a%20b", &["example.com/a%20b"], ORIGIN, 0));
        assert!(matches("https://example.com/a%41", &["example.com/aA"], ORIGIN, 0));
        assert!(matches("https://example.com/", &["example.com/"], ORIGIN, 0));
        assert!(matches("https://example.com/x", &["example.com/"], ORIGIN, 0));
        // The path is not checked after a redirect.
        assert!(matches("https://example.com/c.js", &["example.com/a/b.js"], ORIGIN, 1));
    }

    #[test]
    fn self_keyword() {
        assert!(matches("https://example.com/x", &["'SELF'"], ORIGIN, 0));
        assert!(!matches("https://other.test/", &["'self'"], ORIGIN, 0));
        assert!(matches("https://example.com/", &["'self'"], "http://example.com/", 0));
        assert!(matches("wss://example.com/", &["'self'"], "http://example.com/", 0));
        assert!(matches("ws://example.com/", &["'self'"], "http://example.com/", 0));
        assert!(!matches("http://example.com/", &["'self'"], ORIGIN, 0));
        assert!(!matches(
            "https://example.com:8443/",
            &["'self'"],
            "http://example.com/",
            0
        ));
        assert!(matches(
            "https://example.com:8443/",
            &["'self'"],
            "http://example.com:8443/",
            0
        ));
        assert!(!matches("blob:https://example.com/a", &["'self'"], ORIGIN, 0));
        assert!(!matches("data:text/plain,a", &["'self'"], "data:text/plain,a", 0));
    }

    fn request<'a>(
        current_url: &'a Url,
        destination: Option<Destination>,
        nonce: &'a str,
        integrity: &'a str,
    ) -> Request<'a> {
        Request {
            current_url,
            redirect_count: 0,
            initiator: None,
            destination,
            parser_metadata: Some(ParserMetadata::ParserInserted),
            cryptographic_nonce_metadata: Utf16StringUnits::Ascii(nonce.as_bytes()),
            integrity_metadata: Utf16StringUnits::Ascii(integrity.as_bytes()),
        }
    }

    #[test]
    fn effective_directives() {
        assert_eq!(
            get_the_effective_directive_for_request(Some(Initiator::Download), None),
            None
        );
        assert_eq!(
            get_the_effective_directive_for_request(Some(Initiator::Prefetch), Some(Destination::Image)),
            Some(DirectiveKind::DefaultSrc)
        );
        assert_eq!(
            get_the_effective_directive_for_request(None, None),
            Some(DirectiveKind::ConnectSrc)
        );
        assert_eq!(
            get_the_effective_directive_for_request(None, Some(Destination::Document)),
            None
        );
        assert_eq!(
            get_the_effective_directive_for_request(None, Some(Destination::Report)),
            None
        );
        assert_eq!(
            get_the_effective_directive_for_request(None, Some(Destination::Text)),
            Some(DirectiveKind::ConnectSrc)
        );
        assert_eq!(
            get_the_effective_directive_for_request(None, Some(Destination::Xslt)),
            Some(DirectiveKind::ScriptSrcElem)
        );
        assert_eq!(
            get_the_effective_directive_for_request(None, Some(Destination::SharedWorker)),
            Some(DirectiveKind::WorkerSrc)
        );
    }

    #[test]
    fn fallback_and_should_execute() {
        use DirectiveKind::*;
        assert_eq!(
            get_fetch_directive_fallback_list(Some(WorkerSrc)),
            &[WorkerSrc, ChildSrc, ScriptSrc, DefaultSrc]
        );
        assert_eq!(get_fetch_directive_fallback_list(Some(BaseUri)), &[]);
        assert_eq!(get_fetch_directive_fallback_list(None), &[]);

        let names = [DefaultSrc, ScriptSrc];
        assert_eq!(
            should_fetch_directive_execute(Some(ScriptSrcElem), ScriptSrc, names.into_iter()),
            ShouldExecute::Yes
        );
        assert_eq!(
            should_fetch_directive_execute(Some(ScriptSrcElem), DefaultSrc, names.into_iter()),
            ShouldExecute::No
        );
        assert_eq!(
            should_fetch_directive_execute(Some(ImgSrc), DefaultSrc, names.into_iter()),
            ShouldExecute::Yes
        );
        assert_eq!(
            should_fetch_directive_execute(None, DefaultSrc, names.into_iter()),
            ShouldExecute::No
        );
    }

    // SHA-256 of "Hello, world!", in base64.
    const HELLO_SHA256: &str = "MV9b23bQeMQ7isAGTkoBZGO/Ap6JNi5c6Gzkb/rzQag=";

    #[test]
    fn pre_request_checks() {
        let self_origin = url(ORIGIN).origin();
        let script_url = url("https://cdn.test/a.js");
        let hash = format!("'sha256-{HELLO_SHA256}'");
        let value = ["'self'", "'nonce-abc'", hash.as_str()];
        let value = source_list(&value);
        let directives = [Directive {
            kind: DirectiveKind::DefaultSrc,
            value: &value,
        }];
        let policy = Policy {
            directives: &directives,
            self_origin: &self_origin,
        };

        // default-src runs the check of the effective directive, script-src-elem.
        let blocked = request(&script_url, Some(Destination::Script), "", "");
        assert!(does_request_violate_policy(&blocked, &policy));
        let with_nonce = request(&script_url, Some(Destination::Script), "abc", "");
        assert!(!does_request_violate_policy(&with_nonce, &policy));
        let integrity = format!("sha256-{HELLO_SHA256}");
        let with_integrity = request(&script_url, Some(Destination::Script), "", &integrity);
        assert!(!does_request_violate_policy(&with_integrity, &policy));
        let with_other_integrity = request(&script_url, Some(Destination::Script), "", "sha384-abc");
        assert!(does_request_violate_policy(&with_other_integrity, &policy));
        // A nonce is not checked for images.
        let image = request(&script_url, Some(Destination::Image), "abc", "");
        assert!(does_request_violate_policy(&image, &policy));
        // A download has no effective directive.
        let mut download = request(&script_url, None, "", "");
        download.initiator = Some(Initiator::Download);
        assert!(!does_request_violate_policy(&download, &policy));
    }

    #[test]
    fn strict_dynamic() {
        let self_origin = url(ORIGIN).origin();
        let script_url = url("https://cdn.test/a.js");
        let value = source_list(&["'STRICT-DYNAMIC'"]);
        let directives = [Directive {
            kind: DirectiveKind::ScriptSrc,
            value: &value,
        }];
        let policy = Policy {
            directives: &directives,
            self_origin: &self_origin,
        };
        let mut script = request(&script_url, Some(Destination::Script), "", "");
        assert!(does_request_violate_policy(&script, &policy));
        script.parser_metadata = Some(ParserMetadata::NotParserInserted);
        assert!(!does_request_violate_policy(&script, &policy));
        script.parser_metadata = None;
        assert!(!does_request_violate_policy(&script, &policy));
    }

    #[test]
    fn resource_hints_match_the_source_list_of_any_fetch_directive() {
        let self_origin = url(ORIGIN).origin();
        let image_url = url("https://cdn.test/a.png");
        let none = source_list(&["'none'"]);
        let cdn = source_list(&["https://cdn.test"]);
        let any = source_list(&["*"]);
        let prefetch_violates = |directives: &[Directive<'_>]| {
            let policy = Policy {
                directives,
                self_origin: &self_origin,
            };
            let mut prefetch = request(&image_url, None, "", "");
            prefetch.initiator = Some(Initiator::Prefetch);
            does_request_violate_policy(&prefetch, &policy)
        };
        let directive = |kind, value| Directive { kind, value };

        assert!(prefetch_violates(&[directive(DirectiveKind::DefaultSrc, &none)]));
        assert!(prefetch_violates(&[
            directive(DirectiveKind::DefaultSrc, &none),
            directive(DirectiveKind::ImgSrc, &none),
        ]));
        assert!(!prefetch_violates(&[
            directive(DirectiveKind::DefaultSrc, &none),
            directive(DirectiveKind::ImgSrc, &cdn),
        ]));
        assert!(!prefetch_violates(&[
            directive(DirectiveKind::DefaultSrc, &none),
            directive(DirectiveKind::ConnectSrc, &any),
        ]));

        assert!(!prefetch_violates(&[directive(DirectiveKind::DefaultSrc, &cdn)]));
        assert!(prefetch_violates(&[
            directive(DirectiveKind::DefaultSrc, &none),
            directive(DirectiveKind::BaseUri, &any),
            directive(DirectiveKind::ScriptSrcAttr, &any),
        ]));

        assert!(!prefetch_violates(&[directive(DirectiveKind::ImgSrc, &none)]));
    }

    #[test]
    fn post_request_checks() {
        let self_origin = url(ORIGIN).origin();
        let request_url = url("https://example.com/style.css");
        let response_url = url("https://cdn.test/style.css");
        let self_only = source_list(&["'self'"]);
        let self_or_nonce = source_list(&["'self'", "'nonce-abc'"]);
        let nonce = source_list(&["'nonce-abc'"]);
        let directives = [
            Directive {
                kind: DirectiveKind::StyleSrc,
                value: &self_or_nonce,
            },
            Directive {
                kind: DirectiveKind::DefaultSrc,
                value: &self_only,
            },
            Directive {
                kind: DirectiveKind::ChildSrc,
                value: &nonce,
            },
        ];
        let policy = Policy {
            directives: &directives,
            self_origin: &self_origin,
        };
        let style = request(&request_url, Some(Destination::Style), "", "");
        // style-src blocks; default-src does not execute next to style-src; child-src does not govern styles.
        assert_eq!(
            count_directives_blocking_response(&style, Some(&response_url), &policy),
            1
        );
        let style_with_nonce = request(&request_url, Some(Destination::Style), "abc", "");
        assert_eq!(
            count_directives_blocking_response(&style_with_nonce, Some(&response_url), &policy),
            0
        );

        let frame = request(&request_url, Some(Destination::IFrame), "", "");
        // child-src runs the check of frame-src, whose source list has no host-source.
        assert_eq!(
            count_directives_blocking_response(&frame, Some(&response_url), &policy),
            1
        );
    }
}
