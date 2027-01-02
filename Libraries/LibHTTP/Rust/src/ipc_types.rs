/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The types of LibHTTP that go over IPC, as the IPC compiler generates them from their definitions.

#![allow(non_camel_case_types)]

use core::primitive::u64 as Core_SharedVersion;

use libipc_rust::wire::Utf8String;

use crate::cookie::{ParsedCookie, SameSite};

include!(concat!(env!("OUT_DIR"), "/DiskCacheSettings.rs"));
include!(concat!(env!("OUT_DIR"), "/Cookie.rs"));
include!(concat!(env!("OUT_DIR"), "/ParsedCookie.rs"));
include!(concat!(env!("OUT_DIR"), "/Header.rs"));
include!(concat!(env!("OUT_DIR"), "/ParsedHSTSPolicy.rs"));
include!(concat!(env!("OUT_DIR"), "/Proxy.rs"));

impl From<SameSite> for HTTP_Cookie_SameSite {
    fn from(same_site: SameSite) -> Self {
        match same_site {
            SameSite::Default => Self::Default,
            SameSite::None => Self::None,
            SameSite::Strict => Self::Strict,
            SameSite::Lax => Self::Lax,
        }
    }
}

impl From<ParsedCookie> for HTTP_Cookie_ParsedCookie {
    fn from(cookie: ParsedCookie) -> Self {
        Self {
            name: Utf8String::from(cookie.name),
            value: Utf8String::from(cookie.value),
            same_site_attribute: cookie.same_site_attribute.into(),
            expiry_time_from_expires_attribute: cookie.expiry_time_from_expires_attribute,
            expiry_time_from_max_age_attribute: cookie.expiry_time_from_max_age_attribute,
            domain: cookie.domain.map(Utf8String::from),
            path: cookie.path.map(Utf8String::from),
            secure_attribute_present: cookie.secure_attribute_present,
            http_only_attribute_present: cookie.http_only_attribute_present,
        }
    }
}
