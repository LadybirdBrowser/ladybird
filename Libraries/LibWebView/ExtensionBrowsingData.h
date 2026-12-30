/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <LibWebView/Forward.h>

namespace WebView::ExtensionBrowsingData {

void remove(Extension const&, StringView options_json, ExtensionAPIReply);

}
