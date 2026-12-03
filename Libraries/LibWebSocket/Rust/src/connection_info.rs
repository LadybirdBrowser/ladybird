/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::header::Header;

/// What the opening handshake says about the connection. Everything here becomes part of the HTTP request as it is, so
/// the caller ensures that each value is a valid header value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectionInfo {
    /// The value of the `Host` header: the serialized host of the URL, followed by a colon and the port if the port is
    /// not the default one of the URL's scheme.
    pub host: Vec<u8>,
    /// The request target: the path of the URL, followed by a question mark and the query if the URL has one.
    pub resource_name: Vec<u8>,
    /// The serialized origin of whoever opens the connection. No `Origin` header is sent when this is empty.
    pub origin: Vec<u8>,
    /// The subprotocols to offer, in order of preference.
    pub protocols: Vec<Vec<u8>>,
    /// The extensions to offer.
    pub extensions: Vec<Vec<u8>>,
    /// Further headers of the request.
    pub headers: Vec<Header>,
}

impl ConnectionInfo {
    pub fn new(host: impl Into<Vec<u8>>, resource_name: impl Into<Vec<u8>>) -> Self {
        Self {
            host: host.into(),
            resource_name: resource_name.into(),
            ..Self::default()
        }
    }
}
