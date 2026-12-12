/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionActions {

void handle_request(WebContentPage& page, Extension& extension, Web::HTML::CrossProcessId document_id, u64 request_id, StringView namespace_name, StringView function_name, StringView arguments_json)
{
    auto tab_ids = ExtensionTabs::tab_ids();
    auto answer = extension.handle_action_request(namespace_name, function_name, arguments_json, tab_ids);
    if (answer.is_error)
        page.async_deliver_extension_api_response(document_id, {}, request_id, move(answer.value), {});
    else
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value));
    if (answer.changed)
        Application::the().extensions_did_change();
}

// The user invoked the extension in the tab, with a click on its toolbar button.
static void extension_was_invoked(Extension&, ViewImplementation&)
{
    // FIXME: Grant the extension the host of the tab for activeTab, and let a call of permissions.request() that the
    //        click handles ask the user.
}

static RefPtr<Extension> loaded_extension(StringView extension_id)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->id() == extension_id && extension->is_loaded())
            return extension;
    }
    return {};
}

ErrorOr<void, String> click(ViewImplementation& tab, StringView extension_id)
{
    auto extension = loaded_extension(extension_id);
    if (!extension)
        return "No extension has this ID"_string;
    if (!ExtensionTabs::is_tab(tab))
        return "Only a tab has the toolbar buttons of extensions"_string;
    auto state = extension->action_state(tab.view_id());
    if (!state.has_value())
        return "The extension has no toolbar button"_string;
    extension_was_invoked(*extension, tab);
    if (state->popup_url_path.has_value())
        return Application::the().open_extension_popup(tab, extension_id);

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action/onClicked
    // NB: The click is a left click with no modifier keys, as the UI tells of no other. A document that has yet to commit
    //     may listen already, as its scripts run before it commits.
    auto event_name = MUST(String::formatted("{}.onClicked", *extension->action_namespace()));
    auto arguments = MUST(String::formatted("[{},{{\"modifiers\":[],\"button\":0}}]", ExtensionTabs::tab_json(*extension, tab)));
    WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event_name, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    return {};
}

String click_for_testing(ViewImplementation& tab, StringView extension_id)
{
    auto result = click(tab, extension_id);
    return result.is_error() ? result.release_error() : String {};
}

void tab_did_change_document(u64 tab_id)
{
    bool changed = false;
    for (auto const& extension : Application::extension_registry().extensions())
        changed |= extension->clear_action_tab(tab_id);
    if (changed)
        Application::the().extensions_did_change();
}

void view_will_close(ViewImplementation const& view)
{
    if (!ExtensionTabs::is_tab(view))
        return;
    // NB: The view is on its way out, and the browser may be too, so the values go once the event loop runs.
    Core::deferred_invoke([tab_id = view.view_id()] {
        tab_did_change_document(tab_id);
    });
}

}
