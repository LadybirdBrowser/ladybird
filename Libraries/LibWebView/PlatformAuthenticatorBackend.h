/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibWebView/Forward.h>
#include <LibWebView/PasskeyPrompts.h>

namespace WebView {

// https://w3c.github.io/webauthn/#public-key-credential-source
struct PublicKeyCredentialSource {
    // https://w3c.github.io/webauthn/#public-key-credential-source-id
    ByteBuffer id;
    // https://w3c.github.io/webauthn/#public-key-credential-source-privatekey
    // NB: This is a P-256 key as a DER PKCS #8 PrivateKeyInfo.
    ByteBuffer private_key;
    // https://w3c.github.io/webauthn/#public-key-credential-source-rpid
    String rp_id;
    // https://w3c.github.io/webauthn/#public-key-credential-source-userhandle
    Optional<ByteBuffer> user_handle;
    // Whether this is a client-side discoverable public key credential source.
    bool is_resident_credential { false };
    // https://w3c.github.io/webauthn/#signature-counter
    // NB: A credential of a virtual authenticator can be one without a signature counter.
    Optional<u32> sign_count { 0 };
    // https://w3c.github.io/webauthn/#backup-eligibility
    bool backup_eligibility { false };
    // https://w3c.github.io/webauthn/#backup-state
    bool backup_state { false };
    Optional<Utf16String> user_name;
    Optional<Utf16String> user_display_name;
    // NB: When the authenticator made the credential and last gave an assertion with it, for the user to tell their
    //     credentials apart. A credential from before the authenticator kept these has none.
    Optional<UnixDateTime> creation_time {};
    Optional<UnixDateTime> last_used_time {};
};

// What the built-in authenticator needs from the platform: a place for the private keys that other programs cannot
// read, and a way to verify that the user of the device is present and agrees. Where the platform has no such way, the
// user has a PIN for the passkeys of the browser, which the backend asks for in the user interface of the browser.
class WEBVIEW_API PlatformAuthenticatorBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The backend of this platform, or nothing where there is none yet.
    static OwnPtr<PlatformAuthenticatorBackend> create();

    virtual ~PlatformAuthenticatorBackend() = default;

    // Asks the user for a PIN in the user interface of the browser, and gives it, or nothing when the user gives none.
    using RequestPin = Function<void(PinPromptReason, Function<void(Optional<String>)> on_pin)>;

    // Whether the user can be verified: by the platform, with a biometric or with the password of the device, or
    // with the PIN of the passkeys of the browser.
    virtual bool can_verify_user() = 0;
    // Whether the backend verifies the user with a PIN that it asks for in the user interface of the browser. The
    // platform has a prompt of its own otherwise.
    virtual bool verifies_user_with_pin() const { return false; }

    // Asks the user of the device to agree to the action, which completes a sentence that starts with the name of the
    // browser, and verifies who they are. The answer comes later, on the event loop that asked.
    // NB: The platform shows one prompt at a time. A new user verification fails while one is open.
    //     The result is the ID of the user verification, to take it back with.
    // NB: The private keys of a backend that protects them can be used inside on_complete only, and only when the
    //     user is verified.
    virtual u64 verify_user(String const& action, RequestPin, Function<void(bool is_verified)> on_complete) = 0;
    // Takes away the prompt of the user verification if it is still open, which then answers that the user is not
    // verified.
    virtual void cancel_user_verification(u64 user_verification_id) = 0;

    // Who wants what keeps the credentials to be open.
    // NB: A page can ask again and again, so a backend can keep an answer of the user for the next page for a time.
    enum class StorageOpener : u8 {
        Page,
        User,
    };
    // Opens what keeps the credentials for the calls below, which can ask the user, such as for the password of a
    // keyring that is locked. The calls below do not ask the user, and fail where they would have to.
    // NB: The answer can come before the call returns, and it comes also when nothing was opened.
    //     The result is the ID of the request, to take it back with.
    virtual u64 open_storage(StorageOpener, Function<void()> on_done)
    {
        on_done();
        return 0;
    }
    // Stops the wait of the request if it still waits, which then gets its answer. What the user was asked for the
    // request can stay with the user.
    virtual void cancel_open_storage(u64) { }
    virtual void set_storage_time_limit_for_testing(AK::Duration) { }
    // Whether the platform has a place to keep credentials in.
    virtual bool can_keep_credentials() { return true; }
    // Whether the platform can have a credential at the moment, which it can say also while what keeps the
    // credentials is not open. Nobody is asked to open a storage that has none for a request that only reads.
    virtual bool can_have_credentials() { return true; }

    // The credentials that the platform keeps, or nothing when it could not read them.
    virtual Optional<Vector<PublicKeyCredentialSource>> load_credentials() = 0;
    virtual bool store_credential(PublicKeyCredentialSource const&) = 0;
    // Writes a credential that the platform already has again, with what changed in it.
    virtual void update_credential(PublicKeyCredentialSource const&) = 0;
    // Whether the platform no longer has the credential. That is so too when it did not have it.
    virtual bool remove_credential(ReadonlyBytes credential_id) = 0;
    // Whether the platform still has a credential that it gave, or nothing when the platform cannot say.
    virtual Optional<bool> has_credential(ReadonlyBytes) { return true; }

    // A backend can keep the private keys in a form that nothing can sign with, also in the credentials that it
    // loads. The first makes the private key of a credential one to sign with, when that works, and the second puts
    // it back in the form that the backend keeps.
    virtual bool unprotect_private_key(PublicKeyCredentialSource&) { return true; }
    virtual void protect_private_key(PublicKeyCredentialSource&) { }

protected:
    // What a backend keeps of a credential besides its ID, as the bytes of a JSON object.
    static ByteBuffer serialize_credential(PublicKeyCredentialSource const&);
    static Optional<PublicKeyCredentialSource> deserialize_credential(ByteBuffer credential_id, ReadonlyBytes data);
};

}
