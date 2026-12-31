/*
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Animatable.h"
#include <LibWeb/DOM/Element.h>

namespace Web::Animations {

// NB: The element's own destructor has run by now, so the lists no longer have an element to forget.
Animatable::~Animatable()
{
    if (auto* animations = exchange(m_animations, nullptr))
        RustFFI::animations_element_animations_destroy(animations, nullptr);
}

void Animatable::finalize_animations()
{
    if (auto* animations = exchange(m_animations, nullptr))
        RustFFI::animations_element_animations_destroy(animations, &static_cast<DOM::Element&>(*this));
}

extern "C" {

// Declared in Rust/src/animations/element_animations.rs.
RustFFI::ElementAnimations* web_dom_element_ensure_animations(DOM::Node*);
}

RustFFI::ElementAnimations* web_dom_element_ensure_animations(DOM::Node* element)
{
    return &as<DOM::Element>(*element).ensure_animations();
}

RustFFI::ElementAnimations& Animatable::ensure_animations()
{
    if (!m_animations) {
        // NB: From here on, the element dirties itself whenever it is traced, see trace_cxx_members() in libweb_rust.
        GC::remember(&m_animations);
        m_animations = RustFFI::animations_element_animations_create();
    }
    return *m_animations;
}

void Animatable::visit_edges(GC::Cell::Visitor& visitor)
{
    if (!m_animations)
        return;
    RustFFI::animations_element_animations_for_each_host_cell(m_animations, &visitor, visit_host_cell);
}

}
