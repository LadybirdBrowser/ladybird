/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tests that run the whole service on the thread of the test, and speak to it as the UI process and its clients do.

// NB: Not every test needs all of what the harness has.
#[allow(dead_code)]
mod harness;
#[allow(dead_code)]
mod scripted_http_server;
mod tls_server;

mod accept_encoding;
mod alternative_services;
mod cache_clearing;
mod certificate_exceptions;
mod cookie_responses;
mod disk_cache_waiters;
mod dns_over_https;
mod dns_over_udp;
mod export_import;
mod host_resolution;
mod http2_connection_specific_fields;
mod network_usage;
mod proxy_certificates;
// NB: Only on Linux does the service have the UI process look names up, which is what these tests answer for.
#[cfg(target_os = "linux")]
mod proxy_host_resolution;
mod request_timing_info;
mod response_body_filter;
mod secure_renegotiation;
mod shared_connections;
mod site_binding;
mod supplied_credentials;
mod system_certificates;
mod unspecified_addresses;
mod websocket_messages;
