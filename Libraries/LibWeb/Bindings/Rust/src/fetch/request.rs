/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Request class, https://fetch.spec.whatwg.org/#request-class, which LibWeb implements in C++.

use libjs_rust::api::Trace;

use crate::bindings::conversions::{CppInterface, UsvString};

// https://fetch.spec.whatwg.org/#requestinfo
#[derive(Clone, Trace)]
pub(crate) enum RequestInfo {
    Request(CppInterface),
    USVString(UsvString),
}
