/*
 * Copyright (c) 2018-2026, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <LibGfx/Forward.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::CSS {

// The working set the style engine updates an element's animated style in, which this owns.
class AnimationWorkingSet {
    AK_MAKE_NONCOPYABLE(AnimationWorkingSet);

public:
    AnimationWorkingSet() = default;
    explicit AnimationWorkingSet(ComputedValuesFFI::AnimationWorkingSet* working_set)
        : m_working_set(working_set)
    {
    }
    AnimationWorkingSet(AnimationWorkingSet&& other)
        : m_working_set(exchange(other.m_working_set, nullptr))
    {
    }
    AnimationWorkingSet& operator=(AnimationWorkingSet&& other)
    {
        swap(m_working_set, other.m_working_set);
        return *this;
    }
    ~AnimationWorkingSet() { ComputedValuesFFI::rust_animation_working_set_destroy(m_working_set); }

    explicit operator bool() const { return m_working_set; }
    ComputedValuesFFI::AnimationWorkingSet* ptr() const { return m_working_set; }

private:
    ComputedValuesFFI::AnimationWorkingSet* m_working_set { nullptr };
};

// An animated overlay that a style owns.
class AnimatedProperties final : public RefCounted<AnimatedProperties> {
public:
    explicit AnimatedProperties(ComputedValuesFFI::AnimatedOverlay const* overlay)
        : m_overlay(ComputedValuesFFI::rust_animated_overlay_clone(overlay))
    {
    }
    ~AnimatedProperties() { ComputedValuesFFI::rust_animated_overlay_free(m_overlay); }

    ComputedValuesFFI::AnimatedOverlay const* overlay() const { return m_overlay; }

private:
    ComputedValuesFFI::AnimatedOverlay* m_overlay { nullptr };
};

}
