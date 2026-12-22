/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::DOM {

// Whether the element is among the skipped contents of a flat-tree ancestor, which content-visibility: hidden makes
// skip its contents. Style must be up to date.
// https://drafts.csswg.org/css-contain-2/#skips-its-contents
bool is_in_content_visibility_hidden_skipped_contents(Element const&);

}
