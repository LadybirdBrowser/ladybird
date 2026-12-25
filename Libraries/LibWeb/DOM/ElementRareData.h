/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

struct Element::RareData : Node::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual ~RareData() override;
    virtual void visit_edges(Cell::Visitor&) override;

    // NB: libweb_rust defines this, and reads and writes it in place, see Rust/src/dom/element_core.rs.
    RustFFI::ElementRareCore core {};
};

}
