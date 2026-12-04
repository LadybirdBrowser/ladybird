/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/MemoryStream.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Bindings = Web::Bindings;

template<typename... Values>
static IPC::MessageBuffer encode_values(Values const&... values)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    auto encode = [&](auto const& value) { MUST(encoder.encode(value)); };
    (encode(values), ...);
    return message;
}

template<typename T>
static ErrorOr<T> decode_message(IPC::MessageBuffer& message)
{
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { message.data().span() };
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

template<typename Enum, size_t value_count>
static void expect_only_declared_values_decode(Array<Enum, value_count> const& values)
{
    for (auto value : values) {
        auto message = encode_values(value);
        EXPECT_EQ(MUST(decode_message<Enum>(message)), value);
    }
    for (u8 value : { static_cast<u8>(value_count), static_cast<u8>(255) }) {
        auto message = encode_values(value);
        EXPECT(decode_message<Enum>(message).is_error());
    }
}

TEST_CASE(enums_refuse_undeclared_values)
{
    expect_only_declared_values_decode(Array { Bindings::ServiceWorkerState::Parsed, Bindings::ServiceWorkerState::Installing, Bindings::ServiceWorkerState::Installed, Bindings::ServiceWorkerState::Activating, Bindings::ServiceWorkerState::Activated, Bindings::ServiceWorkerState::Redundant });
}
