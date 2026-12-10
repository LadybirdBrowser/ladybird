/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/Editing/MutationTrackedRange.h>

namespace Web::Editing {

MutationTrackedRange::MutationTrackedRange(GC::Ref<DOM::Range> range)
    : m_range(range)
    , m_document(range->start_container()->document())
{
    DOM::RustFFI::rust_editing_set_range_is_mutation_tracked(m_document.ptr(), m_range.ptr(), true);
}

MutationTrackedRange::~MutationTrackedRange()
{
    DOM::RustFFI::rust_editing_set_range_is_mutation_tracked(m_document.ptr(), m_range.ptr(), false);
}

}
