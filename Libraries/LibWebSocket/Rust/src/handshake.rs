/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The opening handshake of a client: https://datatracker.ietf.org/doc/html/rfc6455#section-4.1

use libcrypto_rust::{ShaHashKind, sha_digest};
use libhttp_rust::http::is_http_whitespace;

use crate::connection_info::ConnectionInfo;

/// The longest response to the opening handshake that we accept, headers included.
pub(crate) const MAXIMUM_HANDSHAKE_RESPONSE_SIZE: usize = 300 * 1024;

const HEADER_TERMINATOR: &[u8] = b"\r\n\r\n";

// NB: AK's base64 encoder is in the C++ half of AK, which the unit tests of a crate do not link.
fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);

        output.push(ALPHABET[usize::from(first >> 2)] as char);
        output.push(ALPHABET[usize::from((first & 0x03) << 4 | second >> 4)] as char);
        if chunk.len() > 1 {
            output.push(ALPHABET[usize::from((second & 0x0f) << 2 | third >> 6)] as char);
        } else {
            output.push('=');
        }
        if chunk.len() > 2 {
            output.push(ALPHABET[usize::from(third & 0x3f)] as char);
        } else {
            output.push('=');
        }
    }
    output
}

/// The value of the `Sec-WebSocket-Key` header for a 16-byte nonce.
pub(crate) fn key_for_nonce(nonce: &[u8; 16]) -> String {
    encode_base64(nonce)
}

/// The value of the `Sec-WebSocket-Accept` header that answers a `Sec-WebSocket-Key` header.
pub(crate) fn accept_for_key(key: &str) -> String {
    let mut accept_input = Vec::with_capacity(key.len() + 36);
    accept_input.extend_from_slice(key.as_bytes());
    accept_input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let digest = sha_digest(ShaHashKind::Sha1, &accept_input).expect("SHA-1 digests any input");
    encode_base64(&digest)
}

fn append_header(request: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    request.extend_from_slice(name);
    request.push(b':');
    if !value.is_empty() {
        request.push(b' ');
        request.extend_from_slice(value);
    }
    request.extend_from_slice(b"\r\n");
}

/// Whether a header is one of the four that make a request an opening handshake, which the caller does not get to
/// choose.
pub fn is_handshake_header(name: &[u8]) -> bool {
    const HANDSHAKE_HEADERS: [&[u8]; 4] = [
        b"Upgrade",
        b"Connection",
        b"Sec-WebSocket-Version",
        b"Sec-WebSocket-Key",
    ];
    HANDSHAKE_HEADERS
        .iter()
        .any(|handshake_header| name.eq_ignore_ascii_case(handshake_header))
}

/// The HTTP request that asks the server to upgrade the connection.
pub(crate) fn build_request(connection: &ConnectionInfo, key: &str) -> Vec<u8> {
    let has_header = |name: &[u8]| {
        connection
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case(name))
    };

    let mut request = Vec::new();

    // 2. and 3. GET /resource name/ HTTP/1.1
    request.extend_from_slice(b"GET ");
    request.extend_from_slice(&connection.resource_name);
    request.extend_from_slice(b" HTTP/1.1\r\n");

    // 4. Host
    // NB: A header of the caller replaces one of these two.
    if !has_header(b"Host") {
        append_header(&mut request, b"Host", &connection.host);
    }
    if !has_header(b"Accept") {
        append_header(&mut request, b"Accept", b"*/*");
    }

    // 5. and 6. Connection Upgrade
    append_header(&mut request, b"Upgrade", b"websocket");
    append_header(&mut request, b"Connection", b"Upgrade");

    // 9. Websocket version
    append_header(&mut request, b"Sec-WebSocket-Version", b"13");

    // 7. 16-byte nonce encoded as Base64
    append_header(&mut request, b"Sec-WebSocket-Key", key.as_bytes());

    // 8. Origin (optional field)
    if !connection.origin.is_empty() {
        append_header(&mut request, b"Origin", &connection.origin);
    }

    // 12. Additional headers
    for header in &connection.headers {
        if is_handshake_header(&header.name) {
            continue;
        }
        append_header(&mut request, &header.name, &header.value);
    }

    // 10. Websocket protocol (optional field)
    if !connection.protocols.is_empty() {
        append_header(
            &mut request,
            b"Sec-WebSocket-Protocol",
            &connection.protocols.join(&b","[..]),
        );
    }

    // 11. Websocket extensions (optional field)
    if !connection.extensions.is_empty() {
        append_header(
            &mut request,
            b"Sec-WebSocket-Extensions",
            &connection.extensions.join(&b","[..]),
        );
    }

    request.extend_from_slice(b"\r\n");
    request
}

pub(crate) enum Response {
    /// The end of the headers has not arrived yet.
    Incomplete,
    /// The server accepted the upgrade. Its response is the first `length` bytes, and frames follow.
    Accepted {
        length: usize,
        subprotocol: Option<Vec<u8>>,
    },
    /// The connection is to be failed, for the reason given.
    Rejected(&'static str),
}

fn trim_http_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes
        && is_http_whitespace(*first)
    {
        bytes = rest;
    }
    while let [rest @ .., last] = bytes
        && is_http_whitespace(*last)
    {
        bytes = rest;
    }
    bytes
}

fn contains_header_token(value: &[u8], token: &[u8]) -> bool {
    value
        .split(|&byte| byte == b',')
        .any(|part| trim_http_whitespace(part).eq_ignore_ascii_case(token))
}

/// Validates the response of the server to the request that carried `key`. The server handshake message is defined in
/// the third list of section 4.1.
pub(crate) fn parse_response(buffered_data: &[u8], connection: &ConnectionInfo, key: &str) -> Response {
    let Some(end) = buffered_data
        .windows(HEADER_TERMINATOR.len())
        .position(|window| window == HEADER_TERMINATOR)
    else {
        if buffered_data.len() > MAXIMUM_HANDSHAKE_RESPONSE_SIZE {
            return Response::Rejected("Server HTTP Handshake is too long");
        }
        return Response::Incomplete;
    };
    if end > MAXIMUM_HANDSHAKE_RESPONSE_SIZE {
        return Response::Rejected("Server HTTP Handshake is too long");
    }

    let mut lines = buffered_data[..end].split_inclusive(|&byte| byte == b'\n').map(|line| {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        line.strip_suffix(b"\r").unwrap_or(line)
    });

    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.split(|&byte| byte == b' ');
    let (Some(version), Some(status)) = (parts.next(), parts.next()) else {
        return Response::Rejected("Server HTTP Handshake status line is malformed");
    };
    if version != b"HTTP/1.1" {
        return Response::Rejected("Server HTTP Handshake uses an HTTP version that isn't supported");
    }
    // 1. If the status code is not 101, handle as per HTTP procedures.
    // FIXME: This could be a redirect or a 401 authentication request, which we do not handle.
    if status != b"101" {
        return Response::Rejected("Server HTTP Handshake returned a status that isn't supported");
    }

    let mut upgrade = None;
    let mut has_upgrade_token = false;
    let mut accept = None;
    let mut has_conflicting_accept = false;
    let mut subprotocol = None;
    for line in lines {
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            return Response::Rejected("Server HTTP Handshake has an invalid header line");
        };
        let name = &line[..colon];
        let value = trim_http_whitespace(&line[colon + 1..]);

        if name.eq_ignore_ascii_case(b"Upgrade") {
            upgrade.get_or_insert(value);
        } else if name.eq_ignore_ascii_case(b"Connection") {
            has_upgrade_token |= contains_header_token(value, b"Upgrade");
        } else if name.eq_ignore_ascii_case(b"Sec-WebSocket-Accept") {
            has_conflicting_accept |= *accept.get_or_insert(value) != value;
        } else if name.eq_ignore_ascii_case(b"Sec-WebSocket-Extensions") {
            // 5. If the response includes a |Sec-WebSocket-Extensions| header field and this header field indicates
            //    the use of an extension that was not present in the client's handshake (the server has indicated an
            //    extension not requested by the client), the client MUST _Fail the WebSocket Connection_.
            // NB: RFC 9110, section 5.6.1.2, has a recipient ignore the empty elements of a list.
            for extension in value.split(|&byte| byte == b',') {
                let extension = trim_http_whitespace(extension);
                if extension.is_empty() {
                    continue;
                }
                if !connection
                    .extensions
                    .iter()
                    .any(|requested_extension| extension.eq_ignore_ascii_case(requested_extension))
                {
                    return Response::Rejected("Server HTTP Handshake uses an extension that wasn't requested");
                }
            }
        } else if name.eq_ignore_ascii_case(b"Sec-WebSocket-Protocol") {
            // 6. If the response includes a |Sec-WebSocket-Protocol| header field and this header field indicates the
            //    use of a subprotocol that was not present in the client's handshake (the server has indicated a
            //    subprotocol not requested by the client), the client MUST _Fail the WebSocket Connection_.
            // Additionally, Section 4.2.2 says this is "Either a single value representing the subprotocol the server
            // is ready to use or null."
            if !connection.protocols.iter().any(|protocol| protocol == value) {
                return Response::Rejected("Server HTTP Handshake uses a subprotocol that wasn't requested");
            }
            if subprotocol.is_some() {
                return Response::Rejected("Server HTTP Handshake selects more than one subprotocol");
            }
            subprotocol = Some(value.to_vec());
        }
    }

    // 2. If the response lacks an |Upgrade| header field or the |Upgrade| header field contains a value that is not an
    //    ASCII case-insensitive match for the value "websocket", the client MUST _Fail the WebSocket Connection_.
    if !upgrade.is_some_and(|upgrade| upgrade.eq_ignore_ascii_case(b"websocket")) {
        return Response::Rejected("Server HTTP Handshake has no |Upgrade| header with the value 'websocket'");
    }

    // 3. If the response lacks a |Connection| header field or the |Connection| header field doesn't contain a token
    //    that is an ASCII case-insensitive match for the value "Upgrade", the client MUST _Fail the WebSocket
    //    Connection_.
    if !has_upgrade_token {
        return Response::Rejected("Server HTTP Handshake has no |Connection| header with the token 'Upgrade'");
    }

    // 4. If the response lacks a |Sec-WebSocket-Accept| header field or the |Sec-WebSocket-Accept| contains a value
    //    other than the base64-encoded SHA-1 of the concatenation of the |Sec-WebSocket-Key| (as a string, not
    //    base64-decoded) with the string "258EAFA5-E914-47DA-95CA-C5AB0DC85B11" but ignoring any leading and trailing
    //    whitespace, the client MUST _Fail the WebSocket Connection_.
    if has_conflicting_accept || accept != Some(accept_for_key(key).as_bytes()) {
        return Response::Rejected(
            "Server HTTP Handshake has no |Sec-WebSocket-Accept| header with the expected value",
        );
    }

    Response::Accepted {
        length: end + HEADER_TERMINATOR.len(),
        subprotocol,
    }
}
