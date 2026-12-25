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
    GC_CELL(DedicatedWorkerGlobalScope, WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(DedicatedWorkerGlobalScope);

public:
    static constexpr u8 event_target_core_flag = DOM::RustFFI::EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE;

    virtual ~DedicatedWorkerGlobalScope() override;

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
    bool is_supported() const;

    void display_ticked();
    void display_tick_was_refused();

private:
    explicit DedicatedWorkerGlobalScope(GC::Ref<Web::Page>);

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ref<GC::ForeignCell> dedicated_worker_state() const { return m_core.state.as_nonnull(); }

    alignas(WorkerGlobalScope) DOM::RustFFI::DedicatedWorkerGlobalScopeCore m_core {};
};

}
