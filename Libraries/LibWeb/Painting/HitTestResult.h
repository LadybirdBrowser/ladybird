/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/AbstractRange.h>
#include <LibWeb/DOM/NodeIdentity.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/TextAffinity.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Painting {

struct HitTestResult {
    DOM::NodeIdentity node;
    Compositing::RustFFI::NodeSlotId hit_node;
    NonnullRefPtr<Layout::NodeArena> arena;
    // The box whose resizer was hit.
    Optional<Compositing::RustFFI::NodeSlotId> resize_handle {};
    // A scrollbar takes the pointer in the compositor, and the scroller is hit here.
    bool is_scrollbar { false };
    size_t index_in_node { 0 };
    bool is_text_fragment { false };

    DOM::Node* dom_node() const;
    Layout::Node* layout_node(Layout::BegunRead const& read) const { return layout_node_for_committed_slot(read, *arena, hit_node); }
};

}
