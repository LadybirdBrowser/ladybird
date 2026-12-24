/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/Node.h>
#include <LibWeb/Forward.h>

namespace Web::Editing {

// Undo/redo for user editing lives in Rust, see Rust/src/editing/history.rs. These are the callbacks through which the
// editing history and the editing algorithms in Rust reach the selection, the inline style and the editing state of the
// document, the events and the user interface that C++ keeps.
struct RustEditingHooks {
    static bool dispatch_history_input_event(DOM::Node* editing_host, DOM::RustFFI::HistoryAction, bool before_input);
    static void editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo);
    static void set_inline_style_property(DOM::Node* element, u16 property, size_t value);
    static bool parse_a_css_color(size_t value, DOM::Node* context, u32* rgba, u8* flags);
    static DOM::Node* create_contextual_fragment(DOM::AbstractRange* range, size_t html, bool inert);
    static bool materialized_legacy_font_color(DOM::Node* font, size_t* color);
    static void did_make_user_edit(DOM::Node* document);
    static size_t text_content_of_html_fragment(DOM::Node* document, size_t html);
    static void scroll_selection_focus_into_view(DOM::Node* document);
    static void writing_suggestion_changed(DOM::Node* text);
    static bool can_draw_writing_suggestion_at(DOM::Node* text);
};

// What the spellchecker and the writing suggestions in Rust need to know of the page, the window and the input method,
// as DOM::RustFFI::EDITING_SERVICE_* flags, see Rust/src/editing/document_editing.rs.
extern "C" u8 web_page_editing_services(DOM::Node* document);

// Drops the writing suggestion that shows in the document, for code outside LibWeb.
WEB_API void dismiss_writing_suggestion(DOM::Document&);

struct InputMethodSurroundingText {
    i32 cursor { 0 };
    i32 anchor { 0 };
    Utf16String before;
    Utf16String after;
};
WEB_API InputMethodSurroundingText input_method_surrounding_text(DOM::Document&);

}
