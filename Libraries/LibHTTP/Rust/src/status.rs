/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTTP status codes.

/// Whether a status code is one that a response can have.
pub const fn is_valid_status_code(code: u32) -> bool {
    code >= 100 && code <= 599
}

/// The reason phrase that goes with a status code, which must be a valid one.
pub fn reason_phrase_for_code(code: u32) -> &'static str {
    assert!(is_valid_status_code(code), "the status code is a valid one");

    match code {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        // A client MUST understand the class of any status code, as indicated by the first digit, and treat an
        // unrecognized status code as being equivalent to the x00 status code of that class. (RFC 7231, section 6)
        _ => reason_phrase_for_code((code / 100) * 100),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_phrases() {
        assert_eq!(reason_phrase_for_code(200), "OK");
        assert_eq!(reason_phrase_for_code(504), "Gateway Timeout");
        assert_eq!(reason_phrase_for_code(299), "OK");
        assert_eq!(reason_phrase_for_code(308), "Permanent Redirect");
        assert_eq!(reason_phrase_for_code(599), "Internal Server Error");
    }
}
