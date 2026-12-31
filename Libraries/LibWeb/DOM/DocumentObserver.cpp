/*
 * Copyright (c) 2023-2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(DocumentObserver);

DocumentObserver::DocumentObserver(Document& document)
    : m_document(document)
{
    m_document->register_document_observer({}, *this);
}

GC::Ref<DocumentObserver> DocumentObserver::create(Document& document)
{
    return GC::Heap::the().allocate<DocumentObserver>(document);
}

void DocumentObserver::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    visitor.visit(m_document_became_active);
    visitor.visit(m_document_became_inactive);
    visitor.visit(m_document_completely_loaded);
    visitor.visit(m_document_readiness_observer);
    visitor.visit(m_document_visibility_state_observer);
}

void DocumentObserver::set_document_became_active(GC::Ptr<GC::Function<void()>> callback)
{
    m_document_became_active = callback;
}

void DocumentObserver::set_document_became_inactive(GC::Ptr<GC::Function<void()>> callback)
{
    m_document_became_inactive = callback;
}

void DocumentObserver::set_document_completely_loaded(GC::Ptr<GC::Function<void()>> callback)
{
    m_document_completely_loaded = callback;
}

void DocumentObserver::set_document_readiness_observer(GC::Ptr<GC::Function<void(HTML::DocumentReadyState)>> callback)
{
    m_document_readiness_observer = callback;
}

void DocumentObserver::set_document_visibility_state_observer(GC::Ptr<GC::Function<void(HTML::VisibilityState)>> callback)
{
    m_document_visibility_state_observer = callback;
}

}
