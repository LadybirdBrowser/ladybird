/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>

namespace Web::HTML {

class WEB_API SharedWorkerGlobalScope
    : public WorkerGlobalScope {
    GC_CELL(SharedWorkerGlobalScope, WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(SharedWorkerGlobalScope);

public:
    static constexpr u8 event_target_core_flag = DOM::RustFFI::EVENT_TARGET_IS_SHARED_WORKER_GLOBAL_SCOPE;

    virtual ~SharedWorkerGlobalScope() override;

private:
    explicit SharedWorkerGlobalScope(GC::Ref<Web::Page>);
};

}
