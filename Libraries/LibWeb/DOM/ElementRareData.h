/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

struct Element::RareData : Node::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual ~RareData() override;
    virtual void visit_edges(Cell::Visitor&) override;

    // NB: libweb_rust defines this, and reads and writes it in place, see Rust/src/dom/element_core.rs.
    RustFFI::ElementRareCore core {};

    mutable OwnPtr<PseudoElementData> pseudo_element_data;

    Optional<CSS::PseudoElement> associated_shadow_host_pseudo_element;
};

}
