/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/History.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/HTML/SerializationRecords.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/history.rs.
void* web_rust_history_create(DOM::Document*);
u64 web_rust_history_index(void* history);
void web_rust_history_set_index(void* history, u64);
u64 web_rust_history_length(void* history);
void web_rust_history_set_length(void* history, u64);
void web_rust_history_set_state_to_null(void* history);
void web_rust_history_restore_state(void* history, EnvironmentSettingsObject& target_settings_object, ReadonlyBytes classic_history_api_state);

// Called by Bindings/Rust/src/html/history.rs.
Window* web_html_history_document_window(DOM::Document*);
bool web_html_history_navigation_or_history_update_is_blocked(DOM::Document*);
void web_html_history_reload(DOM::Document*);
void web_html_history_traverse_the_history_by_delta(DOM::Document*, i32 delta);
bool web_html_history_scroll_restoration_is_auto(DOM::Document*);
void web_html_history_set_scroll_restoration(DOM::Document*, bool is_auto);
}

static void* to_abi(History const* history)
{
    return const_cast<History*>(history);
}

GC::Ref<History> History::create(DOM::Document& document)
{
    return *static_cast<History*>(web_rust_history_create(&document));
}

u64 History::index() const
{
    return web_rust_history_index(to_abi(this));
}

void History::set_index(u64 index)
{
    web_rust_history_set_index(to_abi(this), index);
}

u64 History::length() const
{
    return web_rust_history_length(to_abi(this));
}

void History::set_length(u64 length)
{
    web_rust_history_set_length(to_abi(this), length);
}

void History::set_state_to_null()
{
    web_rust_history_set_state_to_null(to_abi(this));
}

void History::restore_state(StorageSerializationRecord const& classic_history_api_state, DOM::Document const& document)
{
    web_rust_history_restore_state(to_abi(this), relevant_settings_object(document), classic_history_api_state.data.bytes());
}

Window* web_html_history_document_window(DOM::Document* document)
{
    return document->window().ptr();
}

bool web_html_history_navigation_or_history_update_is_blocked(DOM::Document* document)
{
    auto navigable = document->navigable();
    return navigable && navigable->allowed_to_perform_a_navigation_or_history_update() == LocalNavigable::NavigationOrHistoryUpdatePermission::Blocked;
}

void web_html_history_reload(DOM::Document* document)
{
    VERIFY(document->navigable());
    document->navigable()->reload();
}

void web_html_history_traverse_the_history_by_delta(DOM::Document* document, i32 delta)
{
    document->page().history_executor().traverse_the_history_by_delta(delta, *document);
}

bool web_html_history_scroll_restoration_is_auto(DOM::Document* document)
{
    return document->navigable()->active_session_history_entry()->scroll_restoration_mode() == ScrollRestorationMode::Auto;
}

void web_html_history_set_scroll_restoration(DOM::Document* document, bool is_auto)
{
    auto navigable = document->navigable();
    auto active_session_history_entry = navigable->active_session_history_entry();
    active_session_history_entry->set_scroll_restoration_mode(is_auto ? ScrollRestorationMode::Auto : ScrollRestorationMode::Manual);

    navigable->page().client().page_did_update_session_history_entry_scroll_restoration_mode(navigable->id(), session_history_entry_identity(*active_session_history_entry), active_session_history_entry->scroll_restoration_mode());
}

}
