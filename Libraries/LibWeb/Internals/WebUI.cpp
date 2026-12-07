/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Internals/WebUI.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::Internals {

GC_DEFINE_ALLOCATOR(WebUI);

GC::Ref<WebUI> WebUI::create(HTML::Window& window)
{
    return GC::Heap::the().allocate<WebUI>(window);
}

WebUI::WebUI(HTML::Window& window)
    : InternalsBase(window)
{
}

WebUI::~WebUI() = default;

extern "C" {
// Implemented in Bindings/Rust/src/internals/web_ui.rs.
void web_internals_install_web_ui(HTML::EnvironmentSettingsObject&, WebUI&);
void web_internals_uninstall_web_ui(HTML::EnvironmentSettingsObject&);
}

void install_web_ui(DOM::Document& document)
{
    web_internals_install_web_ui(document.relevant_settings_object(), WebUI::create(*document.window()));
}

void uninstall_web_ui(DOM::Document& document)
{
    web_internals_uninstall_web_ui(document.relevant_settings_object());
}

extern "C" {
// Called by Bindings/Rust/src/internals/web_ui.rs.
HTML::BrowsingContext* web_internals_web_ui_browsing_context(WebUI&);
void web_internals_web_ui_send_message(WebUI&, FlatPtr name, void* context, WebDriver::JSONCloneSteps);
}

HTML::BrowsingContext* web_internals_web_ui_browsing_context(WebUI& web_ui)
{
    return web_ui.browsing_context().ptr();
}

void web_internals_web_ui_send_message(WebUI& web_ui, FlatPtr name, void* context, WebDriver::JSONCloneSteps steps)
{
    web_ui.send_message(Utf16String::from_raw(name), context, steps);
}

// NB: The browsing context whose element references the data of a message names, which is that of the document of the
//     WebUI, if it has one.
GC::Ptr<HTML::BrowsingContext> WebUI::browsing_context() const
{
    return window().associated_document().browsing_context();
}

// NB: Sends the message whose data is the JSON clone that the steps make.
void WebUI::send_message(Utf16String const& name, void* context, WebDriver::JSONCloneSteps steps)
{
    auto data = WebDriver::json_clone(context, steps);
    if (data.is_error()) {
        warnln("Unable to deserialize JS data from WebUI: {}", data.error());
        return;
    }
    page().client().received_message_from_web_ui(name, data.release_value());
}

}
