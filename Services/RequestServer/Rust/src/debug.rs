/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Debug output switches. Each is a crate feature that the build enables along with the C++ debug macro of the same
//! name.

/// `REQUESTSERVER_DEBUG`: logs what requests do.
pub const REQUESTSERVER_DEBUG: bool = cfg!(feature = "requestserver-debug");

/// `REQUESTSERVER_WIRE_DEBUG`: logs request timing on the wire, and what holds requests up. See
/// Documentation/RequestServerWireLogging.md.
pub const REQUESTSERVER_WIRE_DEBUG: bool = cfg!(feature = "wire-debug");

/// `CURL_DEBUG`: has libcurl log verbosely for the transfer of every request.
pub const CURL_DEBUG: bool = cfg!(feature = "curl-debug");
