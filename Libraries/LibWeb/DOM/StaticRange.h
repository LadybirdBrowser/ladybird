/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/AbstractRange.h>

namespace Web::DOM {

// NB: The Rust bindings run its constructor steps, see Bindings/Rust/src/dom/static_range.rs.
class StaticRange final : public AbstractRange {
    WEB_WRAPPABLE(StaticRange, AbstractRange);
    GC_DECLARE_ALLOCATOR(StaticRange);

public:
    StaticRange(Node& start_container, u32 start_offset, Node& end_container, u32 end_offset);
    virtual ~StaticRange() override;

    bool is_valid() const;
};

}
