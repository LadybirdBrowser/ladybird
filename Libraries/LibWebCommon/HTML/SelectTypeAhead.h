/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>

namespace Web::HTML {

class SelectTypeAhead {
public:
    Optional<size_t> find(Utf16String const& text, size_t count, Optional<size_t> current, auto label_at)
    {
        if (!count || text.is_empty())
            return {};

        auto now = MonotonicTime::now();
        auto key = text.to_casefold();
        bool new_search = !is_searching(now);
        bool cycle = new_search || m_prefix == key;
        m_last_key = now;
        m_prefix = cycle ? key : Utf16String::formatted("{}{}", m_prefix, key);

        // A fresh search or repeated letter starts at the next option. Extending a prefix can match the current one.
        auto start = current.has_value() ? (*current + (cycle ? 1 : 0)) % count : 0;
        for (size_t offset = 0; offset < count; ++offset) {
            auto index = (start + offset) % count;
            auto label = label_at(index).to_casefold();
            if (label.utf16_view().trim_ascii_whitespace(TrimMode::Left).starts_with(m_prefix))
                return index;
        }
        return {};
    }

    // Whether a key typed now extends the search rather than starting a new one.
    bool is_searching(MonotonicTime now = MonotonicTime::now()) const
    {
        return m_last_key.has_value() && now - *m_last_key < AK::Duration::from_seconds(1);
    }

private:
    Optional<MonotonicTime> m_last_key;
    Utf16String m_prefix;
};

}
