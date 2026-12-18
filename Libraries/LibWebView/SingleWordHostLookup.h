/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibURL/URL.h>

namespace WebView {

class SingleWordHostLookup {
public:
    u64 start()
    {
        m_resolved_url.clear();
        m_state = State::AwaitingCommit;
        return ++m_id;
    }

    void cancel()
    {
        m_resolved_url.clear();
        m_state = State::Idle;
    }

    bool awaiting_commit() const { return m_state == State::AwaitingCommit; }
    bool committed() const { return m_state == State::Committed; }

    Optional<URL::URL> did_commit(bool commits_load)
    {
        if (!commits_load || !awaiting_commit())
            return {};
        m_state = State::Committed;
        return move(m_resolved_url);
    }

    Optional<URL::URL> did_resolve(u64 id, URL::URL url)
    {
        if (id != m_id || m_state == State::Idle)
            return {};
        if (committed())
            return url;
        m_resolved_url = move(url);
        return {};
    }

private:
    enum class State : u8 {
        Idle,
        AwaitingCommit,
        Committed,
    };
    State m_state { State::Idle };
    u64 m_id { 0 };
    Optional<URL::URL> m_resolved_url;
};

}
