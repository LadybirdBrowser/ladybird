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

// What tells which language a page is in, as the raw words of strings whose references this holds, or 0 for none.
struct TranslationLanguageSampleABI {
    FlatPtr declared_language;
    FlatPtr text;
};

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

// Defined in Bindings/Rust/src/page/text_services.rs.
void web_page_did_change_selection(DOM::Document&);
void web_page_did_focus(DOM::Document&, DOM::Node* focused, u8 services);
void web_page_replace_context_menu_misspelling(GC::ForeignCell&, FlatPtr replacement);
void web_page_accept_spelling_word(GC::ForeignCell&, FlatPtr word);
void web_page_forget_accepted_spelling_words(GC::ForeignCell&);
void web_page_did_complete_spelling_menu_action_for_testing(GC::ForeignCell&, FlatPtr menu);
DOM::RustFFI::EventResult web_page_insert_replacement_text(DOM::Document&, FlatPtr text);

// Defined in Bindings/Rust/src/page/fullscreen.rs.
void web_page_request_fullscreen_for_webdriver(DOM::Node& element, WebIDL::Promise&);
void web_page_exit_fullscreen(DOM::Document&, HTML::CrossProcessId const& requesting_navigable_id);
bool web_page_fullscreen_container(DOM::Node& container, Fullscreen::RequestType, HTML::CrossProcessId* hosted_root_id);
void web_page_set_viewport_is_fullscreen(GC::ForeignCell&, bool is_fullscreen);
void web_page_did_deny_fullscreen_window(GC::ForeignCell&);
void web_page_container_fullscreen_complete(GC::ForeignCell&, HTML::CrossProcessId const* hosted_root_id);
void web_page_container_unfullscreen_complete(GC::ForeignCell&, HTML::CrossProcessId const* hosted_root_id);

// Defined in Bindings/Rust/src/page/geolocation.rs.
void web_page_receive_geolocation_position(GC::ForeignCell&, u64 id, Geolocation::GeolocationPositionResult const*);
void web_page_set_emulated_position_data(GC::ForeignCell&, Geolocation::GeolocationPositionResult const*);

// Defined in Bindings/Rust/src/page/media_context_menu.rs.
MediaContextMenuABI web_page_open_media_context_menu(DOM::Node&);
void web_page_run_media_context_menu_action(GC::ForeignCell&, MediaContextMenuAction);
void web_page_set_media_context_menu_playback_rate(GC::ForeignCell&, double playback_rate);

// Defined in Bindings/Rust/src/picture_in_picture/picture_in_picture_controller.rs.
void web_page_set_has_picture_in_picture_support(GC::ForeignCell&, bool has_support);
void web_page_did_open_picture_in_picture_window(GC::ForeignCell&, Gfx::IntSize const& window_size);
void web_page_picture_in_picture_window_did_resize(GC::ForeignCell&, Gfx::IntSize const& window_size);
void web_page_picture_in_picture_window_did_close(GC::ForeignCell&, bool pause_video);
void web_picture_in_picture_run_unloading_cleanup_steps(DOM::Document&);

// Defined in Bindings/Rust/src/page/media_elements.rs.
bool web_html_document_is_playing_audio(DOM::Document&);
void web_html_document_run_the_video_frame_request_callbacks(DOM::Document&, double now);
void web_html_document_release_video_frames_held_for_callbacks(DOM::Document&);
void web_page_sync_video_sink_ticking(GC::ForeignCell&, ReadonlySpan<GC::Ref<DOM::Document>> laid_out_documents);
void web_page_register_video_sinks(GC::ForeignCell&);
void web_page_unregister_video_sinks(GC::ForeignCell&);

// Defined in Bindings/Rust/src/page/notifications.rs.
void web_page_receive_notification_report(GC::ForeignCell&, u64 id, Page::NotificationReport);
void web_page_abandon_notifications_of(DOM::Document&);

// Defined in Bindings/Rust/src/page/translation.rs.
void web_page_did_completely_load_document(DOM::Document&);
void web_page_start_translation(GC::ForeignCell&, ReadonlyBytes source_language, ReadonlyBytes target_language);
void web_page_stop_translation(GC::ForeignCell&);
TranslationLanguageSampleABI web_page_translation_language_sample(GC::ForeignCell&);

// Defined in Bindings/Rust/src/html/autoplay.rs.
void web_html_set_autoplay_policy(HTML::AutoplayPolicy);
void web_html_add_autoplay_policy_of_site(FlatPtr site, HTML::AutoplayPolicy);

// Defined in Bindings/Rust/src/html/favicon.rs.
void web_html_load_fallback_favicon_if_needed(DOM::Document&);
void web_html_update_favicon_for_media_queries(DOM::Document&);

// Defined in Bindings/Rust/src/page/pickers.rs.
void web_page_close_picker_of_destroyed_document(DOM::Node&);
void web_page_select_dropdown_closed(GC::ForeignCell&, u64 request_id, u32 const* chosen_id);
void web_page_color_picker_update(GC::ForeignCell&, u64 request_id, FlatPtr const* color, bool closed);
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
