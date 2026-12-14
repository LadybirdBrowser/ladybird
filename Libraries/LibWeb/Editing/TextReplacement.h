/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibWeb/Forward.h>

namespace Web::Editing {

// Asks for the user's replacement for the word a typed character just ended (a macOS Text Replacement, e.g.), and makes
// it as an "insertReplacementText" edit.
// NB: The node of the InputEventsTarget typed into is its document, for an editing host, or the text control.
void replace_word_after_typing(DOM::Node* document, DOM::Node* typed_into, u32 typed_code_point);

}
