/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibHTTP/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::Fetch::Infrastructure {

[[nodiscard]] WEBCOMMON_API bool determine_nosniff(HTTP::HeaderList const&);

}
