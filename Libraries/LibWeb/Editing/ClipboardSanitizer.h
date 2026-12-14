/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>

namespace Web::Editing {

// NB: Null if parsing the markup threw.
// NB: libweb_rust calls this with the selection's live range, see Rust/src/dom/hooks.rs.
DOM::Node* sanitize_clipboard_html(DOM::AbstractRange*, size_t html);

}
