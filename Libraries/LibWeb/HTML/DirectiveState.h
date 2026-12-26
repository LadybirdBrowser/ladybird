/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web::HTML {

// NB: Rust allocates and counts references to a directive state, see Rust/src/html/directive_state.rs.
class WEB_API DirectiveState final {
    AK_MAKE_NONCOPYABLE(DirectiveState);
    AK_MAKE_NONMOVABLE(DirectiveState);

public:
    static NonnullRefPtr<DirectiveState> create(Optional<CrossProcessId>, Optional<String> value = {});

    DirectiveState() = delete;
    ~DirectiveState() = delete;

    void ref() const;
    void unref() const;

    Optional<String> value() const;
    void set_value(Optional<String> const&);

    Optional<CrossProcessId> const& optional_cross_process_id() const { return m_state.cross_process_id; }
    CrossProcessId cross_process_id() const { return m_state.cross_process_id.value(); }
    void set_cross_process_id(CrossProcessId cross_process_id)
    {
        VERIFY(!m_state.cross_process_id.has_value());
        m_state.cross_process_id = cross_process_id;
    }

private:
    DOM::RustFFI::DirectiveState m_state;
};

}
