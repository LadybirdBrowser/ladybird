/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>

namespace URL {

// Whether the scheme is that of the URLs that WebExtensions serve their files under, as
// <scheme>://<extension UUID>/<path>. liburl_rust names these schemes, by the flavor of the extension.
bool is_extension_scheme(StringView scheme);

}
