/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/Node.h>
#include <LibWeb/Forward.h>

namespace Web::Editing {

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
