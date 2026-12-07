/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/IntersectionObserver.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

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

    // Whether the last update of intersection observations found the target intersecting.
    bool target_is_intersecting(DOM::Element&) const;
};

GC::Ref<WebIDL::CallbackType> create_lazy_load_intersection_observer_callback(DOM::Document&);

// Margin in intersection_observer.rs: a pixel length or a percentage of [[rootMargin]] or [[scrollMargin]].
struct Margin {
    double value { 0 };
    // The CSS::LengthUnit of a length.
    u8 unit { 0 };
    bool is_percentage { false };
};

// Rect in document_intersection_observers.rs.
struct ObserverRect {
    double x { 0 };
    double y { 0 };
    double width { 0 };
    double height { 0 };
};

// ObserverView in intersection_observer.rs: what the geometry of an observer's root and targets is computed from.
struct ObserverView {
    // The DOM::Node of [[root]], or null for an implicit root observer.
    void* root;
    // The DOM::Document that the observer is registered with, or null if it is gone.
    void* document;
    Margin root_margin[4];
    Margin scroll_margin[4];
    bool track_visibility;
};

// https://www.w3.org/TR/intersection-observer/#intersectionobserver-intersection-root
// Null if the document of an implicit root observer is gone.
GC::Ptr<DOM::Node> intersection_root_node(ObserverView const&);

// https://www.w3.org/TR/intersection-observer/#intersectionobserver-root-intersection-rectangle
// An element root's box is mapped with the compositor's animations sampled at the time, where one is given.
Optional<CSSPixelRect> root_intersection_rectangle(ObserverView const&, DOM::Node& intersection_root, Layout::BegunRead const&, Optional<MonotonicTime> visual_animation_sample_time = {});

// Inflates the clip rect of a scroll container by the [[scrollMargin]] of the ObserverView that the context is.
CSSPixelRect apply_observer_scroll_margin(void const* context, CSSPixelRect clip_rect);

}
