/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Painting {

// Returns whether the content of a navigable container of the document has a context the compositor draws.
WEB_API bool reconcile_navigable_container_paint_facts(Layout::BegunRead const&, DOM::Document const&);

}
