/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Internals {

// NB: Exposes a WebUI as the ladybird property of the window of the document, in its main world, or removes it.
WEB_API void install_web_ui(DOM::Document&);
WEB_API void uninstall_web_ui(DOM::Document&);

}
