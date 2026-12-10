/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Forward.h>

namespace Web::Editing {

// Undo/redo for user editing lives in Rust, see Rust/src/editing/history.rs. These are the callbacks through which the
// editing history and the editing algorithms in Rust reach the selection, the inline style and the editing state of the
// document, the events and the user interface that C++ keeps.
struct RustEditingHooks {
    static bool dispatch_history_input_event(DOM::Node* editing_host, DOM::RustFFI::HistoryAction, bool before_input);
    static void editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo);
    static void text_area_record_user_edit(DOM::Node* text_area, size_t previous_value);
    static DOM::Node* create_element_named(DOM::Node* document, size_t local_name, DOM::RustFFI::ElementCreation);
    static void set_inline_style_property(DOM::Node* element, u16 property, size_t value);
    static bool parse_a_css_color(size_t value, DOM::Node* context, u32* rgba, u8* flags);
    static bool author_style_sheet_sets_white_space(DOM::Node* element);
    static DOM::Node* create_contextual_fragment(DOM::AbstractRange* range, size_t html);
    static DOM::RustFFI::InlineStyleRedundancyKind inline_style_without_redundant_declarations(DOM::Node* element, size_t* serialized_style);
    static bool materialized_legacy_font_color(DOM::Node* font, size_t* color);
    static bool script_edits_for_the_user(DOM::Node* document);
    static void did_make_user_edit(DOM::Node* document);
    static bool perform_clipboard_action(DOM::Node* document, bool cut);
    static void edit_text_control(DOM::Node* control, DOM::RustFFI::EditingCommand, size_t value);
    static void finish_editing_command(DOM::Node* document, DOM::Node* editing_host, u8 tasks, size_t input_type, size_t data);
    static void request_spell_check(DOM::Node* document, u64 request_id, size_t text);
    static bool is_accepted_spelling_word(DOM::Node* document, size_t word);
    static void spelling_markers_changed(DOM::Node* document);
    static void request_writing_suggestion(DOM::Node* document, u64 request_id, size_t text, u32 caret_offset);
    static void writing_suggestion_changed(DOM::Node* document, DOM::Node* old_text, DOM::Node* new_text, size_t offset, size_t remainder);
    static bool can_draw_writing_suggestion_at(DOM::Node* text);
};

// What the spellchecker and the writing suggestions in Rust need to know of the page, the window and the input method,
// as DOM::RustFFI::EDITING_SERVICE_* flags, see Rust/src/editing/document_editing.rs.
u8 editing_services(DOM::Document&);

// Queues the global tasks the spellchecker and the writing suggestions in Rust want, as DOM::RustFFI::EDITING_TASK_*
// flags.
void queue_editing_tasks(DOM::Document&, u8 tasks);

// Tells the spellchecker and the writing suggestions in Rust that a user edit changed the value of a text control.
void did_user_edit_text_control(DOM::Node& control);

// Drops the writing suggestion that shows in the document, for code outside LibWeb.
WEB_API void dismiss_writing_suggestion(DOM::Document&);

// Editing code must perform DOM mutations through the Editing proxy functions while a command is being recorded, or the
// mutation silently escapes undo. C++ editing code that builds detached staging content itself brackets that with this
// scope, so that its mutations are not diagnosed as unrecorded edits.
class ProxyMutationScope {
    AK_MAKE_NONCOPYABLE(ProxyMutationScope);
    AK_MAKE_NONMOVABLE(ProxyMutationScope);

public:
    explicit ProxyMutationScope(DOM::Node&);
    ~ProxyMutationScope();

private:
    GC::Ref<DOM::Document> m_document;
    bool m_entered { false };
};

}
