/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NeverDestroyed.h>
#include <AK/String.h>
#include <LibURL/URL.h>

namespace URL {

#define ENUMERATE_INTERNAL_URLS  \
    __URL_ENUMERATE(about)       \
    __URL_ENUMERATE(bookmarks)   \
    __URL_ENUMERATE(certificate) \
    __URL_ENUMERATE(crashes)     \
    __URL_ENUMERATE(devtools)    \
    __URL_ENUMERATE(downloads)   \
    __URL_ENUMERATE(extensions)  \
    __URL_ENUMERATE(history)     \
    __URL_ENUMERATE(licenses)    \
    __URL_ENUMERATE(newtab)      \
    __URL_ENUMERATE(settings)    \
    __URL_ENUMERATE(support)     \
    __URL_ENUMERATE(version)     \
    __URL_ENUMERATE(welcome)

#define __URL_ENUMERATE(url)                                        \
    inline URL const& about_##url()                                 \
    {                                                               \
        static NeverDestroyed<URL> url = URL::about(#url##_string); \
        return *url;                                                \
    }
ENUMERATE_INTERNAL_URLS
#undef __URL_ENUMERATE

inline bool is_webui_url(URL const& url)
{
    if (url.scheme() != "about"sv)
        return false;

    auto path = url.serialize_path();

#define __URL_ENUMERATE(internal_url) \
    if (path == #internal_url##sv)    \
        return true;
    ENUMERATE_INTERNAL_URLS
#undef __URL_ENUMERATE

    return false;
}

}
