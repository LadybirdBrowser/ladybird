/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Hex.h>
#include <AK/JsonArray.h>
#include <AK/Random.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/NotificationAttribution.h>
#include <LibWebView/NotificationManager.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

NotificationManager& NotificationManager::the()
{
    static auto& manager = *new NotificationManager;
    return manager;
}

NotificationBackend& NotificationManager::backend()
{
    if (!m_backend)
        set_backend(Application::the().create_notification_backend());
    return *m_backend;
}

void NotificationManager::set_backend(NonnullOwnPtr<NotificationBackend> backend)
{
    m_backend = move(backend);
    install_backend_callbacks();
}

void NotificationManager::install_backend_callbacks()
{
    m_backend->on_shown = [this](u64 id) { backend_did_show(id); };
    m_backend->on_failed = [this](u64 id) { backend_did_fail(id); };
    m_backend->on_clicked = [this](u64 id) { backend_did_click(id); };
    m_backend->on_closed = [this](u64 id, NotificationBackend::ByUser by_user) { backend_did_close(id, by_user); };
}

void NotificationManager::show(WebContentPage& page, u64 page_notification_id, Web::HTML::CrossProcessId document_id, URL::Origin top_level_origin, Web::NotificationsAPI::NotificationData data, RefPtr<Gfx::Bitmap const> icon, IPC::Reply<bool> reply)
{
    // Only the page that shows the tab's document may notify for that document. A page hosting a cross-site frame
    // in the tab has its own process, and its renderer refuses the notification; one that asks anyway is misbehaving,
    // and would have the frame's notification attributed to the site it's embedded in.
    if (!page.displays_tab()) {
        page.client().did_misbehave("did_request_show_notification"sv, "notification from a page that doesn't display its tab"sv);
        return;
    }

    // The renderer scales icons down before sending them; one that didn't is sending more than any backend takes.
    if (icon && (icon->width() > icon_maximum_side || icon->height() > icon_maximum_side))
        icon = nullptr;

    // The notification belongs to the top-level origin the browser knows its document by, never to one the page
    // reports. (An origin, not a URL's: An opaque origin, which file: pages have, is the same one for the life of the
    // document, where a URL would make a fresh one on every ask.)
    auto url = page.view().url();
    auto origin = move(top_level_origin);

    Record record {
        .id = m_next_id++,
        .page = page,
        .page_id = page.id(),
        .page_notification_id = page_notification_id,
        .show_reply = move(reply),
        .document_id = document_id,
        .origin = origin,
        .origin_url = URL::Parser::basic_parse(origin.serialize()).value_or(url),
        .traversable = page.traversable().make_weak_ptr<CanonicalTraversable>(),
        .tag = data.tag,
        .is_private = page.view().session().is_private(),
        .session_id = page.view().session().id(),
    };

    // Same origin and same tag take the place of the earlier notification (the spec's oldNotification): Its page
    // hears that it closed, and the platform replaces it in place.
    Optional<u64> replaces;
    if (!data.tag.is_empty()) {
        for (size_t index = 0; index < m_records.size(); ++index) {
            auto const& existing = m_records[index];
            if (existing.tag == data.tag && existing.session_id == record.session_id && existing.origin.is_same_origin(origin)) {
                replaces = existing.id;
                report_closed(existing, false);
                m_records.remove(index);
                break;
            }
        }
    }

    // An origin shows a bounded number of notifications at a time; the oldest makes room for a new one.
    size_t live_for_origin = 0;
    for (auto const& existing : m_records) {
        if (existing.session_id == record.session_id && existing.origin.is_same_origin(origin))
            ++live_for_origin;
    }
    while (live_for_origin >= max_live_notifications_per_origin) {
        for (size_t index = 0; index < m_records.size(); ++index) {
            if (m_records[index].session_id == record.session_id && m_records[index].origin.is_same_origin(origin)) {
                close_record_from_browser(index);
                --live_for_origin;
                break;
            }
        }
    }

    auto id = record.id;
    m_records.append(move(record));
    backend().show(PlatformNotification {
        .id = id,
        .page_id = page.id(),
        .replaces = replaces,
        .data = move(data),
        .attribution = attribution_for_origin(origin),
        .icon = move(icon),
    });
}

// ExtensionAPI.js sends the same scaled RGBA image as for action.setIcon().
static RefPtr<Gfx::Bitmap const> notification_icon(JsonObject const& request)
{
    auto image = request.get_object("image"sv);
    if (!image.has_value())
        return {};
    auto width = image->get_i32("width"sv).value_or(0);
    auto height = image->get_i32("height"sv).value_or(0);
    auto hex = image->get_string("data"sv);
    if (width <= 0 || height <= 0 || width > NotificationManager::icon_maximum_side || height > NotificationManager::icon_maximum_side)
        return {};
    if (!hex.has_value() || hex->byte_count() != static_cast<size_t>(width * height) * 8)
        return {};
    auto pixels = decode_hex(*hex);
    if (pixels.is_error())
        return {};
    return MUST(Gfx::Bitmap::create_with_raw_data(Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied, pixels.value().bytes(), { width, height }));
}

void NotificationManager::ExtensionRecord::apply(JsonObject const& request)
{
    auto const& changes = *request.get_object("options"sv);
    if (changes.has_string("iconUrl"sv))
        icon = notification_icon(request);
    changes.for_each_member([&](String const& key, JsonValue const& value) {
        if (!value.is_null())
            options.set(key, value);
    });
    if (auto title = request.get_string("title"sv); title.has_value())
        data.title = Utf16String::from_utf8(*title);
    if (auto message = request.get_string("message"sv); message.has_value())
        data.body = Utf16String::from_utf8(*message);
    if (auto silent = request.get_bool("silent"sv); silent.has_value())
        data.silent = *silent;
    if (auto require_interaction = request.get_bool("requireInteraction"sv); require_interaction.has_value())
        data.require_interaction = *require_interaction;
}

void NotificationManager::ExtensionRecord::fire(String event, Optional<bool> by_user) const
{
    JsonArray arguments;
    arguments.must_append(id);
    if (by_user.has_value())
        arguments.must_append(*by_user);
    auto json = arguments.serialized();
    WebContentPage::for_each_extension_document(owner, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event, json); }, WebContentPage::IncludeDocumentsToCommit::Yes);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/notifications
void NotificationManager::handle_extension_request(Extension const& extension, Web::PageId page_id, StringView function, String const& request_json, ExtensionAPIReply reply)
{
    if (function == "getAll"sv) {
        JsonObject all;
        for (auto const& entry : m_extension_notifications) {
            if (entry.value.owner.ptr() == &extension)
                all.set(entry.value.id, entry.value.options);
        }
        reply({}, all.serialized());
        return;
    }

    auto request = MUST(JsonValue::from_string(request_json)).as_object();
    auto id = request.get_string("id"sv).value_or({});
    if (function == "create"sv && id.is_empty())
        id = generate_random_uuid();

    Optional<u64> replaces;
    Optional<u64> oldest;
    size_t count = 0;
    for (auto const& [platform_id, record] : m_extension_notifications) {
        if (record.owner.ptr() != &extension)
            continue;
        if (record.id == id)
            replaces = platform_id;
        if (!oldest.has_value())
            oldest = platform_id;
        ++count;
    }

    if (function == "clear"sv) {
        reply({}, replaces.has_value() ? "true"_string : "false"_string);
        if (replaces.has_value())
            close_extension_notification(*replaces);
        return;
    }

    // Reply before asking the platform to show the notification. A backend may report success or failure
    // synchronously, and the extension must know the ID by the time the event arrives.
    bool updating = function == "update"sv;
    if (updating) {
        reply({}, replaces.has_value() ? "true"_string : "false"_string);
        if (!replaces.has_value())
            return;
    } else {
        reply({}, JsonValue(id).serialized());
        if (replaces.has_value())
            m_extension_notifications.take(*replaces)->fire("notifications.onClosed"_string, false);
        else if (count >= max_live_notifications_per_origin)
            close_extension_notification(*oldest);
    }

    auto record = updating ? m_extension_notifications.take(*replaces).release_value() : ExtensionRecord { extension, move(id), {}, {}, nullptr };
    record.apply(request);
    record.data.renotify = !updating;
    auto data = record.data;
    auto icon = record.icon;
    auto platform_id = m_next_id++;
    m_extension_notifications.set(platform_id, move(record));
    backend().show(PlatformNotification {
        .id = platform_id,
        .page_id = page_id,
        .replaces = replaces,
        .data = move(data),
        .attribution = MUST(String::formatted("Extension: {}", extension.name())),
        .icon = move(icon),
    });
}

void NotificationManager::close_extension_notification(u64 id)
{
    auto record = m_extension_notifications.take(id);
    backend().close(id);
    record->fire("notifications.onClosed"_string, false);
}

void NotificationManager::close_extension_notifications(Extension const& extension)
{
    Vector<u64> ids;
    for (auto const& [id, record] : m_extension_notifications) {
        if (record.owner.ptr() == &extension)
            ids.append(id);
    }
    for (auto id : ids) {
        m_extension_notifications.remove(id);
        backend().close(id);
    }
}

void NotificationManager::close(WebContentPage& page, u64 page_notification_id)
{
    if (auto index = index_of(page, page_notification_id); index.has_value())
        backend().close(m_records[*index].id);
}

Vector<u64> NotificationManager::ids_without_a_page_for_testing(Web::PageId page_id) const
{
    Vector<u64> ids;
    for (auto const& record : m_records) {
        if (record.page_id == page_id && !record.page)
            ids.append(record.id);
    }
    return ids;
}

void NotificationManager::abandon(WebContentPage& page, u64 page_notification_id)
{
    if (auto index = index_of(page, page_notification_id); index.has_value())
        m_records[*index].page = nullptr;
}

void NotificationManager::click_handled(WebContentPage& page, u64 page_notification_id, bool into_focus)
{
    // Only a click the browser sent can bring the tab into focus; the notification itself may be gone by now, since
    // a click takes it down.
    auto pending = m_clicks_awaiting_reply.find_first_index_if([&](auto const& reply) {
        return reply.page == &page && reply.page_notification_id == page_notification_id;
    });
    if (!pending.has_value())
        return;
    m_clicks_awaiting_reply.remove(*pending);
    if (into_focus)
        Application::the().focus_page_from_notification(page);
}

void NotificationManager::page_did_close(WebContentPage& page)
{
    // The notifications stay up; only their way back to the page is gone.
    for (auto& record : m_records) {
        if (record.page == &page)
            record.page = nullptr;
    }
    m_clicks_awaiting_reply.remove_all_matching([&](auto const& reply) { return reply.page == &page; });
}

void NotificationManager::reset_page_for_testing(WebContentPage& page)
{
    Vector<u64> live;
    for (auto const& record : m_records) {
        if (record.page_id == page.id())
            live.append(record.id);
    }
    for (auto id : live) {
        if (auto index = index_of(id); index.has_value()) {
            m_records.remove(*index);
            backend().close(id);
        }
    }
    m_clicks_awaiting_reply.remove_all_matching([&](auto const& reply) { return reply.page == &page; });
}

Optional<u64> NotificationManager::id_for(WebContentPage const& page, u64 page_notification_id) const
{
    if (auto index = index_of(page, page_notification_id); index.has_value())
        return m_records[*index].id;
    return {};
}

Optional<size_t> NotificationManager::index_of(u64 id) const
{
    for (size_t index = 0; index < m_records.size(); ++index) {
        if (m_records[index].id == id)
            return index;
    }
    return {};
}

Optional<size_t> NotificationManager::index_of(WebContentPage const& page, u64 page_notification_id) const
{
    for (size_t index = 0; index < m_records.size(); ++index) {
        auto const& record = m_records[index];
        if (record.page == &page && record.page_notification_id == page_notification_id)
            return index;
    }
    return {};
}

// Withdraws a notification the browser itself decided to drop, and tells its page.
void NotificationManager::close_record_from_browser(size_t index)
{
    auto record = m_records.take(index);
    backend().close(record.id);
    report_closed(record, false);
}

void NotificationManager::report_closed(Record const& record, bool by_user)
{
    if (record.page && record.page->is_open())
        record.page->async_notification_closed(record.page_notification_id, by_user);
}

void NotificationManager::backend_did_show(u64 id)
{
    if (auto record = m_extension_notifications.get(id); record.has_value()) {
        record->fire("notifications.onShown"_string);
        return;
    }
    auto index = index_of(id);
    if (!index.has_value())
        return;
    auto& record = m_records[*index];
    if (record.show_reply.has_value())
        record.show_reply.release_value()(true);
}

void NotificationManager::backend_did_fail(u64 id)
{
    if (auto record = m_extension_notifications.take(id); record.has_value()) {
        record->fire("notifications.onClosed"_string, false);
        return;
    }
    auto index = index_of(id);
    if (!index.has_value())
        return;
    auto record = m_records.take(*index);
    if (record.show_reply.has_value())
        (*record.show_reply)(false);
}

void NotificationManager::backend_did_click(u64 id)
{
    if (auto record = m_extension_notifications.get(id); record.has_value()) {
        record->fire("notifications.onClicked"_string);
        return;
    }
    auto index = index_of(id);
    if (!index.has_value())
        return;
    auto const& record = m_records[*index];
    if (record.page && record.page->is_open()) {
        // The click is the user's, so the page may open a window from its handler: The UI process checks the
        // activation it granted, not the one the renderer reports.
        record.page->give_user_activation();
        // The renderer gives the notification's window activation too. The UI process keeps that window's sticky
        // activation for documents in other processes.
        record.page->give_sticky_activation_to_window_of(record.document_id);
        m_clicks_awaiting_reply.append({ record.page, record.page_notification_id });
        record.page->async_notification_clicked(record.page_notification_id);
        return;
    }

    // The page is gone, so the click opens the site instead; the notification has done its job.
    auto origin_url = record.origin_url;
    auto page_id = record.page_id;
    auto traversable = record.traversable;
    auto is_private = record.is_private;
    m_records.remove(*index);
    Application::the().open_url_in_new_tab_from_notification(origin_url, page_id, traversable.ptr(), is_private);
}

void NotificationManager::backend_did_close(u64 id, NotificationBackend::ByUser by_user)
{
    if (auto record = m_extension_notifications.take(id); record.has_value()) {
        record->fire("notifications.onClosed"_string, by_user == NotificationBackend::ByUser::Yes);
        return;
    }
    auto index = index_of(id);
    if (!index.has_value())
        return;
    auto record = m_records.take(*index);
    report_closed(record, by_user == NotificationBackend::ByUser::Yes);
}

}
