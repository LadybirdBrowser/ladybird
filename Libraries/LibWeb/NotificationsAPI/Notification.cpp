/*
 * Copyright (c) 2025, Niccolo Antonelli-Dziri <niccolo.antonelli-dziri@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Bindings/Notification.h>
#include <LibWebCommon/NotificationsAPI/NotificationData.h>

namespace Web::NotificationsAPI {

namespace {

struct NotificationDataAbi {
    FlatPtr title;
    FlatPtr body;
    FlatPtr tag;
    FlatPtr language;
    u8 direction;
    bool has_silent;
    bool silent;
    bool require_interaction;
    bool renotify;
};

}

extern "C" {
void web_notifications_api_show_notification(HTML::Window*, u64 notification_id, NotificationDataAbi const*, Gfx::DecodedImageFrame const* icon);
void web_notifications_api_request_close_notification(HTML::Window*, u64 notification_id);
void web_notifications_api_abandon_notification(HTML::Window*, u64 notification_id);
void web_notifications_api_handle_notification_click(HTML::Window*, u64 notification_id, bool into_focus);
}

static_assert(to_underlying(Bindings::NotificationDirection::Auto) == 0);
static_assert(to_underlying(Bindings::NotificationDirection::Ltr) == 1);
static_assert(to_underlying(Bindings::NotificationDirection::Rtl) == 2);

void web_notifications_api_show_notification(HTML::Window* window, u64 notification_id, NotificationDataAbi const* data, Gfx::DecodedImageFrame const* icon)
{
    NotificationData notification_data {
        .title = Utf16String::from_raw(data->title),
        .body = Utf16String::from_raw(data->body),
        .tag = Utf16String::from_raw(data->tag),
        .language = Utf16String::from_raw(data->language),
        .direction = static_cast<Bindings::NotificationDirection>(data->direction),
        .silent = data->has_silent ? Optional<bool> { data->silent } : Optional<bool> {},
        .require_interaction = data->require_interaction,
        .renotify = data->renotify,
    };
    RefPtr<Gfx::Bitmap const> icon_resource = icon ? icon->bitmap_sharing_pixels() : nullptr;
    window->page().client().page_did_request_show_notification(notification_id, window->associated_document().id(), notification_data, icon_resource,
        GC::create_function(window->heap(), GC::captures(window->page(), notification_id), [](auto& page, auto id, bool shown) {
            page.receive_notification_report(id, shown ? Page::NotificationReport::Shown : Page::NotificationReport::FailedToShow);
        }));
}

void web_notifications_api_request_close_notification(HTML::Window* window, u64 notification_id)
{
    window->page().client().page_did_request_close_notification(notification_id);
}

void web_notifications_api_abandon_notification(HTML::Window* window, u64 notification_id)
{
    window->page().client().page_did_abandon_notification(notification_id);
}

void web_notifications_api_handle_notification_click(HTML::Window* window, u64 notification_id, bool into_focus)
{
    window->page().client().page_did_handle_notification_click(notification_id, into_focus);
}

}
