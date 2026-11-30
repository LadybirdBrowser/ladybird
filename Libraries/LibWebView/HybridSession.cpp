/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/WebSocket.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/HybridSession.h>
#include <LibWebView/SecurityKeyFFI.h>

namespace WebView {

bool HybridSession::is_supported()
{
    return BluetoothAdvertScanner::is_supported();
}

RefPtr<HybridSession> HybridSession::make_credential(SecurityKeyMakeCredentialRequest const& request, OnAttestation on_attestation)
{
    if (!is_supported())
        return {};
    FfiRequest ffi_request { request };
    auto session = create(FFI::webview_hybrid_ceremony_for_new_credential(&ffi_request.request));
    if (session)
        session->m_on_attestation = move(on_attestation);
    return session;
}

RefPtr<HybridSession> HybridSession::get_assertion(SecurityKeyGetAssertionRequest const& request, OnAssertions on_assertions)
{
    if (!is_supported())
        return {};
    FfiRequest ffi_request { request };
    auto session = create(FFI::webview_hybrid_ceremony_for_assertion(&ffi_request.request));
    if (session)
        session->m_on_assertions = move(on_assertions);
    return session;
}

RefPtr<HybridSession> HybridSession::create(FFI::HybridCeremony* ceremony)
{
    if (!ceremony)
        return {};
    auto session = adopt_ref(*new HybridSession(ceremony));

    auto has_qr_code = FFI::webview_hybrid_ceremony_qr_code(
        ceremony, static_cast<u64>(max<i64>(UnixDateTime::now().seconds_since_epoch(), 0)), session.ptr(),
        [](void* context, FFI::FfiBytes modules, size_t) {
            static_cast<HybridSession*>(context)->m_qr_code = byte_buffer(modules);
        });
    if (!has_qr_code)
        return {};

    session->m_scanner = BluetoothAdvertScanner::create();
    if (!session->m_scanner)
        return {};
    // NB: The scanner belongs to the session, so none of its callbacks outlives the session.
    session->m_scanner->start(
        { FFI::SERVICE_DATA_UUID, FFI::LEGACY_SERVICE_DATA_UUID },
        [session = session.ptr()](ReadonlyBytes service_data) { session->did_receive_advert(service_data); },
        [session = session.ptr()](BluetoothAdvertScanner::Availability availability) {
            // NB: After a phone answered, the adapter has no part in the ceremony.
            if (session->m_tunnel || session->m_is_done)
                return;
            switch (availability) {
            case BluetoothAdvertScanner::Availability::Available:
                session->set_state(PhonePromptState::ShowsQRCode);
                break;
            case BluetoothAdvertScanner::Availability::PoweredOff:
                session->set_state(PhonePromptState::BluetoothIsOff);
                break;
            case BluetoothAdvertScanner::Availability::NotAllowed:
                session->set_state(PhonePromptState::BluetoothIsNotAllowed);
                break;
            case BluetoothAdvertScanner::Availability::NotSupported:
                session->set_state(PhonePromptState::NoBluetooth);
                break;
            }
        });
    return session;
}

HybridSession::HybridSession(FFI::HybridCeremony* ceremony)
    : m_ceremony(ceremony)
{
}

HybridSession::~HybridSession()
{
    cancel();
    FFI::webview_hybrid_ceremony_free(m_ceremony);
}

void HybridSession::set_state(PhonePromptState state)
{
    if (on_state_change)
        on_state_change(state);
}

// How the ceremony in Rust sends a message and gives what the phone made, during a call into it.
FFI::FfiHybridCallbacks HybridSession::callbacks()
{
    return {
        .context = this,
        .send = [](void* context, FFI::FfiBytes message) {
            if (auto& tunnel = static_cast<HybridSession*>(context)->m_tunnel)
                tunnel->send({ message.data, message.length }, false); },
        .on_attestation = [](void* context, FFI::FfiAttestation const* attestation) { static_cast<HybridSession*>(context)->m_attestation = security_key_attestation(*attestation); },
        .on_assertion = [](void* context, FFI::FfiAssertion const* assertion) { static_cast<HybridSession*>(context)->m_assertions.append(security_key_assertion(*assertion)); },
    };
}

void HybridSession::did_receive_advert(ReadonlyBytes service_data)
{
    if (m_is_done || m_tunnel)
        return;
    // NB: Every device near the machine can send an advert. Only the one of a phone that scanned the QR code gives a
    //     tunnel to open.
    struct Tunnel {
        Optional<String> url;
        ByteString subprotocol;
    };
    Tunnel tunnel;
    auto is_from_phone = FFI::webview_hybrid_ceremony_read_advert(
        m_ceremony, ffi_bytes(service_data), &tunnel,
        [](void* context, FFI::FfiBytes url, FFI::FfiBytes subprotocol) {
            auto& tunnel = *static_cast<Tunnel*>(context);
            if (auto string = String::from_utf8({ url.data, url.length }); !string.is_error())
                tunnel.url = string.release_value();
            tunnel.subprotocol = ByteString { ReadonlyBytes { subprotocol.data, subprotocol.length } };
        });
    if (!is_from_phone)
        return;

    NonnullRefPtr protector { *this };
    m_scanner->stop();
    if (!tunnel.url.has_value()) {
        fail();
        return;
    }
    set_state(PhonePromptState::Connecting);
    open_tunnel(*tunnel.url, tunnel.subprotocol);
}

void HybridSession::open_tunnel(StringView url_string, ByteString const& subprotocol)
{
    auto url = URL::Parser::basic_parse(url_string);
    auto client = Application::the().request_server_client();
    if (!url.has_value() || client.is_error()) {
        fail();
        return;
    }

    // NB: The tunnel service gets nothing that tells it who the user is: no cookies, and no origin of a page.
    m_tunnel = client.value()->websocket_connect(*url, {}, url->origin().serialize().to_byte_string(), { subprotocol }, {}, HTTP::HeaderList::create(), 0, {}, HTTP::Cookie::IncludeCredentials::No);
    if (!m_tunnel) {
        fail();
        return;
    }

    m_tunnel->on_open = [this] {
        if (m_is_done)
            return;
        NonnullRefPtr protector { *this };
        auto callbacks = this->callbacks();
        auto step = FFI::webview_hybrid_ceremony_tunnel_opened(m_ceremony, &callbacks);
        do_step(step);
        if (!m_is_done)
            set_state(PhonePromptState::WaitingForUser);
    };
    m_tunnel->on_message = [this](Requests::WebSocket::Message message) {
        // NB: Every message of the protocol is a binary one.
        if (m_is_done)
            return;
        NonnullRefPtr protector { *this };
        if (message.is_text) {
            fail();
            return;
        }
        auto callbacks = this->callbacks();
        auto step = FFI::webview_hybrid_ceremony_receive(m_ceremony, ffi_bytes(message.data), &callbacks);
        do_step(step);
    };
    m_tunnel->on_error = [this](Requests::WebSocket::Error) {
        NonnullRefPtr protector { *this };
        fail();
    };
    m_tunnel->on_close = [this](u16, ByteString, bool) {
        NonnullRefPtr protector { *this };
        fail();
    };
}

void HybridSession::do_step(FFI::FfiHybridStep const& step)
{
    switch (step.kind) {
    case FFI::FfiHybridStepKind::Wait:
        return;
    case FFI::FfiHybridStepKind::Succeeded:
        finish([this] {
            if (m_on_attestation && m_attestation.has_value())
                m_on_attestation(m_attestation.release_value());
            else if (m_on_assertions)
                m_on_assertions(move(m_assertions));
        });
        return;
    case FFI::FfiHybridStepKind::Failed:
        finish([this, error = security_key_error(step.error)] {
            if (m_on_attestation)
                m_on_attestation(error);
            else if (m_on_assertions)
                m_on_assertions(error);
        });
        return;
    }
    VERIFY_NOT_REACHED();
}

void HybridSession::fail()
{
    finish([this] {
        if (m_on_attestation)
            m_on_attestation(SecurityKeyError::Failed);
        else if (m_on_assertions)
            m_on_assertions(SecurityKeyError::Failed);
    });
}

// Ends the session with its one result, which the caller takes while the session is still alive.
void HybridSession::finish(Function<void()> deliver)
{
    if (m_is_done)
        return;
    m_is_done = true;
    NonnullRefPtr protector { *this };
    if (m_scanner)
        m_scanner->stop();
    close_tunnel();
    deliver();
    m_on_attestation = nullptr;
    m_on_assertions = nullptr;
}

void HybridSession::close_tunnel()
{
    if (!m_tunnel)
        return;
    auto tunnel = move(m_tunnel);
    tunnel->on_open = nullptr;
    tunnel->on_message = nullptr;
    tunnel->on_error = nullptr;
    tunnel->on_close = nullptr;
    // NB: The close comes after the messages that were sent before it, so the phone still gets a last message.
    tunnel->close(1000);
}

void HybridSession::cancel()
{
    if (m_is_done)
        return;
    m_is_done = true;
    if (m_scanner)
        m_scanner->stop();
    auto callbacks = this->callbacks();
    FFI::webview_hybrid_ceremony_cancel(m_ceremony, &callbacks);
    close_tunnel();
    m_on_attestation = nullptr;
    m_on_assertions = nullptr;
    on_state_change = nullptr;
}

}
