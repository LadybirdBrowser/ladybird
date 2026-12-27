/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::DOM::RustFFI {

struct IntersectionObservationFacts;

}

namespace Web::IntersectionObserver {

// https://w3c.github.io/IntersectionObserver/#intersection-observer-interface
// The state and the algorithms of an observer are in Rust, in Bindings/Rust/src/intersection_observer. This is what the
// C++ code asks of the observers that a document creates for itself.
class IntersectionObserver final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(IntersectionObserver, intersection_observer)

public:
    // An observer of the document with an implicit root and the margins, whose callback is the callback.
    [[nodiscard]] static GC::Ref<IntersectionObserver> create_internal(DOM::Document&, GC::Ref<WebIDL::CallbackType>, Utf16String root_margin, Utf16String scroll_margin);

    void observe(DOM::Element&);
    void unobserve(DOM::Element&);

    // Whether the last update of intersection observations found the target intersecting, or nothing if no update has
    // observed it yet.
    Optional<bool> target_is_intersecting(DOM::Element&) const;
};

GC::Ref<WebIDL::CallbackType> create_lazy_load_intersection_observer_callback(DOM::Document&);

// The facts of the document that the intersection observations of a rendering update read, see
// intersection_observation_facts() in Rust/src/dom/hooks.rs.
DOM::Node* intersection_observation_facts(DOM::Node* document, DOM::Node* observer_document, DOM::RustFFI::IntersectionObservationFacts*);

}
