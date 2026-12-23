/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web {

extern "C" {
// Defined in Bindings/Rust/src/page/state.rs.
GC::ForeignCell* web_page_state_create(Page&, PageClient&);

// Defined in Bindings/Rust/src/page/text_services.rs.
void web_page_queue_editing_tasks(DOM::Node* document, u8 tasks);
void web_page_did_change_selection(DOM::Document&);
void web_page_did_focus(DOM::Document&, DOM::Node* focused, u8 services);
void web_page_did_end_input_method_composition(DOM::Document&);
void web_page_request_spell_check(DOM::Node* document, u64 request_id, size_t text);
void web_page_request_writing_suggestion(DOM::Node* document, u64 request_id, size_t text, u32 caret_offset);
void web_page_replace_word_after_typing(DOM::Node* typed_into, u32 typed_code_point);
bool web_page_is_accepted_spelling_word(DOM::Node* document, size_t word);
void web_page_replace_context_menu_misspelling(GC::ForeignCell&, FlatPtr replacement);
void web_page_accept_spelling_word(GC::ForeignCell&, FlatPtr word);
void web_page_forget_accepted_spelling_words(GC::ForeignCell&);
void web_page_did_complete_spelling_menu_action_for_testing(GC::ForeignCell&, FlatPtr menu);

// Defined in Page/Page.cpp.
GC::ForeignCell* web_page_state_of_document(DOM::Document&);
void web_page_for_each_hosted_document(Page&, void* context, void (*append)(void*, DOM::Document*));
bool web_page_insert_replacement_text(DOM::Document&, FlatPtr text);
}

}
