/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CORS settings attributes, https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attributes

use ak::Utf16String;

use crate::fetch::request::RequestCredentials;

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attribute
///
/// NB: The values are those of CORSSettingAttribute in HTML/CORSSettingAttribute.h.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum CORSSettingAttribute {
    NoCORS,
    Anonymous,
    UseCredentials,
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attribute
pub(crate) fn cors_setting_attribute_from_keyword(keyword: Option<&Utf16String>) -> CORSSettingAttribute {
    match libweb_rust::html::image::cors_setting_attribute_from_keyword(keyword.map(Utf16String::as_units)) {
        0 => CORSSettingAttribute::NoCORS,
        1 => CORSSettingAttribute::Anonymous,
        _ => CORSSettingAttribute::UseCredentials,
    }
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attribute-credentials-mode
pub(crate) fn cors_settings_attribute_credentials_mode(attribute: CORSSettingAttribute) -> RequestCredentials {
    match attribute {
        // -> No CORS
        // -> Anonymous
        // "same-origin"
        CORSSettingAttribute::NoCORS | CORSSettingAttribute::Anonymous => RequestCredentials::SameOrigin,

        // -> Use Credentials
        // "include"
        CORSSettingAttribute::UseCredentials => RequestCredentials::Include,
    }
}
