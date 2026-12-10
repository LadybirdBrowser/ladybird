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
    static void capture_document_selection(DOM::Node* editing_host, DOM::RustFFI::DocumentSelectionSnapshot*);
    static void restore_document_selection(DOM::Node* document, DOM::RustFFI::DocumentSelectionSnapshot const*);
    static bool dispatch_history_input_event(DOM::Node* editing_host, DOM::RustFFI::HistoryAction, bool before_input);
    static void editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo);
    static void text_area_record_user_edit(DOM::Node* text_area, size_t previous_value);
    static DOM::Node* create_element_named(DOM::Node* document, size_t local_name, DOM::RustFFI::ElementCreation);
    static void set_inline_style_property(DOM::Node* element, u16 property, size_t value);
    static bool parse_a_css_color(size_t value, DOM::Node* context, u32* rgba, u8* flags);
    static bool css_styling_flag(DOM::Node* document);
    static size_t default_single_line_container_name(DOM::Node* document);
    static bool author_style_sheet_sets_white_space(DOM::Node* element);
    static void change_selection(DOM::Node* document, DOM::RustFFI::SelectionChange, DOM::Node* node, u32 offset);
    static bool selection_focus_is_downstream(DOM::Node* document);
    static DOM::Node* create_contextual_fragment(DOM::AbstractRange* range, size_t html);
    static void replace_selection_with_fragment(DOM::Node* document, DOM::Node* fragment);
};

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
