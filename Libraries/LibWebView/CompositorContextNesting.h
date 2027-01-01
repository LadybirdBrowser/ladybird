/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/Page/CompositorContextId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// Nests the compositor context of a frame in that of its parent when two pages host them, since only the browser knows
// the whole tree of frames. A page nests the contexts of the frames it hosts in those of the parents it hosts.
class WEBVIEW_API CompositorContextNesting {
public:
    static void frame_may_have_moved(CanonicalNavigable const&);
    static void frames_will_be_removed(CanonicalNavigable const&);
    void nest_contexts_made_anew();

    size_t nesting_count() const;
    Function<void(Web::CompositorContextId, Optional<Web::CompositorContextId> parent_context_id)> on_nest_for_testing;

private:
    struct Nesting {
        Web::CompositorContextId context_id;
        Web::CompositorContextId parent_context_id;
    };

    void nest(CanonicalTraversable const&, CanonicalNavigable const& frame);
    void send_nesting(Web::CompositorContextId, Optional<Web::CompositorContextId> parent_context_id);

    HashMap<Web::HTML::CrossProcessId, HashMap<Web::HTML::CrossProcessId, Nesting>> m_nestings_of_tab;
};

}
