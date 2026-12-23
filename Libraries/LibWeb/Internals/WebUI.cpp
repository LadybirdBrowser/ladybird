/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Internals/WebUI.h>

namespace Web::Internals {

extern "C" {
// Implemented in Bindings/Rust/src/internals/web_ui.rs.
void web_internals_install_web_ui(HTML::Window&);
void web_internals_uninstall_web_ui(HTML::Window&);
}

void install_web_ui(DOM::Document& document)
{
    web_internals_install_web_ui(*document.window());
}

void uninstall_web_ui(DOM::Document& document)
{
    web_internals_uninstall_web_ui(*document.window());
}

}
