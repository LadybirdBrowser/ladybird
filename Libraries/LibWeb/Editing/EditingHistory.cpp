/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>

namespace Web::Editing {

InputMethodSurroundingText input_method_surrounding_text(DOM::Document& document)
{
    auto text = DOM::RustFFI::rust_editing_input_method_surrounding_text(&document);
    return { text.cursor, text.anchor, Utf16String::adopt_raw(text.before), Utf16String::adopt_raw(text.after) };
}

void dismiss_writing_suggestion(DOM::Document& document)
{
    // NB: Only a document whose writing suggestion follows the caret has one showing or on its way.
    if (document.editing_follows_caret())
        DOM::RustFFI::rust_editing_dismiss_writing_suggestion(&document);
}

}
