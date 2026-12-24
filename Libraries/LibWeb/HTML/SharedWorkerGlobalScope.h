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
    WEB_WRAPPABLE(SharedWorkerGlobalScope, WorkerGlobalScope);
    GC_DECLARE_ALLOCATOR(SharedWorkerGlobalScope);

public:
    virtual ~SharedWorkerGlobalScope() override;

    void close();

private:
    explicit SharedWorkerGlobalScope(GC::Ref<Web::Page>);
};

}
