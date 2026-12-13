/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// Parses a document from the body of its response as the body arrives. Rust/src/incremental_document_parser.rs lays it
// out and allocates it.
class IncrementalDocumentParser final : public GC::ForeignCell {
public:
    static void start(DOM::Document&, Fetch::Infrastructure::ResponseView const&, GC::Ptr<DOM::Document> container_document);
};

}
