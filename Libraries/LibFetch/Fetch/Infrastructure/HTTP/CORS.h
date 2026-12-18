/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/CORS.h>

namespace Web::Fetch::Infrastructure {

[[nodiscard]] bool is_cors_non_wildcard_request_header_name(StringView);

}
