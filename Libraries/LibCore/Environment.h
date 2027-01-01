/*
 * Copyright (c) 2024, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <LibCore/Export.h>

namespace Core::Environment {

CORE_API char** raw_environ();

#if defined(AK_OS_WINDOWS)
constexpr inline auto PATH_SEPARATOR = ';';
#else
constexpr inline auto PATH_SEPARATOR = ':';
#endif

struct CORE_API Entry {
    StringView full_entry;
    StringView name;
    StringView value;

    static Entry from_chars(char const* input);
    static Entry from_string(StringView input);
};

CORE_API bool has(StringView name);
enum class SecureOnly {
    No,
    Yes,
};
CORE_API Optional<StringView> get(StringView name, SecureOnly = SecureOnly::No);

enum class Overwrite {
    No,
    Yes,
};
CORE_API ErrorOr<void> set(StringView name, StringView value, Overwrite);
CORE_API ErrorOr<void> unset(StringView name);

}
