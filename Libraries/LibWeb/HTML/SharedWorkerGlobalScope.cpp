/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/SharedWorkerGlobalScope.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(SharedWorkerGlobalScope);

SharedWorkerGlobalScope::SharedWorkerGlobalScope(GC::Ref<Web::Page> page)
    : WorkerGlobalScope(page)
{
    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_SHARED_WORKER_GLOBAL_SCOPE);
}

SharedWorkerGlobalScope::~SharedWorkerGlobalScope() = default;

}
