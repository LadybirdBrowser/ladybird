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

class AnimatedProperties final : public RefCounted<AnimatedProperties> {
public:
    explicit AnimatedProperties(ComputedValuesFFI::AnimatedOverlay const*);
    ~AnimatedProperties();

    // The Rust overlay is the authoritative store. C++ wrappers are minted lazily and cached
    // only for native readers that ask for property().
    ComputedValuesFFI::AnimatedOverlay const* overlay() const { return m_overlay; }

    StyleValue const& property(PropertyID) const;

private:
    ComputedValuesFFI::FfiAnimatedOverlayEntry const* entry(PropertyID) const;

    ComputedValuesFFI::AnimatedOverlay* m_overlay { nullptr };
    mutable HashMap<PropertyID, NonnullRefPtr<StyleValue const>> m_wrapper_cache;
};

// Mints a C++ StyleValue wrapper for a record or table slot's value data, stamping it with the
// style sheet the winning declaration came from when the caller resolved one from the sheet
// sidecar. Counts toward the process-wide longhand wrapper mint statistic.
NonnullRefPtr<StyleValue const> wrap_computed_longhand_slot(void const* value_data);

// https://drafts.csswg.org/css-inline-3/#valdef-line-height-normal
[[nodiscard]] CSSPixels normal_line_height(Gfx::FFI::FfiFontPixelMetrics const&);

// How many C++ longhand wrappers have been minted process-wide, counting the on-demand mints
// property() performs and the specified-value wrappers the drive's side effects still need.
// Exposed through internals for the laziness measurements.

}
