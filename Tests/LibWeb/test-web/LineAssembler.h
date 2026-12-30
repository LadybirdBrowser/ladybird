/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/StringView.h>

namespace TestWeb {

// Puts the lines of one output stream together again, whose parts arrive as the pipe happens to be read.
class LineAssembler {
public:
    void add(StringView part, Function<void(StringView)> const& write_lines)
    {
        auto last_newline = part.find_last('\n');
        auto finished_length = last_newline.has_value() ? *last_newline + 1 : 0;
        if (finished_length > 0) {
            m_unfinished_line.append(part.substring_view(0, finished_length).bytes());
            write_unfinished_line(write_lines);
        }
        m_unfinished_line.append(part.substring_view(finished_length).bytes());
        if (m_unfinished_line.size() >= max_unfinished_line_size)
            write_unfinished_line(write_lines);
    }

    void finish(Function<void(StringView)> const& write_lines)
    {
        if (m_unfinished_line.is_empty())
            return;
        m_unfinished_line.append('\n');
        write_unfinished_line(write_lines);
    }

private:
    static constexpr size_t max_unfinished_line_size = 8 * MiB;

    void write_unfinished_line(Function<void(StringView)> const& write_lines)
    {
        write_lines(StringView { m_unfinished_line });
        m_unfinished_line.clear();
    }

    ByteBuffer m_unfinished_line;
};

}
