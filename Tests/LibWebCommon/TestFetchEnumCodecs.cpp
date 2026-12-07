/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/MemoryStream.h>
#include <AK/NumericLimits.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestDestination.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestReferrer.h>
#include <LibWebCommon/Fetch/Infrastructure/RedirectTaint.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Infrastructure = Web::Fetch::Infrastructure;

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

// Each enum here goes as the i32 position of its value in its declaration.
template<typename Enum, size_t value_count>
static void expect_only_declared_values_decode(Array<Enum, value_count> const& values)
{
    for (size_t index = 0; index < value_count; ++index) {
        auto position = encode_value(static_cast<i32>(index));
        EXPECT_EQ(TRY_OR_FAIL(decode_message<Enum>(position)), values[index]);

        auto value = encode_value(values[index]);
        EXPECT_EQ(TRY_OR_FAIL(decode_message<Enum>(value)), values[index]);
    }
    for (i32 position : { static_cast<i32>(value_count), -1, NumericLimits<i32>::max() }) {
        auto message = encode_value(position);
        EXPECT(decode_message<Enum>(message).is_error());
    }
}

TEST_CASE(referrer_policy_refuses_undeclared_values)
{
    using Web::ReferrerPolicy::ReferrerPolicy;
    expect_only_declared_values_decode(Array {
        ReferrerPolicy::EmptyString,
        ReferrerPolicy::NoReferrer,
        ReferrerPolicy::NoReferrerWhenDowngrade,
        ReferrerPolicy::SameOrigin,
        ReferrerPolicy::Origin,
        ReferrerPolicy::StrictOrigin,
        ReferrerPolicy::OriginWhenCrossOrigin,
        ReferrerPolicy::StrictOriginWhenCrossOrigin,
        ReferrerPolicy::UnsafeURL,
    });
}

TEST_CASE(request_destination_refuses_undeclared_values)
{
    using Infrastructure::RequestDestination;
    expect_only_declared_values_decode(Array {
        RequestDestination::Audio,
        RequestDestination::AudioWorklet,
        RequestDestination::Document,
        RequestDestination::Embed,
        RequestDestination::Font,
        RequestDestination::Frame,
        RequestDestination::IFrame,
        RequestDestination::Image,
        RequestDestination::JSON,
        RequestDestination::Manifest,
        RequestDestination::Object,
        RequestDestination::PaintWorklet,
        RequestDestination::Report,
        RequestDestination::Script,
        RequestDestination::ServiceWorker,
        RequestDestination::SharedWorker,
        RequestDestination::Style,
        RequestDestination::Text,
        RequestDestination::Track,
        RequestDestination::Video,
        RequestDestination::WebIdentity,
        RequestDestination::Worker,
        RequestDestination::XSLT,
    });
}

TEST_CASE(request_referrer_refuses_undeclared_values)
{
    using Infrastructure::RequestReferrer;
    expect_only_declared_values_decode(Array { RequestReferrer::NoReferrer, RequestReferrer::Client });
}

TEST_CASE(redirect_taint_refuses_undeclared_values)
{
    using Infrastructure::RedirectTaint;
    expect_only_declared_values_decode(Array { RedirectTaint::SameOrigin, RedirectTaint::SameSite, RedirectTaint::CrossSite });
}
