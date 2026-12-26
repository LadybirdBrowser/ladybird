/*
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Animatable.h"
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::Animations {

Optional<RustFFI::AnimationOwnerSlot> Animatable::owner_slot(Optional<CSS::PseudoElement> pseudo_element)
{
    if (!pseudo_element.has_value())
        return RustFFI::AnimationOwnerSlot { 0 };
    if (!CSS::is_known_pseudo_element_type(*pseudo_element))
        return {};
    return RustFFI::AnimationOwnerSlot { static_cast<u8>(to_underlying(*pseudo_element) + 1) };
}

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

void Animatable::forget_published_effect_descriptions()
{
    if (m_animations)
        RustFFI::animations_element_animations_forget_published_effect_descriptions(m_animations);
}

ElementAnimationList Animatable::associated_animations_in_composite_order()
{
    if (m_animations)
        RustFFI::animations_element_animations_sort_in_composite_order(m_animations);
    return associated_animations_unordered();
}

ElementAnimationList Animatable::associated_animations_unordered() const
{
    return { m_animations, RustFFI::ElementAnimationListKind::Associated, RustFFI::AnimationOwnerSlot { 0 } };
}

bool Animatable::has_associated_animations() const
{
    return !associated_animations_unordered().is_empty();
}

void Animatable::associate_with_animation(AnimationRef const& animation)
{
    auto& element = static_cast<DOM::Element&>(*this);
    if (!RustFFI::animations_element_animations_associate(&ensure_animations(), &element.document().document_animations(), &animation.record(), CSS::StyleEngineFFI::style_engine_is_in_style_stabilization_epoch(&element.document())))
        return;
    // The style engine computes no record for an element whose animations compose its style.
    CSS::StyleEngineFFI::style_engine_record_element_facts(&element, CSS::StyleEngineFFI::ELEMENT_FACTS_ALL);

    DOM::RustFFI::rust_dom_change_associated_animation_count(&element, 1);
    CSS::StyleEngineFFI::style_engine_record_element_associated_with_animation(&element);
}

void Animatable::disassociate_with_animation(AnimationRef const& animation, Optional<EffectRef> const& effect)
{
    auto& element = static_cast<DOM::Element&>(*this);
    auto was_associated = RustFFI::animations_element_animations_disassociate(m_animations, &element.document().document_animations(), &animation.record(), effect.has_value() ? &effect->record() : nullptr);
    CSS::StyleEngineFFI::style_engine_record_element_facts(&element, CSS::StyleEngineFFI::ELEMENT_FACTS_ALL);

    if (was_associated)
        DOM::RustFFI::rust_dom_change_associated_animation_count(&element, -1);
}

void Animatable::on_document_changed(DOM::Document& old_document, DOM::Document& new_document)
{
    if (m_animations)
        RustFFI::animations_element_animations_move_to_document(m_animations, &old_document.document_animations(), &new_document.document_animations(), CSS::StyleEngineFFI::style_engine_is_in_style_stabilization_epoch(&new_document));
}

// The computation of an element's animation definitions matches them against the animations the element already has,
// so the lists publish the name of each and the definition it last had applied to the style engine, which knows the
// element by its identity there, as they change.
static Layout::RustFFI::DocumentHost const* style_engine_host_of(Animatable& animatable)
{
    return CSS::style_engine_host_for_identified(static_cast<DOM::Element&>(animatable));
}

static u32 style_node_of(Animatable& animatable)
{
    return static_cast<DOM::Element&>(animatable).style_node_id().value();
}

void Animatable::cancel_css_animations_and_transitions()
{
    if (!m_animations)
        return;

    GC::RootVector<AnimationRef> animations;
    RustFFI::animations_element_animations_cancel_css_animations_and_transitions(
        m_animations, style_engine_host_of(*this), style_node_of(*this), web_animation_keep_alive_in, web_animation_in_execution_context, &animations, web_animation_perform_host_effect);
}

void Animatable::cancel_css_animations_and_transitions_of(CSS::PseudoElement pseudo_element)
{
    auto slot = owner_slot(pseudo_element);
    if (!m_animations || !slot.has_value())
        return;

    GC::RootVector<AnimationRef> animations;
    RustFFI::animations_element_animations_cancel_css_animations_and_transitions_of_owner(
        m_animations, *slot, style_engine_host_of(*this), style_node_of(*this), web_animation_keep_alive_in, web_animation_in_execution_context, &animations, web_animation_perform_host_effect);
}

void Animatable::play_or_pause_css_animations_as_their_play_state_asks()
{
    if (!m_animations)
        return;

    struct Context {
        GC::RootVector<AnimationRef> animations;
        GC::Ref<DOM::Element> element;
    } context { {}, static_cast<DOM::Element&>(*this) };
    RustFFI::animations_element_animations_play_or_pause_css_animations(
        m_animations,
        [](void* context, RustFFI::AnimationCell const* animation) {
            web_animation_keep_alive_in(&static_cast<Context*>(context)->animations, animation);
        },
        [](void* context, RustFFI::AnimationCell const*, void (*run)(void*), void* run_context) {
            HTML::TemporaryExecutionContext execution_context { static_cast<Context*>(context)->element->document().relevant_settings_object() };
            run(run_context);
        },
        &context, web_animation_perform_host_effect);
}

void Animatable::visit_edges(GC::Cell::Visitor& visitor)
{
    if (!m_animations)
        return;
    RustFFI::animations_element_animations_for_each_host_cell(m_animations, &visitor, visit_host_cell);
}

}
