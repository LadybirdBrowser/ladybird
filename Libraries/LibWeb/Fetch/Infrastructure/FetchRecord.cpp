/*
 * Copyright (c) 2024, Mohamed amine Bounya <mobounya@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibWeb/Fetch/Infrastructure/FetchRecord.h>

namespace Web::Fetch::Infrastructure {

GC_DEFINE_ALLOCATOR(FetchRecord);

GC::Ref<FetchRecord> FetchRecord::create(NonnullRefPtr<Infrastructure::Request> request, GC::Ptr<Fetch::Infrastructure::FetchController> fetch_controller)
{
    return GC::Heap::the().allocate<FetchRecord>(request, fetch_controller);
}

FetchRecord::FetchRecord(NonnullRefPtr<Infrastructure::Request> request, GC::Ptr<Fetch::Infrastructure::FetchController> fetch_controller)
    : m_request(move(request))
    , m_fetch_controller(fetch_controller)
{
}

void FetchRecord::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_fetch_controller);
}

void FetchRecord::finalize()
{
    Base::finalize();

    // NB: A fetch whose client another process hosts has no fetch group here.
    if (m_list_node.is_in_list())
        m_list_node.remove();
}

}
