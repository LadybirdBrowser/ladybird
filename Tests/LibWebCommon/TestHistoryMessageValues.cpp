/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/ContentSecurityPolicy/SerializedPolicy.h>
#include <LibWebCommon/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/EmbedderPolicy.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

template<typename T>
static ErrorOr<T> decode_from(u64 value)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    MUST(encoder.encode(static_cast<UnderlyingType<T>>(value)));
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { message.data().span() };
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

template<typename T>
static void expect_only_values_up_to(T last)
{
    auto last_value = to_underlying(last);
    for (UnderlyingType<T> value = 0; value <= last_value; ++value)
        EXPECT_EQ(MUST(decode_from<T>(value)), static_cast<T>(value));
    EXPECT(decode_from<T>(last_value + 1).is_error());
    EXPECT(decode_from<T>(NumericLimits<UnderlyingType<T>>::max()).is_error());
}

TEST_CASE(a_value_the_declaration_does_not_list_is_refused)
{
    expect_only_values_up_to(Web::HTML::HistoryHandlingBehavior::Replace);
    expect_only_values_up_to(Web::HTML::ChangingNavigableHistoryStepJobDisposition::Skipped);
    expect_only_values_up_to(Web::HTML::CheckIfUnloadingIsCanceledResult::Continue);
    expect_only_values_up_to(Web::HTML::ScrollRestorationMode::Manual);
    expect_only_values_up_to(Web::ReferrerPolicy::ReferrerPolicy::UnsafeURL);
    expect_only_values_up_to(Web::HTML::EmbedderPolicyValue::Credentialless);
    expect_only_values_up_to(Web::ContentSecurityPolicy::PolicySource::Meta);
    expect_only_values_up_to(Web::Bindings::SecurityPolicyViolationEventDisposition::Report);
}
