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
#include <AK/Time.h>
#include <LibURL/Forward.h>
#include <LibWebView/Export.h>

struct DBusMessage;

namespace WebView {

class DBusEventLoopConnection;

WEBVIEW_API bool is_in_an_app_sandbox();

struct PortalOwnerChange {
    ByteString old_owner;
    ByteString new_owner;
};

// The match rule for the bus's word that the portal's name changed hands, and that word read from a signal.
ByteString portal_owner_match_rule();
Optional<PortalOwnerChange> portal_owner_change(DBusMessage&);

// Has the portal close a request that it has replied to, and calls the function once the request is gone, along with any
// dialog that it showed. A portal that can't close the dialog keeps the request, and the function then never runs.
void close_portal_request(DBusEventLoopConnection&, ByteString const& request_handle, Function<void()> on_gone);

// Says if the desktop took the URL. A user who dismisses the desktop's choice of application has answered it. The choice
// closes once the time limit is over, as if the user had dismissed it.
static constexpr auto open_uri_time_limit = AK::Duration::from_seconds(300);
WEBVIEW_API void open_uri_through_portal(URL::URL const&, Optional<String> const& activation_token, Function<void(bool taken)>, AK::Duration time_limit = open_uri_time_limit);

}
