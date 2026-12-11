/*
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/CORSSettingAttribute.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attribute-credentials-mode
Fetch::Infrastructure::Request::CredentialsMode cors_settings_attribute_credentials_mode(CORSSettingAttribute attribute)
{
    switch (attribute) {
    // -> No CORS
    // -> Anonymous
    case CORSSettingAttribute::NoCORS:
    case CORSSettingAttribute::Anonymous:
        // "same-origin"
        return Fetch::Infrastructure::Request::CredentialsMode::SameOrigin;

    // -> Use Credentials
    case CORSSettingAttribute::UseCredentials:
        // "include"
        return Fetch::Infrastructure::Request::CredentialsMode::Include;
    }

    VERIFY_NOT_REACHED();
}

}
