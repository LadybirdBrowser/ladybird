/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/MemoryStream.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>

template<typename T>
static IPC::MessageBuffer encode_value(T const& value)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    MUST(encoder.encode(value));
    return message;
}

template<typename T>
static ErrorOr<T> decode_message(IPC::MessageBuffer& message)
{
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { message.data().span() };
    IPC::Decoder decoder { stream, attachments };
    auto value = TRY(decoder.decode<T>());
    if (!stream.is_eof())
        return Error::from_string_literal("The message holds more than the value");
    return value;
}

// A cache mode goes as the u8 position of its value in its declaration.
TEST_CASE(cache_mode_refuses_undeclared_values)
{
    auto cache_modes = Array {
        HTTP::CacheMode::Default,
        HTTP::CacheMode::NoStore,
        HTTP::CacheMode::Reload,
        HTTP::CacheMode::NoCache,
        HTTP::CacheMode::ForceCache,
        HTTP::CacheMode::OnlyIfCached,
    };
    for (size_t index = 0; index < cache_modes.size(); ++index) {
        auto position = encode_value(static_cast<u8>(index));
        EXPECT_EQ(TRY_OR_FAIL(decode_message<HTTP::CacheMode>(position)), cache_modes[index]);

        auto value = encode_value(cache_modes[index]);
        EXPECT_EQ(TRY_OR_FAIL(decode_message<HTTP::CacheMode>(value)), cache_modes[index]);
    }
    for (u8 position : { static_cast<u8>(cache_modes.size()), static_cast<u8>(255) }) {
        auto message = encode_value(position);
        EXPECT(decode_message<HTTP::CacheMode>(message).is_error());
    }
}
