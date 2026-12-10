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
// editing history reaches the selection of the document, the events and the user interface that C++ keeps.
struct RustEditingHooks {
    static void capture_document_selection(DOM::Node* editing_host, DOM::RustFFI::DocumentSelectionSnapshot*);
    static void restore_document_selection(DOM::Node* document, DOM::RustFFI::DocumentSelectionSnapshot const*);
    static bool dispatch_history_input_event(DOM::Node* editing_host, DOM::RustFFI::HistoryAction, bool before_input);
    static void editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo);
    static void text_area_record_user_edit(DOM::Node* text_area, size_t previous_value);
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
