/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/NeverDestroyed.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionOmnibox {

static NeverDestroyed<UI> s_ui;
void set_ui(UI ui)
{
    *s_ui = move(ui);
}

void set_default_suggestion(Extension& extension, String description)
{
    if (extension.omnibox_description() == description)
        return;
    extension.set_omnibox_description(move(description));
    if (s_ui->set_default_suggestion)
        s_ui->set_default_suggestion(extension.load_serial(), extension.omnibox_description());
}

static RefPtr<Extension> target(ViewImplementation& tab, StringView query)
{
    auto keyword = keyword_of(query);
    if (keyword.is_empty())
        return {};
    auto window = ExtensionTabs::window_id_of(tab);
    if (!window.has_value() || ExtensionTabs::active_tab_of(*window).ptr() != &tab)
        return {};
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->is_loaded() && extension->omnibox_keyword() == keyword && ExtensionTabs::is_tab_of(*extension, tab))
            return extension;
    }
    return {};
}

static bool deliver_input(Extension& extension, String const& json)
{
    bool delivered = false;
    auto click = make_ref_counted<WebContentPage::ExtensionClick>(Extension::allocate_event_token());
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        delivered = true;
        page.note_extension_click(document_id, click);
        page.async_deliver_extension_event(document_id, {}, click->token, "omnibox.onInputEntered"_string, json); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    return delivered;
}

bool enter(ViewImplementation& tab, u64 load_serial, StringView query, StringView disposition)
{
    if (!disposition.is_one_of("currentTab"sv, "newForegroundTab"sv, "newBackgroundTab"sv))
        return false;
    auto extension = target(tab, query);
    if (!extension || extension->load_serial() != load_serial)
        return false;

    JsonArray arguments;
    arguments.must_append(query.substring_view(extension->omnibox_keyword().bytes().size() + 1));
    arguments.must_append(disposition);
    auto json = arguments.serialized();
    auto* background_page = extension->background_page();
    if (background_page && !background_page->has_finished_loading()) {
        // All input accepted during startup waits in the order accepted, even once the document has begun loading.
        // The background page belongs to the extension, so it remains alive while holding this callback.
        background_page->when_loaded([extension = extension.ptr(), background_page, json = move(json)](Optional<String>) {
            if (!background_page->is_stopped_for_good())
                deliver_input(*extension, json);
        });
        background_page->start();
    } else if (!deliver_input(*extension, json)) {
        return false;
    }
    extension->grant_active_tab(tab);
    return true;
}

String input_for_testing(ViewImplementation& tab, StringView request)
{
    auto space = request.find(' ');
    if (!space.has_value())
        return {};
    auto action = request.substring_view(0, *space);
    auto query = request.substring_view(*space + 1);
    auto extension = target(tab, query);
    if (!extension)
        return {};
    if (action == "description"sv)
        return extension->omnibox_description();
    return enter(tab, extension->load_serial(), query, action) ? extension->id() : String {};
}

}
