/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>

namespace URL {

// The scheme of the URLs that WebExtensions serve their files under, as ladybird-extension://<extension id>/<path>.
// liburl_rust names it, as EXTENSION_SCHEME.
StringView extension_scheme();

}
