/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StdLibExtras.h>
#include <LibGC/Cell.h>
#include <LibWeb/Animations/RustFFI.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/Forward.h>

namespace Web::Animations {

namespace Detail {

struct AdoptRecord { };

}

// A reference to a record, which Rust owns and keeps alive for as long as anything references it.
template<typename Self, typename Record, void (*retain)(Record const*), void (*release)(Record const*)>
class RecordRef {
public:
    // Takes a reference of its own to a record something else holds one to.
    explicit RecordRef(Record const& record)
        : m_record(&record)
    {
        retain(m_record);
    }

    // Takes over a reference Rust handed out.
    RecordRef(Detail::AdoptRecord, Record const& record)
        : m_record(&record)
    {
    }

    static Self adopt(Record const& record) { return Self { Detail::AdoptRecord {}, record }; }

    RecordRef(RecordRef const& other)
        : RecordRef(*other.m_record)
    {
    }

    RecordRef(RecordRef&& other)
        : m_record(exchange(other.m_record, nullptr))
    {
    }

    RecordRef& operator=(RecordRef const& other)
    {
        if (this != &other)
            *this = RecordRef { *other.m_record };
        return *this;
    }

    RecordRef& operator=(RecordRef&& other)
    {
        if (this != &other) {
            drop();
            m_record = exchange(other.m_record, nullptr);
        }
        return *this;
    }

    ~RecordRef() { drop(); }

    Record const& record() const { return *m_record; }

    bool operator==(RecordRef const& other) const { return m_record == other.m_record; }

private:
    void drop()
    {
        if (auto const* record = exchange(m_record, nullptr))
            release(record);
    }

    Record const* m_record { nullptr };
};

class EffectRef;

// A reference to the record of an animation.
class AnimationRef : public RecordRef<AnimationRef, RustFFI::AnimationCell, RustFFI::animations_animation_retain, RustFFI::animations_animation_unretain> {
public:
    using RecordRef::RecordRef;

    // Visits what keeps the elements the record names alive: the animation's Animation, or, for an animation without
    // one, those elements. A holder the GC traces visits this.
    void visit_edges(GC::Cell::Visitor&) const;

    // https://www.w3.org/TR/web-animations-1/#animation-associated-effect
    Optional<EffectRef> effect() const;
};

// A reference to the record of an animation effect.
class EffectRef : public RecordRef<EffectRef, RustFFI::AnimationEffectCell, RustFFI::animations_effect_retain, RustFFI::animations_effect_release> {
public:
    using RecordRef::RecordRef;

    // Visits what keeps the element the record targets alive: the effect's AnimationEffect, or, for an effect without
    // one, that element. A holder the GC traces visits this.
    void visit_edges(GC::Cell::Visitor&) const;

    // https://www.w3.org/TR/web-animations-1/#animation-associated-effect
    // The animation whose associated effect this effect is.
    Optional<AnimationRef> associated_animation() const;

    // https://www.w3.org/TR/web-animations-1/#effect-target
    DOM::Element* target() const { return static_cast<DOM::Element*>(RustFFI::animations_effect_target(&record()).element); }
    Optional<CSS::PseudoElement> pseudo_element_type() const;

    // The keyframes the effect runs, which the effect holds until they change.
    RustFFI::KeyframeSet const* keyframe_set() const { return RustFFI::animations_effect_keyframe_set(&record()); }

    bool can_skip_per_frame_style_update() const { return RustFFI::animations_effect_can_skip_per_frame_style_update(&record()); }
};

inline Optional<EffectRef> AnimationRef::effect() const
{
    if (auto const* effect = RustFFI::animations_animation_effect(&record()))
        return EffectRef { *effect };
    return {};
}

inline Optional<AnimationRef> EffectRef::associated_animation() const
{
    if (auto const* animation = RustFFI::animations_effect_associated_animation(&record()))
        return AnimationRef { *animation };
    return {};
}

// Visits a GC cell an animation record names, as a holder of the record the GC traces does.
void visit_host_cell(void* visitor, void* cell, RustFFI::HostCellKind);

// Keeps an animation a procedure hands the host alive, as an AnimationRef appended to the GC::RootVector<AnimationRef>
// `root_vector`, for as long as that lives.
extern "C" void web_animation_keep_alive_in(void* root_vector, RustFFI::AnimationCell const*);
// Runs `run` with `run_context` in an execution context of the relevant realm of `animation`.
extern "C" void web_animation_in_execution_context(void*, RustFFI::AnimationCell const* animation, void (*run)(void*), void* run_context);

extern "C" void web_animation_with_root_vector(void* context, void (*run)(void* context, void* root_vector));

// The relevant settings object of an animation: that of its object, or, for an animation that has none, that of the
// node document of the element that owns it or whose animation element it is.
HTML::EnvironmentSettingsObject& relevant_settings_object_of(AnimationRef const&);

// Performs what a procedure of an animation asked the host to do, which the host hands to the procedures to run. Only
// settling the promises of the animation and queueing its playback events need its object, and an animation that has
// none has nothing to settle them for or to dispatch them at. Bindings/Rust/src/animations calls it too.
extern "C" void web_animation_perform_host_effect(RustFFI::FfiHostEffect const*);

}
