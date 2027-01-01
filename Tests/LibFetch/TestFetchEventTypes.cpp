/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/MemoryStream.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>

using Request = Web::Fetch::Infrastructure::Request;
using Response = Web::Fetch::Infrastructure::Response;
namespace ServiceWorker = Web::ServiceWorker;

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
        EXPECT(MUST(decode_message<Enum>(message)) == value);
    }
    using Underlying = UnderlyingType<Enum>;
    for (Underlying value : { static_cast<Underlying>(value_count), static_cast<Underlying>(255) }) {
        auto message = encode_values(value);
        EXPECT(decode_message<Enum>(message).is_error());
    }
}

TEST_CASE(enums_refuse_undeclared_values)
{
    expect_only_declared_values_decode(Array { Response::Type::Basic, Response::Type::CORS, Response::Type::Default, Response::Type::Error, Response::Type::Opaque, Response::Type::OpaqueRedirect });
}

TEST_CASE(a_request_survives_its_description)
{
    auto request = Request::create();
    request->set_method("POST");
    request->set_url(URL::Parser::basic_parse("https://example.com/start"sv).release_value());
    request->url_list().append(URL::Parser::basic_parse("https://example.com/redirected"sv).release_value());
    request->header_list()->set({ "X-Test"sv, "1"sv });
    request->set_body(MUST(ByteBuffer::copy("body"sv.bytes())));
    request->set_destination(Request::Destination::Image);
    request->set_mode(Request::Mode::CORS);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_cache_mode(HTTP::CacheMode::NoStore);
    request->set_redirect_mode(Request::RedirectMode::Manual);
    request->set_referrer_policy(Web::ReferrerPolicy::ReferrerPolicy::Origin);
    request->set_keepalive(true);

    auto description = ServiceWorker::describe_request(request);
    EXPECT(description.client_id.is_empty());
    EXPECT(description.resulting_client_id.is_empty());
    auto message = encode_values(description);
    auto described = ServiceWorker::request_from(MUST(decode_message<ServiceWorker::FetchEventRequest>(message)));

    EXPECT_EQ(described->method(), "POST"sv);

    // The request that a fetch event is for names the URL that the request was redirected to.
    EXPECT_EQ(described->url_list().size(), 1u);
    EXPECT_EQ(described->current_url().serialize(), "https://example.com/redirected"sv);
    EXPECT_EQ(described->header_list()->get("X-Test"sv), "1"sv);
    auto const& body = described->body().get<Web::Fetch::Infrastructure::FetchBody>();
    EXPECT_EQ(body.source()->bytes(), "body"sv.bytes());
    EXPECT(described->destination() == Request::Destination::Image);
    EXPECT(described->mode() == Request::Mode::CORS);
    EXPECT(described->credentials_mode() == Request::CredentialsMode::Include);
    EXPECT(described->cache_mode() == HTTP::CacheMode::NoStore);
    EXPECT(described->redirect_mode() == Request::RedirectMode::Manual);
    EXPECT(described->referrer_policy() == Web::ReferrerPolicy::ReferrerPolicy::Origin);
    EXPECT(described->keepalive());
}

TEST_CASE(a_response_survives_its_description)
{
    auto internal_response = Response::create();
    internal_response->set_status(203);
    internal_response->set_status_message("Other");
    internal_response->header_list()->set({ "Content-Type"sv, "text/plain"sv });
    internal_response->set_url_list({ URL::Parser::basic_parse("https://example.com/response"sv).release_value() });
    internal_response->set_timing_allow_passed(true);
    internal_response->set_redirect_taint(Web::Fetch::Infrastructure::RedirectTaint::SameSite);
    auto response = Web::Fetch::Infrastructure::CORSFilteredResponse::create(internal_response);

    auto message = encode_values(ServiceWorker::describe_response(response));
    auto description = MUST(decode_message<ServiceWorker::FetchEventResponse>(message));
    EXPECT(description.type == Response::Type::CORS);

    auto described = ServiceWorker::response_of_type(description.type, ServiceWorker::internal_response_from(description));
    EXPECT(described->type() == Response::Type::CORS);
    EXPECT_EQ(described->status(), 203);
    EXPECT_EQ(described->unsafe_response()->status_message(), "Other"sv);
    EXPECT_EQ(described->unsafe_response()->header_list()->get("Content-Type"sv), "text/plain"sv);
    EXPECT_EQ(described->url()->serialize(), "https://example.com/response"sv);
    EXPECT(described->unsafe_response()->timing_allow_passed());
    EXPECT(described->unsafe_response()->redirect_taint() == Web::Fetch::Infrastructure::RedirectTaint::SameSite);
}

TEST_CASE(a_made_up_opaque_response_has_no_url_in_its_description)
{
    auto url = URL::Parser::basic_parse("https://example.com/request"sv).release_value();

    for (bool url_list_is_from_request : { false, true }) {
        auto internal_response = Response::create();
        internal_response->set_url_list({ url });
        internal_response->set_url_list_is_from_request(url_list_is_from_request);
        auto response = Web::Fetch::Infrastructure::OpaqueFilteredResponse::create(internal_response);
        EXPECT_EQ(ServiceWorker::describe_response(response).url_list.is_empty(), url_list_is_from_request);
        EXPECT_EQ(ServiceWorker::describe_response(response->clone()).url_list.is_empty(), url_list_is_from_request);
    }
}
