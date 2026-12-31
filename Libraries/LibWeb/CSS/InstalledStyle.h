/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS {

// The computed style an element or a pseudo-element installed: a counted reference to the record the engine installed
// for it, or to the sample of its animations over that record. Records never change, so reading the installed style
// reads the record and asks nothing of the engine, which may be in a frame in flight.
class InstalledStyle {
    AK_MAKE_NONCOPYABLE(InstalledStyle);
    AK_MAKE_NONMOVABLE(InstalledStyle);

public:
    InstalledStyle() = default;
    ~InstalledStyle()
    {
        if (m_record)
            StyleEngineFFI::style_engine_record_release(m_record);
    }

    // The record's groups, which `CSS::style_record_group` reads, or null where nothing is installed. NB: A record's
    // groups are at its head.
    ComputedValuesFFI::StyleRecordGroups const* groups() const { return reinterpret_cast<ComputedValuesFFI::StyleRecordGroups const*>(m_record); }

private:
    StyleEngineFFI::Record const* m_record { nullptr };
};

// NB: Every element and pseudo-element the host styles holds one of these.
static_assert(sizeof(InstalledStyle) == sizeof(void*));

}
