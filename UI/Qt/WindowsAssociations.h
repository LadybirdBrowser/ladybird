/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/StringView.h>

#include <AK/Windows.h>
#include <shlwapi.h>

namespace Ladybird {

Optional<ByteString> from_wide_string(wchar_t const* text, size_t length);
Optional<ByteString> query_association(ASSOCF, ASSOCSTR, StringView association);
bool are_same_file(StringView first_path, StringView second_path);

}
