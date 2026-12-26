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
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web {

// What tells which language a page is in, as the raw words of strings whose references this holds, or 0 for none.
struct TranslationLanguageSampleABI {
    FlatPtr declared_language;
    FlatPtr text;
};

namespace DOM {

enum class FullscreenRequester : u8;

}

extern "C" {
// Defined in Bindings/Rust/src/page/state.rs.
GC::ForeignCell* web_page_state_create(Page&, PageClient&);

// Defined in Bindings/Rust/src/page/text_services.rs.
void web_page_queue_editing_tasks(DOM::Node* document, u8 tasks);
void web_page_did_change_selection(DOM::Document&);
void web_page_did_focus(DOM::Document&, DOM::Node* focused, u8 services);
void web_page_request_spell_check(DOM::Node* document, u64 request_id, size_t text);
void web_page_request_writing_suggestion(DOM::Node* document, u64 request_id, size_t text, u32 caret_offset);
void web_page_replace_word_after_typing(DOM::Node* typed_into, u32 typed_code_point);
bool web_page_is_accepted_spelling_word(DOM::Node* document, size_t word);
void web_page_replace_context_menu_misspelling(GC::ForeignCell&, FlatPtr replacement);
void web_page_accept_spelling_word(GC::ForeignCell&, FlatPtr word);
void web_page_forget_accepted_spelling_words(GC::ForeignCell&);
void web_page_did_complete_spelling_menu_action_for_testing(GC::ForeignCell&, FlatPtr menu);
DOM::RustFFI::EventResult web_page_insert_replacement_text(DOM::Document&, FlatPtr text);

// Defined in Bindings/Rust/src/page/fullscreen.rs.
void web_page_request_fullscreen(DOM::Node& element, WebIDL::Promise*, DOM::FullscreenRequester);
void web_page_exit_fullscreen(DOM::Document&, HTML::CrossProcessId const* requesting_navigable_id);
void web_page_run_remaining_exit_fullscreen_steps(DOM::Node* document, bool resize);
bool web_page_fullscreen_container(DOM::Node& container, Fullscreen::RequestType, HTML::CrossProcessId* hosted_root_id);
void web_page_set_viewport_is_fullscreen(GC::ForeignCell&, bool is_fullscreen);
void web_page_did_deny_fullscreen_window(GC::ForeignCell&);
void web_page_container_fullscreen_complete(GC::ForeignCell&, HTML::CrossProcessId const* hosted_root_id);
void web_page_container_unfullscreen_complete(GC::ForeignCell&, HTML::CrossProcessId const* hosted_root_id);

// Defined in Bindings/Rust/src/page/geolocation.rs.
void web_page_receive_geolocation_position(GC::ForeignCell&, u64 id, Geolocation::GeolocationPositionResult const*);
void web_page_set_emulated_position_data(GC::ForeignCell&, Geolocation::GeolocationPositionResult const*);

// Defined in Bindings/Rust/src/page/notifications.rs.
void web_page_receive_notification_report(GC::ForeignCell&, u64 id, Page::NotificationReport);
void web_page_abandon_notifications_of(DOM::Document&);

// Defined in Bindings/Rust/src/page/translation.rs.
void web_page_did_completely_load_document(DOM::Document&);
void web_page_start_translation(GC::ForeignCell&, ReadonlyBytes source_language, ReadonlyBytes target_language);
void web_page_stop_translation(GC::ForeignCell&);
TranslationLanguageSampleABI web_page_translation_language_sample(GC::ForeignCell&);
void web_page_schedule_translation_rescan(DOM::Node* document);

// Defined in Bindings/Rust/src/page/pickers.rs.
bool web_page_show_picker(DOM::Node* input, DOM::RustFFI::InputPicker);
void web_page_close_input_picker(DOM::Node* input, bool even_a_file_picker);
bool web_page_request_select_dropdown(DOM::Node* element, ReadonlySpan<DOM::RustFFI::SelectPickerItem>);
void web_page_close_select_dropdown(DOM::Node* element);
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
