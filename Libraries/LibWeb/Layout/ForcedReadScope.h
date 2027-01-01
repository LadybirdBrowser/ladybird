/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>

namespace Web::Layout {

// A scope of a read of a document's render state that the host waits for, which takes a frame in flight in.
//
// The scope lends its read, a BegunRead, to the calls it makes. An entry that reaches the render state where the host
// is takes one, and only a scope hands one out, so code that reaches the render state without a begun read does not
// compile.
class WEB_API ForcedReadScope {
    AK_MAKE_NONCOPYABLE(ForcedReadScope);
    AK_MAKE_NONMOVABLE(ForcedReadScope);

public:
    explicit ForcedReadScope(DOM::Document const&);

    operator BegunRead const&() const { return m_read; }
    operator BegunRead const*() const { return &m_read; }

private:
    BegunRead const& m_read;
};

}
