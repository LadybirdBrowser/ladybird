/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <LibWebCommon/HTML/WorkerTypes.h>

using Web::HTML::WorkerType;

template<typename T>
static ByteBuffer encode_value(T const& value)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    MUST(encoder.encode(value));
    VERIFY(message.attachments().is_empty());
    return MUST(ByteBuffer::copy(message.data().span()));
}

template<typename T>
static ErrorOr<T> decode_bytes(ByteBuffer const& bytes)
{
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { bytes.bytes() };
    IPC::Decoder decoder { stream, attachments };
    auto value = TRY(decoder.decode<T>());
    if (!stream.is_eof())
        return Error::from_string_literal("The message holds more than the value");
    return value;
}

// A worker type goes as the u8 position of its value in its declaration.
TEST_CASE(worker_type_refuses_undeclared_values)
{
    EXPECT_EQ(TRY_OR_FAIL(decode_bytes<WorkerType>(encode_value<u8>(0))), WorkerType::Classic);
    EXPECT_EQ(TRY_OR_FAIL(decode_bytes<WorkerType>(encode_value<u8>(1))), WorkerType::Module);
    for (auto type : { WorkerType::Classic, WorkerType::Module })
        EXPECT_EQ(TRY_OR_FAIL(decode_bytes<WorkerType>(encode_value(type))), type);
    for (u8 position : { 2, 255 })
        EXPECT(decode_bytes<WorkerType>(encode_value(position)).is_error());
}

// The worker type of the worker agent start request that the bytes hold.
static ErrorOr<WorkerType> decode_worker_type_of_start_request(ByteBuffer const& bytes)
{
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { bytes.bytes() };
    IPC::Decoder decoder { stream, attachments };
    auto request = TRY(decoder.decode<Web::HTML::WorkerAgentStartRequest>());
    if (!stream.is_eof())
        return Error::from_string_literal("The message holds more than the request");
    return request.type;
}

TEST_CASE(a_worker_agent_start_request_refuses_an_undeclared_worker_type)
{
    auto url = URL::Parser::basic_parse("https://example.com/worker.js"sv).release_value();
    auto origin = url.origin();
    Web::HTML::WorkerAgentStartRequest request {
        .url = url,
        .agent_type = Web::HTML::AgentType::DedicatedWorker,
        .type = WorkerType::Module,
        .credentials = Web::HTML::RequestCredentials::SameOrigin,
        .name = {},
        .extended_lifetime = false,
        .outside_port = Web::HTML::TransferDataEncoder {},
        .outside_settings = {
            .id = Web::HTML::EnvironmentId::generate(),
            .environment = { .creation_url = url, .top_level_creation_url = url, .top_level_origin = origin },
            .api_base_url = url,
            .origin = origin,
            .has_cross_site_ancestor = false,
            .is_part_of_the_browser = false,
            .policy_container = {},
            .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
            .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts,
            .agent_cluster_id = {},
            .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
            .time_origin = 0,
            .global = Web::HTML::SerializedWindow {
                .associated_document = { .url = url, .site_for_cookies = origin, .relevant_settings_object_is_secure_context = true, .relevant_settings_object_policy_container = {} },
                .navigable_is_top_level = true,
            },
        },
        .caller_is_secure_context = true,
        .maximum_frames_per_second = 60,
        .owner_token = 1,
    };
    auto bytes = encode_value(request);
    EXPECT_EQ(TRY_OR_FAIL(decode_worker_type_of_start_request(bytes)), WorkerType::Module);

    // The worker type follows the URL and the agent type.
    auto type_offset = encode_value(request.url).size() + encode_value(request.agent_type).size();
    VERIFY(type_offset < bytes.size());
    EXPECT_EQ(bytes[type_offset], 1);
    bytes[type_offset] = 2;
    EXPECT(decode_worker_type_of_start_request(bytes).is_error());
}
