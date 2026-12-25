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
void web_html_dedicated_worker_global_scope_display_ticked(GC::ForeignCell&);
void web_html_dedicated_worker_global_scope_display_tick_was_refused(GC::ForeignCell&);
}

GC_DEFINE_ALLOCATOR(DedicatedWorkerGlobalScope);

DedicatedWorkerGlobalScope::DedicatedWorkerGlobalScope(GC::Ref<Web::Page> page)
    : WorkerGlobalScope(page)
{
    // NB: Rust reads a DedicatedWorkerGlobalScope as the DedicatedWorkerGlobalScopePrefix it starts with.
    static_assert(offsetof(DedicatedWorkerGlobalScope, m_core) == offsetof(DOM::RustFFI::DedicatedWorkerGlobalScopePrefix, core));
    static_assert(offsetof(DedicatedWorkerGlobalScope, m_core) >= sizeof(WorkerGlobalScope));

    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE);
    m_core.state = *web_html_dedicated_worker_global_scope_create(*this, state());
}

DedicatedWorkerGlobalScope::~DedicatedWorkerGlobalScope() = default;

void DedicatedWorkerGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_core.state);
}

bool DedicatedWorkerGlobalScope::is_supported() const
{
    return web_html_dedicated_worker_global_scope_is_supported(dedicated_worker_state());
}

void DedicatedWorkerGlobalScope::display_ticked()
{
    web_html_dedicated_worker_global_scope_display_ticked(dedicated_worker_state());
}

void DedicatedWorkerGlobalScope::display_tick_was_refused()
{
    web_html_dedicated_worker_global_scope_display_tick_was_refused(dedicated_worker_state());
}

}
