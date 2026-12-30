/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

// Has the process keep the rules of the default user agent sheet and index them on a thread of their own, before the
// first document needing them does, once a task after this one runs.
void prepare_user_agent_rules(DOM::Document&);

// The same, at once and on the calling thread, for a process that has no document yet and must not start a thread: one
// whose copies are to share the rules and their index. The index is that of a page with scripting.
WEB_API void prepare_user_agent_rules_before_any_document();

// Lets go of the parsed sheets and sheet segments only the process keeps, past the documents that used them.
WEB_API void release_kept_style_data();

// Lets go of the shaped texts that the process keeps, for a process short of memory.
WEB_API void release_shaped_texts();

}
