/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <LibRequests/Forward.h>
#include <LibWebView/BluetoothAdvertScanner.h>
#include <LibWebView/Forward.h>
#include <LibWebView/PasskeyPrompts.h>
#include <LibWebView/SecurityKey.h>

namespace WebView {

namespace FFI {

struct HybridCeremony;
struct FfiHybridStep;
struct FfiHybridCallbacks;

}

// One request to a phone, over the hybrid transport of CTAP 2.2: The user scans a QR code with the phone, the phone
// answers with a Bluetooth advert, and the request goes to it through a tunnel service on the network. The protocol
// itself is in Rust (Libraries/LibWebView/Rust/src/hybrid). This gives it the adverts of the BluetoothAdvertScanner of
// the platform and a WebSocket to the tunnel, which RequestServer makes on every platform.
//
// The session lives on one event loop, where its result also comes. No result comes after cancel().
class WEBVIEW_API HybridSession : public RefCounted<HybridSession> {
public:
    using OnAttestation = Function<void(ErrorOr<SecurityKeyAttestation, SecurityKeyError>)>;
    using OnAssertions = Function<void(ErrorOr<Vector<SecurityKeyAssertion>, SecurityKeyError>)>;

    // Whether the client can reach phones on this platform.
    static bool is_supported();

    // NB: There is no session where the client cannot reach phones.
    // NB: The PIN of a request is that of a security key, and no phone gets it.
    static RefPtr<HybridSession> make_credential(SecurityKeyMakeCredentialRequest const&, OnAttestation);
    static RefPtr<HybridSession> get_assertion(SecurityKeyGetAssertionRequest const&, OnAssertions);

    ~HybridSession();

    // The QR code for the user to scan with the phone: a byte for each module, row by row, that is one for a dark
    // module. The code is a square.
    ReadonlyBytes qr_code() const { return m_qr_code; }

    // What the user is told about the phone changed.
    Function<void(PhonePromptState)> on_state_change;

    // Stops the request, and tells the phone when it already has it.
    void cancel();

private:
    explicit HybridSession(FFI::HybridCeremony*);

    static RefPtr<HybridSession> create(FFI::HybridCeremony*);

    void did_receive_advert(ReadonlyBytes service_data);
    void open_tunnel(StringView url, ByteString const& subprotocol);
    FFI::FfiHybridCallbacks callbacks();
    void do_step(FFI::FfiHybridStep const&);
    void fail();
    void finish(Function<void()> deliver);
    void close_tunnel();
    void set_state(PhonePromptState);

    FFI::HybridCeremony* m_ceremony { nullptr };
    ByteBuffer m_qr_code;
    OwnPtr<BluetoothAdvertScanner> m_scanner;
    RefPtr<Requests::WebSocket> m_tunnel;
    bool m_is_done { false };

    OnAttestation m_on_attestation;
    OnAssertions m_on_assertions;
    // What the phone gave, until the ceremony says that it is over.
    Optional<SecurityKeyAttestation> m_attestation;
    Vector<SecurityKeyAssertion> m_assertions;
};

}
