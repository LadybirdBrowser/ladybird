/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Web::DOM {

class Element;
class Node;

}

namespace Web::CSS::Invalidation {

// Publishes the state the element now has and leaves what it invalidates to StyleEngine.
void invalidate_style_after_placeholder_shown_change(DOM::Element&);

// Publishes the validity the element now has, where something may read it.
void record_validity_states(DOM::Element&);

}
