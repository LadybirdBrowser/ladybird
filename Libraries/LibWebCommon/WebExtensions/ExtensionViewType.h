/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::WebExtensions {

// What the browser shows a page of an extension in, which extension.getViews() tells the extension's pages of.
// https://developer.chrome.com/docs/extensions/reference/api/extension#type-ViewType
enum class ExtensionViewType : u8 {
    None,
    Tab,
    Popup,
    BackgroundPage,
    Sidebar,
};

}
