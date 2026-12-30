/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <LibWebView/Application.h>
#include <LibWebView/Autocomplete.h>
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

// One address bar at a time has the user's input. A session lasts from typing the space
// through accepting a result, erasing the keyword or leaving the address bar.
struct Input {
    struct Row {
        Suggestion display;
        String content;
        String description;
    };
    NonnullRefPtr<Extension> extension;
    u64 view_id;
    u64 query_id;
    u64 session_id;
    u64 token;
    String text;
    Vector<Row> rows;
};

static Optional<Input>& active_input()
{
    static NeverDestroyed<Optional<Input>> input;
    return *input;
}

static void dispatch(Extension const& extension, String const& event, String const& json = "[]"_string)
{
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event, json); }, WebContentPage::IncludeDocumentsToCommit::Yes);
}

static void dispatch_after_background_load(Extension& extension, Function<void()> callback)
{
    auto* background_page = extension.background_page();
    if (!background_page || background_page->has_finished_loading()) {
        callback();
        return;
    }
    background_page->when_loaded([extension = &extension, callback = move(callback)](Optional<String>) mutable {
        if (!extension->is_unloading())
            callback();
    });
    background_page->start();
}

static void cancel()
{
    auto input = active_input().release_value();
    dispatch(*input.extension, "omnibox.onInputCancelled"_string);
}

void view_will_close(ViewImplementation const& view)
{
    if (active_input().has_value() && active_input()->view_id == view.view_id())
        cancel();
}

void extension_did_unload(Extension const& extension)
{
    if (active_input().has_value() && active_input()->extension.ptr() == &extension)
        active_input().clear();
}

void change(ViewImplementation& tab, u64 load_serial, u64 query_id, StringView query)
{
    auto& input = active_input();
    if (query.is_empty()) {
        if (input.has_value() && input->view_id == tab.view_id() && input->extension->load_serial() == load_serial)
            cancel();
        return;
    }
    auto extension = target(tab, query);
    if (!extension || extension->load_serial() != load_serial)
        return;
    if (input.has_value() && (input->view_id != tab.view_id() || input->extension.ptr() != extension.ptr()))
        cancel();

    bool starting = !input.has_value();
    auto session_id = starting ? Extension::allocate_event_token() : input->session_id;
    auto text = query.substring_view(extension->omnibox_keyword().bytes().size() + 1);
    input = Input { *extension, tab.view_id(), query_id, session_id, Extension::allocate_event_token(), MUST(String::from_utf8(text)), {} };
    if (starting) {
        dispatch_after_background_load(*extension, [extension = extension.ptr(), session_id] {
            auto& current = active_input();
            if (current.has_value() && current->session_id == session_id)
                dispatch(*extension, "omnibox.onInputStarted"_string);
        });
        if (text.is_empty())
            return;
    }

    JsonArray arguments;
    arguments.must_append(input->text);
    arguments.must_append(input->token);
    auto token = input->token;
    dispatch_after_background_load(*extension, [extension = extension.ptr(), session_id, token, json = arguments.serialized()] {
        auto& current = active_input();
        if (current.has_value() && current->session_id == session_id && current->token == token)
            dispatch(*extension, "omnibox.onInputChanged"_string, json);
    });
}

static void show_suggestions(Input const& input)
{
    if (!s_ui->show_suggestions)
        return;
    Vector<Suggestion> rows;
    for (auto const& row : input.rows)
        rows.append(row.display);
    s_ui->show_suggestions(input.view_id, input.extension->load_serial(), input.query_id, move(rows));
}

void suggest(Extension const& extension, StringView suggestions_json)
{
    auto& input = active_input();
    if (!input.has_value() || input->extension.ptr() != &extension)
        return;
    // The Rust API handler has checked the batch and supplied the one-line text of each row.
    auto json = MUST(JsonValue::from_string(suggestions_json));
    auto const& object = json.as_object();
    if (object.get_u64("token"sv) != input->token)
        return;
    auto tab = ViewImplementation::find_view_by_id(input->view_id);
    if (!tab.has_value() || !ExtensionTabs::is_tab_of(extension, *tab))
        return;

    auto old_size = input->rows.size();
    for (auto const& item : object.get_array("items"sv)->values()) {
        // The first row always belongs to the text as typed.
        if (input->rows.size() + 1 >= default_autocomplete_suggestion_limit)
            break;
        auto const& fields = item.as_object();
        auto content = fields.get_string("content"sv).release_value();
        if (content == input->text)
            continue;
        input->rows.append({
            .display = {
                .id = Extension::allocate_event_token(),
                .content = fields.get_string("display"sv).release_value(),
                .description = fields.get_string("label"sv).release_value(),
                .deletable = fields.get_bool("deletable"sv).value(),
            },
            .content = move(content),
            .description = fields.get_string("description"sv).release_value(),
        });
    }
    if (old_size != input->rows.size())
        show_suggestions(*input);
}

bool delete_suggestion(ViewImplementation& tab, u64 load_serial, u64 suggestion_id)
{
    auto& input = active_input();
    if (!input.has_value() || input->view_id != tab.view_id() || input->extension->load_serial() != load_serial || !ExtensionTabs::is_tab_of(*input->extension, tab))
        return false;
    auto index = input->rows.find_first_index_if([&](auto const& row) { return row.display.id == suggestion_id && row.display.deletable; });
    if (!index.has_value())
        return false;

    // Firefox passes the original description to onDeleteSuggestion, and the content to onInputEntered.
    JsonArray arguments;
    arguments.must_append(input->rows.take(*index).description);
    show_suggestions(*input);
    dispatch(*input->extension, "omnibox.onDeleteSuggestion"_string, arguments.serialized());
    return true;
}

bool enter(ViewImplementation& tab, u64 load_serial, StringView query, StringView disposition, u64 suggestion_id)
{
    if (!disposition.is_one_of("currentTab"sv, "newForegroundTab"sv, "newBackgroundTab"sv))
        return false;
    auto extension = target(tab, query);
    if (!extension || extension->load_serial() != load_serial)
        return false;

    auto& input = active_input();
    bool same_input = input.has_value() && input->view_id == tab.view_id() && input->extension.ptr() == extension.ptr();
    JsonArray arguments;
    if (suggestion_id) {
        if (!same_input)
            return false;
        auto index = input->rows.find_first_index_if([&](auto const& row) { return row.display.id == suggestion_id; });
        if (!index.has_value())
            return false;
        arguments.must_append(input->rows[*index].content);
    } else {
        arguments.must_append(query.substring_view(extension->omnibox_keyword().bytes().size() + 1));
    }
    if (same_input)
        input.clear();
    arguments.must_append(disposition);
    auto json = arguments.serialized();
    auto* background_page = extension->background_page();
    if (background_page && !background_page->has_finished_loading()) {
        // All input accepted during startup waits in the order accepted, even once the document has begun loading.
        // The background page belongs to the extension, so it remains alive while holding this callback.
        background_page->when_loaded([extension = extension.ptr(), json = move(json)](Optional<String>) {
            if (!extension->is_unloading())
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
    if (action.is_one_of("input"sv, "cancel"sv)) {
        change(tab, extension->load_serial(), 1, action == "input"sv ? query : StringView {});
        return extension->id();
    }
    if (action == "suggestions"sv) {
        JsonArray rows;
        auto& input = active_input();
        if (input.has_value() && input->view_id == tab.view_id() && input->extension.ptr() == extension.ptr()) {
            for (auto const& row : input->rows) {
                JsonObject item;
                item.set("id"sv, row.display.id);
                item.set("content"sv, row.display.content);
                item.set("description"sv, row.display.description);
                rows.must_append(move(item));
            }
        }
        return rows.serialized();
    }
    u64 id = 0;
    if (action.is_one_of("select"sv, "delete"sv)) {
        id = query.substring_view(extension->omnibox_keyword().bytes().size() + 1).to_number<u64>().value_or(0);
        if (!id)
            return {};
        if (action == "delete"sv)
            return delete_suggestion(tab, extension->load_serial(), id) ? extension->id() : String {};
        action = "currentTab"sv;
    }
    return enter(tab, extension->load_serial(), query, action, id) ? extension->id() : String {};
}

}
