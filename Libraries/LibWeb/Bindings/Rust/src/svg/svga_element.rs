/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGAElement that are implemented in Rust, those of HyperlinkElementUtils,
//! https://svgwg.org/svg2-draft/linking.html#InterfaceSVGAElement

pub(crate) use crate::html::hyperlink_element_utils::{
    hash, host, hostname, origin, password, pathname, port, protocol, search, set_hash, set_host, set_hostname,
    set_password, set_pathname, set_port, set_protocol, set_search, set_username, username,
};
