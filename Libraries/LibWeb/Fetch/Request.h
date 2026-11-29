/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Utf16String.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Ptr.h>
#include <LibJS/Forward.h>
#include <LibWeb/Bindings/Request.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Fetch/Body.h>
#include <LibWeb/Fetch/BodyInit.h>
#include <LibWeb/Fetch/Headers.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::Fetch {

// https://fetch.spec.whatwg.org/#requestinfo
using RequestInfo = Variant<GC::Ref<Request>, Utf16String>;

// https://fetch.spec.whatwg.org/#request
class Request final
    : public Bindings::GCAllocatedWrappable
    , public BodyMixin {
    WEB_WRAPPABLE(Request, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(Request);

public:
    [[nodiscard]] static GC::Ref<Request> create(NonnullRefPtr<Infrastructure::Request>);
    [[nodiscard]] static GC::Ref<Request> create(NonnullRefPtr<Infrastructure::Request>, Headers::Guard, GC::Ref<DOM::AbortSignal>);
    static WebIDL::ExceptionOr<GC::Ref<Request>> create_for_constructor(JS::Object&, RequestInfo const& input, Bindings::RequestInit const& init = {});
    static WebIDL::ExceptionOr<GC::Ref<Request>> create_with_settings(HTML::EnvironmentSettingsObject&, RequestInfo const& input, Bindings::RequestInit const& init = {});

    virtual ~Request() override;

    // ^BodyMixin
    virtual GC::Cell const& this_impl() const override { return *this; }
    virtual Optional<MimeSniff::MimeType> mime_type_impl() const override;
    virtual GC::Ptr<Infrastructure::Body> body_impl() override;
    virtual GC::Ptr<Infrastructure::Body const> body_impl() const override;
    using BodyMixin::array_buffer;
    using BodyMixin::blob;
    using BodyMixin::bytes;
    using BodyMixin::form_data;
    using BodyMixin::json;
    using BodyMixin::text;

    [[nodiscard]] NonnullRefPtr<Infrastructure::Request> request() const { return m_request; }

    // JS API functions
    [[nodiscard]] String method() const;
    [[nodiscard]] Utf16String url() const;
    [[nodiscard]] GC::Ref<Headers> headers() const;
    [[nodiscard]] Bindings::RequestDestination destination() const;
    [[nodiscard]] Utf16String referrer() const;
    [[nodiscard]] Bindings::ReferrerPolicy referrer_policy() const;
    [[nodiscard]] Bindings::RequestMode mode() const;
    [[nodiscard]] Bindings::RequestCredentials credentials() const;
    [[nodiscard]] Bindings::RequestCache cache() const;
    [[nodiscard]] Bindings::RequestRedirect redirect() const;
    [[nodiscard]] Utf16String integrity() const;
    [[nodiscard]] bool keepalive() const;
    [[nodiscard]] bool is_reload_navigation() const;
    [[nodiscard]] bool is_history_navigation() const;
    [[nodiscard]] GC::Ref<DOM::AbortSignal> signal() const;
    [[nodiscard]] Bindings::RequestDuplex duplex() const;
    [[nodiscard]] WebIDL::ExceptionOr<GC::Ref<Request>> clone(JS::Realm&) const;

private:
    explicit Request(NonnullRefPtr<Infrastructure::Request>);

    virtual void visit_edges(GC::Cell::Visitor&) override;

    // https://fetch.spec.whatwg.org/#concept-request-request
    // A Request object has an associated request (a request).
    NonnullRefPtr<Infrastructure::Request> m_request;

    // The body this object was created with, with its stream.
    GC::Ptr<Infrastructure::Body> m_body;

    // https://fetch.spec.whatwg.org/#request-headers
    // A Request object also has an associated headers (null or a Headers object), initially null.
    GC::Ptr<Headers> m_headers;

    // https://fetch.spec.whatwg.org/#request-signal
    // A Request object has an associated signal (null or an AbortSignal object), initially null.
    GC::Ptr<DOM::AbortSignal> m_signal;
};

}
