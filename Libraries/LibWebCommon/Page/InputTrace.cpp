/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/Page/InputTrace.h>

namespace Web {

// A test that never takes its trace must not grow it without bound.
static constexpr size_t maximum_input_trace_record_count = 10'000;

void InputTraceRecorder::record(InputTraceRecord record)
{
    if (!m_records.has_value() || m_records->size() >= maximum_input_trace_record_count)
        return;
    m_records->append(move(record));
}

Vector<InputTraceRecord> InputTraceRecorder::take()
{
    if (!m_records.has_value())
        return {};
    return m_records.release_value();
}

}
