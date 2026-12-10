/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::Editing {

// Replace the single legacy <font> run of a node with inline style in the color the run renders with at
// rendered_style_source. Paragraph transfer applies the same compatibility policy in Rust, see editing/replacement.rs.
void materialize_single_run_legacy_font_style(DOM::Node&, DOM::Node& rendered_style_source);

}
