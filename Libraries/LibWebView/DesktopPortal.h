/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibURL/Forward.h>
#include <LibWebView/Export.h>

struct DBusMessage;

namespace WebView {

WEBVIEW_API bool is_in_an_app_sandbox();

struct PortalOwnerChange {
    ByteString old_owner;
    ByteString new_owner;
};

// The match rule for the bus's word that the portal's name changed hands, and that word read from a signal.
ByteString portal_owner_match_rule();
Optional<PortalOwnerChange> portal_owner_change(DBusMessage&);

// Says if the desktop took the URL. A user who dismisses the desktop's choice of application has answered it.
WEBVIEW_API void open_uri_through_portal(URL::URL const&, Optional<String> const& activation_token, Function<void(bool taken)>);

}
