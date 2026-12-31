/*
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/Animations/RustFFI.h>
#include <LibWeb/CSS/PropertyNameAndID.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/Export.h>

namespace Web::Animations {

// https://drafts.csswg.org/web-animations-1/#animatable
// OPTIMIZATION: DOM::Element is the only subclass, which this reaches with a static cast, so that this has no virtual
//               functions, and adds no vtable pointer to every element.
class WEB_API Animatable {
public:
    // The element's lists of its animations, created where it holds none yet, which also follow what the element
    // published of the effects that target it to the style engine.
    RustFFI::ElementAnimations& ensure_animations();

    void associate_with_animation(AnimationRef const&);
    // Disassociates the animation from the element, which `effect`, the animation's associated effect, targeted.
    void disassociate_with_animation(AnimationRef const&, Optional<EffectRef> const& effect);
    void on_document_changed(DOM::Document& old_document, DOM::Document& new_document);
    void cancel_css_animations_and_transitions();
    // Cancels the CSS animations and transitions one of the element's pseudo-elements owns.
    void cancel_css_animations_and_transitions_of(CSS::PseudoElement);
    // Plays or pauses the CSS animations the element and its pseudo-elements own as their animation-play-state last
    // computed.
    void play_or_pause_css_animations_as_their_play_state_asks();

    // The list of the element, or of one of its known pseudo-elements, of the CSS animations and transitions it owns.
    static Optional<RustFFI::AnimationOwnerSlot> owner_slot(Optional<CSS::PseudoElement>);

protected:
    ~Animatable();

    void visit_edges(GC::Cell::Visitor&);
    // Lets go of the animations as the GC finalizes the element, so that an animation that only the lists held is no
    // longer alive to the host before anything else runs.
    void finalize_animations();

private:
    // The lists, created as the element first holds an animation, which the element owns.
    RustFFI::ElementAnimations* m_animations { nullptr };
};

}
