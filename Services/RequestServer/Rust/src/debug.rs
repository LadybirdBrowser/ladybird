/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The debug output of the service, which is compiled in by the features of the crate that the build turns on for the
//! debug macros of the same names.

/// Whether the service logs what its requests do: `REQUESTSERVER_DEBUG`.
pub const REQUESTSERVER_DEBUG: bool = cfg!(feature = "requestserver-debug");

/// Whether the service logs what goes over the network, and what keeps it from getting there:
/// `REQUESTSERVER_WIRE_DEBUG`. See Documentation/RequestServerWireLogging.md.
pub const REQUESTSERVER_WIRE_DEBUG: bool = cfg!(feature = "wire-debug");

/// Whether libcurl logs what the transfers of requests do: `CURL_DEBUG`.
pub const CURL_DEBUG: bool = cfg!(feature = "curl-debug");
