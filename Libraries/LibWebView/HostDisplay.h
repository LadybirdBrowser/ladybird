/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <LibURL/Host.h>
#include <LibWebView/Forward.h>

namespace WebView {

WEBVIEW_API String host_for_display(URL::Host const&);

}
