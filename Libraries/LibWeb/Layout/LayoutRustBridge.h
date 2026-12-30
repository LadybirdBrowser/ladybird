/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>

namespace Web::Layout {

// Registers the document-side answers every layout pass needs on the arena, once per document.
WEB_API void register_layout_host(NodeArena&, DOM::Document&);

}

extern "C" WEB_API void ladybird_layout_node_shell_destroy(void*);
