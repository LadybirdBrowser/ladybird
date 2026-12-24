/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/dedicated_worker_global_scope.rs.
GC::ForeignCell* web_html_dedicated_worker_global_scope_create(DedicatedWorkerGlobalScope&, GC::ForeignCell& worker_global_scope);
bool web_html_dedicated_worker_global_scope_is_supported(GC::ForeignCell&);
void web_html_dedicated_worker_global_scope_schedule_rendering_update(GC::ForeignCell&);
void web_html_dedicated_worker_global_scope_display_ticked(GC::ForeignCell&);
void web_html_dedicated_worker_global_scope_display_tick_was_refused(GC::ForeignCell&);
}

GC_DEFINE_ALLOCATOR(DedicatedWorkerGlobalScope);

DedicatedWorkerGlobalScope::DedicatedWorkerGlobalScope(GC::Ref<Web::Page> page)
    : WorkerGlobalScope(page)
    , m_dedicated_worker_state(*web_html_dedicated_worker_global_scope_create(*this, state()))
{
    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE);
}

DedicatedWorkerGlobalScope::~DedicatedWorkerGlobalScope() = default;

void DedicatedWorkerGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_dedicated_worker_state);
}

bool DedicatedWorkerGlobalScope::is_supported() const
{
    return web_html_dedicated_worker_global_scope_is_supported(m_dedicated_worker_state);
}

void DedicatedWorkerGlobalScope::schedule_rendering_update()
{
    web_html_dedicated_worker_global_scope_schedule_rendering_update(m_dedicated_worker_state);
}

void DedicatedWorkerGlobalScope::display_ticked()
{
    web_html_dedicated_worker_global_scope_display_ticked(m_dedicated_worker_state);
}

void DedicatedWorkerGlobalScope::display_tick_was_refused()
{
    web_html_dedicated_worker_global_scope_display_tick_was_refused(m_dedicated_worker_state);
}

}
