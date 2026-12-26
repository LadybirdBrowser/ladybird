/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

WEBCOMMON_API bool is_url_too_long_to_navigate_to(URL::URL const&);

}
