/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/RustIntegration.h>
#include <LibWeb/HTML/DocumentState.h>

template<>
inline constexpr bool AllocatedWithCustomAllocator<Web::HTML::DocumentState> = true;

namespace Web::HTML {

static_assert(sizeof(DocumentState) == 104);
static_assert(to_underlying(HTTP::Cookie::SameSiteStatus::SameSite) == 1);
static_assert(to_underlying(UserAgentInitiated::Yes) == 1);

NonnullRefPtr<DocumentState> DocumentState::create(CrossProcessId cross_process_id)
{
    return adopt_ref(*reinterpret_cast<DocumentState*>(const_cast<DOM::RustFFI::DocumentState*>(DOM::RustFFI::rust_html_document_state_create(&cross_process_id))));
}

void DocumentState::ref() const
{
    DOM::RustFFI::rust_html_document_state_ref(&m_state);
}

void DocumentState::unref() const
{
    DOM::RustFFI::rust_html_document_state_unref(&m_state);
}

Variant<SerializedPolicyContainer, DocumentState::Client> DocumentState::history_policy_container() const
{
    if (!m_state.history_policy_container)
        return Client::Tag;
    return *m_state.history_policy_container;
}

void DocumentState::set_history_policy_container(Variant<SerializedPolicyContainer, Client> history_policy_container)
{
    if (auto* policy_container = history_policy_container.get_pointer<SerializedPolicyContainer>()) {
        m_state.history_policy_container = make<SerializedPolicyContainer>(move(*policy_container));
    } else {
        m_state.history_policy_container = nullptr;
    }
}

Fetch::Infrastructure::Request::ReferrerType DocumentState::request_referrer() const
{
    URL::URL url;
    switch (DOM::RustFFI::rust_html_document_state_request_referrer(&m_state, &url, URL::URL::set_from_rust_callback)) {
    case DOM::RustFFI::RequestReferrerKind::NoReferrer:
        return Fetch::Infrastructure::Request::Referrer::NoReferrer;
    case DOM::RustFFI::RequestReferrerKind::Client:
        return Fetch::Infrastructure::Request::Referrer::Client;
    case DOM::RustFFI::RequestReferrerKind::Url:
        return url;
    }
    VERIFY_NOT_REACHED();
}

void DocumentState::set_request_referrer(Fetch::Infrastructure::Request::ReferrerType const& request_referrer)
{
    request_referrer.visit(
        [&](Fetch::Infrastructure::Request::Referrer referrer) {
            auto kind = referrer == Fetch::Infrastructure::Request::Referrer::NoReferrer
                ? DOM::RustFFI::RequestReferrerKind::NoReferrer
                : DOM::RustFFI::RequestReferrerKind::Client;
            DOM::RustFFI::rust_html_document_state_set_request_referrer(&m_state, kind, nullptr);
        },
        [&](URL::URL const& url) {
            auto rust_url = url.to_rust();
            DOM::RustFFI::rust_html_document_state_set_request_referrer(&m_state, DOM::RustFFI::RequestReferrerKind::Url, &rust_url);
        });
}

static void set_origin_from_ffi(void* origin, URL::FFI::FfiOrigin const* ffi_origin)
{
    *static_cast<Optional<URL::Origin>*>(origin) = URL::RustIntegration::origin_from_ffi(*ffi_origin);
}

Optional<URL::Origin> DocumentState::initiator_origin() const
{
    Optional<URL::Origin> initiator_origin;
    DOM::RustFFI::rust_html_document_state_initiator_origin(&m_state, &initiator_origin, set_origin_from_ffi);
    return initiator_origin;
}

void DocumentState::set_initiator_origin(Optional<URL::Origin> const& initiator_origin)
{
    if (!initiator_origin.has_value()) {
        DOM::RustFFI::rust_html_document_state_set_initiator_origin(&m_state, nullptr);
        return;
    }
    URL::RustIntegration::lend_origin_to_ffi(*initiator_origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        DOM::RustFFI::rust_html_document_state_set_initiator_origin(&m_state, &ffi_origin);
    });
}

Optional<URL::Origin> DocumentState::origin() const
{
    Optional<URL::Origin> origin;
    DOM::RustFFI::rust_html_document_state_origin(&m_state, &origin, set_origin_from_ffi);
    return origin;
}

void DocumentState::set_origin(Optional<URL::Origin> const& origin)
{
    if (!origin.has_value()) {
        DOM::RustFFI::rust_html_document_state_set_origin(&m_state, nullptr);
        return;
    }
    URL::RustIntegration::lend_origin_to_ffi(*origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        DOM::RustFFI::rust_html_document_state_set_origin(&m_state, &ffi_origin);
    });
}

Optional<URL::URL> DocumentState::about_base_url() const
{
    URL::URL url;
    if (!DOM::RustFFI::rust_html_document_state_about_base_url(&m_state, &url, URL::URL::set_from_rust_callback))
        return {};
    return url;
}

void DocumentState::set_about_base_url(Optional<URL::URL> const& about_base_url)
{
    auto rust_url = about_base_url.map([](URL::URL const& url) { return url.to_rust(); });
    DOM::RustFFI::rust_html_document_state_set_about_base_url(&m_state, rust_url.has_value() ? &rust_url.value() : nullptr);
}

DocumentResource DocumentState::resource() const
{
    if (!m_state.resource)
        return Empty {};
    return m_state.resource->resource;
}

void DocumentState::set_resource(DocumentResource resource)
{
    if (resource.has<Empty>()) {
        m_state.resource = nullptr;
    } else {
        m_state.resource = make<BoxedDocumentResource>(move(resource));
    }
}

}

namespace Web {

void* DOM::RustFFI::web_html_serialized_policy_container_clone(void* policy_container)
{
    return make<HTML::SerializedPolicyContainer>(*static_cast<HTML::SerializedPolicyContainer*>(policy_container)).leak_ptr();
}

void DOM::RustFFI::web_html_serialized_policy_container_delete(void* policy_container)
{
    // NB: The field was an OwnPtr of the policy container.
    (void)adopt_own(*static_cast<HTML::SerializedPolicyContainer*>(policy_container));
}

void DOM::RustFFI::web_html_document_resource_delete(void* resource)
{
    // NB: The field was an OwnPtr of the resource.
    (void)adopt_own(*static_cast<HTML::BoxedDocumentResource*>(resource));
}

}
