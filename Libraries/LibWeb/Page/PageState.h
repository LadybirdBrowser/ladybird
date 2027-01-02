/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Fullscreen/FullscreenRequestType.h>
#include <LibWebCommon/HTML/AutoplayPolicy.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web {

// What the context menu of a media element shows of it.
struct MediaContextMenuABI {
    bool is_video;
    bool is_playing;
    bool is_muted;
    bool has_user_agent_controls;
    bool is_looping;
    bool is_showing_statistics;
    bool is_fullscreen;
    bool is_picture_in_picture;
    bool can_enter_picture_in_picture;
    bool ignores_playback_rate;
    double playback_rate;
};

extern "C" {
// Defined in Bindings/Rust/src/page/state.rs.
GC::ForeignCell* web_page_state_create(Page&, PageClient&);

// Defined in Bindings/Rust/src/page/fullscreen.rs.
void web_page_request_fullscreen_for_webdriver(DOM::Node& element, WebIDL::Promise&);
void web_page_exit_fullscreen(DOM::Document&, HTML::CrossProcessId const& requesting_navigable_id);
bool web_page_fullscreen_container(DOM::Node& container, HTML::CrossProcessId const& requesting_navigable_id, Fullscreen::RequestType);
void web_page_set_viewport_is_fullscreen(GC::ForeignCell&, bool is_fullscreen);

// Defined in Bindings/Rust/src/page/geolocation.rs.
void web_page_cancel_geolocation_position_request(GC::ForeignCell&);

// Defined in Bindings/Rust/src/page/media_context_menu.rs.
MediaContextMenuABI web_page_open_media_context_menu(DOM::Node&);

// Defined in Bindings/Rust/src/page/media_elements.rs.
void web_page_register_video_sinks(GC::ForeignCell&);
void web_page_unregister_video_sinks(GC::ForeignCell&);

// Defined in Bindings/Rust/src/page/notifications.rs.
void web_page_receive_notification_report(GC::ForeignCell&, u64 id, Page::NotificationReport);

// Defined in Bindings/Rust/src/clipboard/clipboard_actions.rs.
void web_page_copy_png_image(GC::ForeignCell&, ReadonlyBytes png);

// Defined in Bindings/Rust/src/page/editing_commands.rs.
void web_page_update_input_method_state(GC::ForeignCell&);

// Defined in Bindings/Rust/src/page/messages_from_browser.rs.
void web_page_handle_message_from_browser(GC::ForeignCell&, IPC::FfiRawMessage);

// Defined in Bindings/Rust/src/html/autoplay.rs.
void web_html_set_autoplay_policy(HTML::AutoplayPolicy);
void web_html_add_autoplay_policy_of_site(FlatPtr site, HTML::AutoplayPolicy);

// Defined in Bindings/Rust/src/html/favicon.rs.
void web_html_load_fallback_favicon_if_needed(DOM::Document&);
void web_html_update_favicon_for_media_queries(DOM::Document&);

// Defined in Bindings/Rust/src/css/document_media_query_lists.rs.
void web_media_query_lists_evaluate_and_report_changes(DOM::Document&);

// Defined in Bindings/Rust/src/page/pickers.rs.
void web_page_close_picker_of_destroyed_document(DOM::Node&);
void web_page_select_dropdown_closed(GC::ForeignCell&, u64 request_id, u32 const* chosen_id);
void web_page_date_picker_closed(GC::ForeignCell&, FlatPtr const* value);
DOM::Node* web_page_take_file_picker_target(GC::ForeignCell&);

// Defined in Page/Page.cpp.
GC::ForeignCell* web_page_state_of_document(DOM::Document&);
void web_page_for_each_hosted_document(Page&, void* context, void (*append)(void*, DOM::Document*));
void web_page_did_change_translator_of(DOM::Document&);
bool web_page_hosted_root_of(DOM::Document&, HTML::CrossProcessId*);
void web_page_unfullscreen_descendant_documents(DOM::Document&);
void web_page_take_held_viewport_size(Page&);
}

}
