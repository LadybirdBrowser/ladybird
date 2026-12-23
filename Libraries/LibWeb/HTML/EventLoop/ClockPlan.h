/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Page/PageCursor.h>

namespace Web::HTML {

// Seals the plan of the clock lane of the frame a rendering update of `document` presented, in place of the last one:
// which elements the render clock may sample the running animations of, and until when, and what it hovers under the
// pointer, or none unless `may_plan`. Answers whether there is one.
bool seal_clock_plan(DOM::Document&, bool may_plan, u64 update_serial);

// Whether the render clock may hover what is under the pointer while a task runs.
bool hover_lane_is_enabled();

// The page's cursor, as what the mouse hovers asks it to show a cursor: a hover of the render clock does so on the Render
// thread.
Layout::RustFFI::FfiPageCursor ffi_page_cursor(PageCursor&);

}
