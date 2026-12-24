/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>

namespace Web::HTML {

class WEB_API DedicatedWorkerGlobalScope
    : public WorkerGlobalScope {
    WEB_WRAPPABLE(DedicatedWorkerGlobalScope, WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(DedicatedWorkerGlobalScope);

public:
    virtual ~DedicatedWorkerGlobalScope() override;

    GC::Ref<GC::ForeignCell> dedicated_worker_state() const { return m_dedicated_worker_state; }

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
    bool is_supported() const;

    // Requests a near-term "update the rendering of that dedicated worker" pass:
    // run pending animation frame callbacks and commit OffscreenCanvas frames.
    void schedule_rendering_update();

    void display_ticked();
    void display_tick_was_refused();

private:
    explicit DedicatedWorkerGlobalScope(GC::Ref<Web::Page>);

    virtual void visit_edges(Cell::Visitor&) override;

    // The DedicatedWorkerGlobalScope of Bindings/Rust/src/html/dedicated_worker_global_scope.rs.
    GC::Ref<GC::ForeignCell> m_dedicated_worker_state;
};

}
