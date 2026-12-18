/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/WeakHashSet.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/ParkedRandomBaseValues.h>
#include <LibWeb/CSS/StylePropertyMap.h>
#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

struct Element::RareData
    : Node::RareData
    , SlottableMixin::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual ~RareData() override;
    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ptr<CSS::StylePropertyMap> attribute_style_map;
    GC::Ptr<DOMTokenList> class_list;
    mutable OwnPtr<PseudoElementData> pseudo_element_data;
    // NB: Few elements have an ARIA element reference, and many have rare data, so the references are a block of their own.
    OwnPtr<ARIA::ARIAMixin::RareData> aria;

    // NB: Elements with only a class list or pseudo-elements need no additional allocation.
    struct AdditionalData {
        AK_ALLOC_WITH_KMALLOC;

        void visit_edges(Cell::Visitor&);

        CustomHighlightStyles custom_highlight_styles;

        // The presentational hints the element last published to its style engine, which only elements whose
        // attributes map to hints have.
        Vector<CSS::PresentationalHint> published_presentational_hint_properties;

        // https://drafts.csswg.org/css-anchor-position-1/#implicit-anchor-element
        GC::Weak<Element> implicit_anchor_element;
        GC::WeakHashSet<Element> implicit_anchor_dependents;

        // https://www.w3.org/TR/intersection-observer/#dom-element-registeredintersectionobservers-slot
        // Element objects have an internal [[RegisteredIntersectionObservers]] slot, which is initialized to an empty
        // list.
        // NB: A cell of the Rust implementation of IntersectionObserver, which keeps the observers alive, or null.
        GC::Ptr<GC::ForeignCell> registered_intersection_observers;

        // https://drafts.csswg.org/resize-observer-1/#lifetime
        // NB: An observer observing this element must stay alive, so the element holds it.
        GC::Ptr<GC::ForeignCell> registered_resize_observers;

        CSS::ParkedRandomBaseValues random_base_values_without_style_node;

        // https://html.spec.whatwg.org/multipage/dom.html#dom-dataset-dev
        GC::Ptr<HTML::DOMStringMap> dataset;

        // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cryptographicnonce
        Utf16String cryptographic_nonce;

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

    Optional<Utf16FlyString> name;

    // https://w3c.github.io/webappsec-csp/#is-element-nonceable
    // AD-HOC: We need to know the element had a duplicate attribute when it was created from the HTML parser.
    //         However, there currently isn't any specified way to do this, so we store a flag on the token, which is
    //         then passed down to here. This is used by Content Security Policy to disable the nonce attribute if this
    //         flag is set.
    bool had_duplicate_attribute_during_tokenization { false };

    // NB: Among the bools, where it takes no padding of its own.
    Optional<CSS::PseudoElement> associated_shadow_host_pseudo_element;

    // https://drafts.csswg.org/css-contain/#proximity-to-the-viewport
    ProximityToTheViewport proximity_to_the_viewport { ProximityToTheViewport::NotDetermined };

    // https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
    bool captured_in_a_view_transition { false };
};

}
