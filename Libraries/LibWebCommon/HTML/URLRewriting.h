/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

// NB: Whether a document whose URL is document_url can have its URL rewritten to target_url.
WEBCOMMON_API bool can_have_its_url_rewritten(URL::URL const& document_url, URL::URL const& target_url);

}
