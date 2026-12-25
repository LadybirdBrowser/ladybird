/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::DOM {

// Shared with Rust's CppElementFlags (see Rust/src/dom/element_core.rs).
struct CppElementFlags {
    // Authoritative dependency marks left by the element's latest style computation.
    bool style_uses_attr_css_function : 1 { false };
    bool style_uses_if_css_function : 1 { false };
    bool style_depends_on_viewport_metrics : 1 { false };
    bool style_uses_custom_function : 1 { false };
    bool style_depends_on_size_container_query : 1 { false };
    bool style_depends_on_style_container_query : 1 { false };
    bool is_style_query_container : 1 { false };
    bool is_size_query_container : 1 { false };
    bool style_uses_tree_counting_function : 1 { false };
    // NB: Rust sets this.
    bool is_intersection_observer_root : 1 { false };
};

static_assert(sizeof(CppElementFlags) == 2 && alignof(CppElementFlags) == 1);

}
