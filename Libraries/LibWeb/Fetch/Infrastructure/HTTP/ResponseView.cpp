/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibHTTP/HeaderList.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Streams/ReadableStream.h>

namespace Web::Fetch::Infrastructure {

extern "C" {

// Called by Bindings/Rust/src/fetch/infrastructure/http/response_view.rs.
bool web_fetch_response_has_content_coding(ResponseView*);
ResponseView* web_fetch_response_unsafe_response(ResponseView*);
u8 web_fetch_response_parse_referrer_policy(ResponseView*);
}

GC_DEFINE_ALLOCATOR(ResponseView);

GC::Ref<ResponseView> ResponseView::create(NonnullRefPtr<Response const> record, GC::Ptr<Body> body_view)
{
    VERIFY(record->unsafe_response()->body().has_value() == (body_view != nullptr));
    return GC::Heap::the().allocate<ResponseView>(move(record), body_view);
}

GC::Ref<ResponseView> ResponseView::create(HTML::EnvironmentSettingsObject& settings_object, NonnullRefPtr<Response const> record)
{
    auto body = record->unsafe_response()->body();
    if (!body.has_value())
        return create(record, nullptr);
    return create(record, Body::create_over_bytes(Streams::ReadableStream::create(settings_object), body->bytes().get<Core::ImmutableBytes>()));
}

GC::Ref<ResponseView> ResponseView::network_error(String message)
{
    return create(Response::network_error(move(message)), nullptr);
}

GC::Ref<ResponseView> ResponseView::aborted_network_error()
{
    return create(Response::aborted_network_error(), nullptr);
}

ResponseView::ResponseView(NonnullRefPtr<Response const> record, GC::Ptr<Body> body_view)
    : m_record(move(record))
    , m_body_view(body_view)
{
}

void ResponseView::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_body_view);
}

Optional<u64> ResponseView::body_length() const
{
    if (auto body = m_record->body(); body.has_value())
        return body->length();
    return {};
}

Optional<Core::ImmutableBytes> ResponseView::body_source() const
{
    auto body = m_record->body();
    if (!body.has_value())
        return {};
    if (auto source = body->source(); source.has_value())
        return *source;
    return {};
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#unsafe-response
GC::Ref<ResponseView> ResponseView::unsafe_response()
{
    auto unsafe_response = m_record->unsafe_response();
    if (unsafe_response == m_record)
        return *this;
    return create(unsafe_response, m_body_view);
}

// https://fetch.spec.whatwg.org/#concept-response-clone
GC::Ref<ResponseView> ResponseView::clone(HTML::EnvironmentSettingsObject& settings_object) const
{
    auto body_view = m_body_view ? m_body_view->clone(settings_object) : GC::Ptr<Body> {};
    return create(m_record->clone(), body_view);
}

// Reads the unsafe response's header list, since a filtered one may leave Content-Encoding out.
bool web_fetch_response_has_content_coding(ResponseView* response)
{
    auto codings = response->record()->unsafe_response()->header_list()->get("Content-Encoding"sv);
    if (!codings.has_value())
        return false;
    for (auto coding : codings->view().split_view(',')) {
        coding = coding.trim_whitespace();
        if (!coding.is_empty() && !coding.equals_ignoring_ascii_case("identity"sv))
            return true;
    }
    return false;
}

ResponseView* web_fetch_response_unsafe_response(ResponseView* response)
{
    return response->unsafe_response().ptr();
}

u8 web_fetch_response_parse_referrer_policy(ResponseView* response)
{
    return to_underlying(ReferrerPolicy::parse_a_referrer_policy_from_a_referrer_policy_header(response->record()));
}

}
