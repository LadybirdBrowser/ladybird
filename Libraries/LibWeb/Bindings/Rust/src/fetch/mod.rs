/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Fetch Standard, https://fetch.spec.whatwg.org/

pub(crate) mod body;
pub(crate) mod body_init;
pub(crate) mod fetch_method;
pub(crate) mod fetching;
#[cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the interfaces")
)]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the bindings call every attribute and operation as one that can throw"
)]
pub(crate) mod headers;
pub(crate) mod infrastructure;
#[cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the interfaces")
)]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the bindings call every attribute and operation as one that can throw"
)]
pub(crate) mod request;
#[cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the interfaces")
)]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the bindings call every attribute and operation as one that can throw"
)]
pub(crate) mod response;
