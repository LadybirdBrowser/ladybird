/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of MathMLAnchorElement that are implemented in Rust,
//! https://w3c.github.io/mathml-core/#idl-def-mathmlanchorelement

pub(crate) use crate::html::hyperlink_element_utils::{
    hash, host, hostname, origin, password, pathname, port, protocol, search, set_hash, set_host, set_hostname,
    set_password, set_pathname, set_port, set_protocol, set_search, set_username, username,
};
pub(crate) use crate::html::hyperlink_element_utils::{href, set_href};
