/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

struct WEBCOMMON_API FileFilter {
    enum class FileType {
        Audio,
        Image,
        Video,
    };

    struct MimeType {
        bool operator==(MimeType const&) const = default;
        Utf16String value;
    };

    struct Extension {
        bool operator==(Extension const&) const = default;
        Utf16String value;
    };

    using FilterType = Variant<FileType, MimeType, Extension>;

    void add_filter(FilterType);

    Vector<FilterType> filters;
};

}

#include <LibWebCommon/HTML/FileFilterCodecs.h>
