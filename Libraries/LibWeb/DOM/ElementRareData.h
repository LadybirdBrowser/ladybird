/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/WeakHashSet.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/ParkedRandomBaseValues.h>
#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

struct Element::RareData : Node::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual ~RareData() override;
    virtual void visit_edges(Cell::Visitor&) override;

    // NB: libweb_rust defines this, and reads and writes it in place, see Rust/src/dom/element_core.rs.
    RustFFI::ElementRareCore core {};

    mutable OwnPtr<PseudoElementData> pseudo_element_data;

    // NB: Elements with only a class list or pseudo-elements need no additional allocation.
    struct AdditionalData {
        AK_ALLOC_WITH_KMALLOC;

        CustomHighlightStyles custom_highlight_styles;

        // https://drafts.csswg.org/css-anchor-position-1/#implicit-anchor-element
        GC::Weak<Element> implicit_anchor_element;
        GC::WeakHashSet<Element> implicit_anchor_dependents;

        CSS::ParkedRandomBaseValues random_base_values_without_style_node;

        // The stamp Element::animation_style_generation() gives, or 0 while nothing has read one, see Element.cpp.
        u64 animation_style_generation { 0 };
    };
    OwnPtr<AdditionalData> additional_data;

    AdditionalData& ensure_additional_data()
    {
        if (!additional_data)
            additional_data = make<AdditionalData>();
        return *additional_data;
    }

    Optional<CSS::PseudoElement> associated_shadow_host_pseudo_element;
};

}
