/*
 * Copyright (c) 2025, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibHTTP/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CookieStore {

// https://cookiestore.spec.whatwg.org/#process-cookie-changes
WEB_API void process_cookie_changes(HTML::Window&, Vector<HTTP::Cookie::Cookie> const&);

}
