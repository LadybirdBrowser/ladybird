/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/StaticRange.h>
#include <LibWeb/DOM/AbstractRange.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#staticrange
class StaticRange final : public AbstractRange {
    WEB_RUST_INTERFACE(StaticRange, static_range)

public:
    [[nodiscard]] static GC::Ref<StaticRange> create(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset);

    bool is_valid() const;
};

template<>
inline bool AbstractRange::fast_is<StaticRange>() const { return !(core().flags & RustFFI::RANGE_IS_LIVE); }

}
