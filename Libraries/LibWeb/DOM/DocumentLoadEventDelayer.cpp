/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

DocumentLoadEventDelayer::DocumentLoadEventDelayer(Document& document, DocumentLoadEventDelayerReason reason)
    : m_document(document)
    , m_reason(reason)
{
    RustFFI::rust_dom_document_start_delaying_the_load_event(m_document.ptr().ptr());
    if (m_reason == DocumentLoadEventDelayerReason::StyleSheetRequest)
        RustFFI::rust_dom_document_increment_number_of_pending_style_sheet_requests(m_document.ptr().ptr());
}

DocumentLoadEventDelayer::DocumentLoadEventDelayer(DocumentLoadEventDelayer&& delayer)
    : m_document(move(delayer.m_document))
    , m_reason(delayer.m_reason)
{
    delayer.m_document = nullptr;
}

DocumentLoadEventDelayer& DocumentLoadEventDelayer::operator=(DocumentLoadEventDelayer&& delayer)
{
    if (this == &delayer)
        return *this;

    if (m_document) {
        if (m_reason == DocumentLoadEventDelayerReason::StyleSheetRequest)
            RustFFI::rust_dom_document_decrement_number_of_pending_style_sheet_requests(m_document.ptr().ptr());
        RustFFI::rust_dom_document_stop_delaying_the_load_event(m_document.ptr().ptr());
    }

    m_document = move(delayer.m_document);
    m_reason = delayer.m_reason;
    delayer.m_document = nullptr;

    return *this;
}

DocumentLoadEventDelayer::~DocumentLoadEventDelayer()
{
    if (m_document && !m_document->has_been_destroyed()) {
        if (m_reason == DocumentLoadEventDelayerReason::StyleSheetRequest)
            RustFFI::rust_dom_document_decrement_number_of_pending_style_sheet_requests(m_document.ptr().ptr());
        RustFFI::rust_dom_document_stop_delaying_the_load_event(m_document.ptr().ptr());
    }
}

}
