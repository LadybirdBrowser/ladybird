/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Format.h>
#include <AK/HashFunctions.h>
#include <AK/NumericLimits.h>
#include <AK/Traits.h>
#include <AK/Types.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

class CrossProcessId {
public:
    // The Hub allocates the IDs of the objects it creates from its own namespace, and gives each renderer process a
    // namespace of its own, from the first renderer namespace on.
    static constexpr u64 hub_namespace_id = 1;
    static constexpr u64 first_renderer_namespace_id = 2;
    // A page that never talks to the Hub allocates IDs from this namespace.
    static constexpr u64 in_process_namespace_id = NumericLimits<u64>::max();

    u64 namespace_id { 0 };
    u64 local_id { 0 };

    bool operator==(CrossProcessId const&) const = default;
};

class CrossProcessIdAllocator {
public:
    u64 namespace_id { 0 };
    u64 next_local_id { 1 };

    CrossProcessId allocate()
    {
        VERIFY(namespace_id > 0);
        VERIFY(next_local_id > 0);
        return CrossProcessId {
            .namespace_id = namespace_id,
            .local_id = next_local_id++,
        };
    }
};

}

template<>
struct AK::Traits<Web::HTML::CrossProcessId> : public DefaultTraits<Web::HTML::CrossProcessId> {
    static unsigned hash(Web::HTML::CrossProcessId const& id)
    {
        return pair_int_hash(Traits<u64>::hash(id.namespace_id), Traits<u64>::hash(id.local_id));
    }
};

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::CrossProcessId const&);
template<>
WEBCOMMON_API ErrorOr<Web::HTML::CrossProcessId> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::CrossProcessIdAllocator const&);
template<>
WEBCOMMON_API ErrorOr<Web::HTML::CrossProcessIdAllocator> decode(Decoder&);

}

template<>
struct AK::Formatter<Web::HTML::CrossProcessId> : Formatter<FormatString> {
    ErrorOr<void> format(FormatBuilder& builder, Web::HTML::CrossProcessId const& id)
    {
        return Formatter<FormatString>::format(builder, "{}:{}"sv, id.namespace_id, id.local_id);
    }
};

GC_UNTRACED_CAPTURE(Web::HTML::CrossProcessId);
