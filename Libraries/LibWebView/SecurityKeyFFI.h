/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Vector.h>
#include <LibWebView/SecurityKey.h>
#include <RustFFI.h>

// How the requests and the results of the authenticators that are not built in, which are the security keys and the
// phones, go to and from the code in Rust that talks to them (Libraries/LibWebView/Rust/src/security_key and hybrid).

namespace WebView {

inline FFI::FfiBytes ffi_bytes(ReadonlyBytes bytes)
{
    return { bytes.data(), bytes.size() };
}

inline ByteBuffer byte_buffer(FFI::FfiBytes bytes)
{
    return MUST(ByteBuffer::copy(bytes.data, bytes.length));
}

inline Vector<FFI::FfiBytes> ffi_byte_strings(Vector<ByteBuffer> const& buffers)
{
    Vector<FFI::FfiBytes> byte_strings;
    byte_strings.ensure_capacity(buffers.size());
    for (auto const& buffer : buffers)
        byte_strings.unchecked_append(ffi_bytes(buffer));
    return byte_strings;
}

inline FFI::ResidentKeyRequirement ffi_resident_key_requirement(Web::WebAuthentication::ResidentKeyRequirement requirement)
{
    using Web::WebAuthentication::ResidentKeyRequirement;
    switch (requirement) {
    case ResidentKeyRequirement::Discouraged:
        return FFI::ResidentKeyRequirement::Discouraged;
    case ResidentKeyRequirement::Preferred:
        return FFI::ResidentKeyRequirement::Preferred;
    case ResidentKeyRequirement::Required:
        return FFI::ResidentKeyRequirement::Required;
    }
    VERIFY_NOT_REACHED();
}

inline FFI::UserVerificationRequirement ffi_user_verification_requirement(Web::WebAuthentication::UserVerificationRequirement requirement)
{
    using Web::WebAuthentication::UserVerificationRequirement;
    switch (requirement) {
    case UserVerificationRequirement::Required:
        return FFI::UserVerificationRequirement::Required;
    case UserVerificationRequirement::Preferred:
        return FFI::UserVerificationRequirement::Preferred;
    case UserVerificationRequirement::Discouraged:
        return FFI::UserVerificationRequirement::Discouraged;
    }
    VERIFY_NOT_REACHED();
}

inline SecurityKeyError security_key_error(FFI::SecurityKeyError error)
{
    switch (error) {
    case FFI::SecurityKeyError::CredentialExcluded:
        return SecurityKeyError::CredentialExcluded;
    case FFI::SecurityKeyError::NoCredentials:
        return SecurityKeyError::NoCredentials;
    case FFI::SecurityKeyError::PinRequired:
        return SecurityKeyError::PinRequired;
    case FFI::SecurityKeyError::PinInvalid:
        return SecurityKeyError::PinInvalid;
    case FFI::SecurityKeyError::PinBlocked:
        return SecurityKeyError::PinBlocked;
    case FFI::SecurityKeyError::NotSupported:
        return SecurityKeyError::NotSupported;
    case FFI::SecurityKeyError::Failed:
        return SecurityKeyError::Failed;
    }
    VERIFY_NOT_REACHED();
}

// A request as the code in Rust takes it. It points into the request that it is made from, which must outlive it.
template<typename Request>
struct FfiRequest;

template<>
struct FfiRequest<SecurityKeyMakeCredentialRequest> {
    explicit FfiRequest(SecurityKeyMakeCredentialRequest const& from)
        : exclude_credential_ids(ffi_byte_strings(from.exclude_credential_ids))
        , request {
            .client_data_hash = ffi_bytes(from.client_data_hash),
            .rp_id = ffi_bytes(from.rp_id),
            .rp_name = ffi_bytes(from.rp_name),
            .user_id = ffi_bytes(from.user_id),
            .user_name = ffi_bytes(from.user_name),
            .user_display_name = ffi_bytes(from.user_display_name),
            .public_key_algorithms = from.public_key_algorithms.data(),
            .public_key_algorithm_count = from.public_key_algorithms.size(),
            .exclude_credential_ids = exclude_credential_ids.data(),
            .exclude_credential_id_count = exclude_credential_ids.size(),
            .resident_key = ffi_resident_key_requirement(from.resident_key),
            .user_verification = ffi_user_verification_requirement(from.user_verification),
        }
    {
    }

    Vector<FFI::FfiBytes> exclude_credential_ids;
    FFI::FfiMakeCredentialRequest request;
};

template<>
struct FfiRequest<SecurityKeyGetAssertionRequest> {
    explicit FfiRequest(SecurityKeyGetAssertionRequest const& from)
        : allow_credential_ids(ffi_byte_strings(from.allow_credential_ids))
        , request {
            .client_data_hash = ffi_bytes(from.client_data_hash),
            .rp_id = ffi_bytes(from.rp_id),
            .allow_credential_ids = allow_credential_ids.data(),
            .allow_credential_id_count = allow_credential_ids.size(),
            .user_verification = ffi_user_verification_requirement(from.user_verification),
        }
    {
    }

    Vector<FFI::FfiBytes> allow_credential_ids;
    FFI::FfiGetAssertionRequest request;
};

template<typename Request>
FfiRequest(Request const&) -> FfiRequest<Request>;

inline SecurityKeyAttestation security_key_attestation(FFI::FfiAttestation const& attestation)
{
    return {
        .credential_id = byte_buffer(attestation.credential_id),
        .authenticator_data = byte_buffer(attestation.authenticator_data),
        .attestation_object = byte_buffer(attestation.attestation_object),
        .public_key = attestation.has_public_key ? Optional<ByteBuffer> { byte_buffer(attestation.public_key) } : Optional<ByteBuffer> {},
        .public_key_algorithm = attestation.public_key_algorithm,
        .is_resident_key = attestation.is_resident_key,
    };
}

inline SecurityKeyAssertion security_key_assertion(FFI::FfiAssertion const& assertion)
{
    return {
        .credential_id = byte_buffer(assertion.credential_id),
        .authenticator_data = byte_buffer(assertion.authenticator_data),
        .signature = byte_buffer(assertion.signature),
        .user_handle = assertion.has_user_handle ? Optional<ByteBuffer> { byte_buffer(assertion.user_handle) } : Optional<ByteBuffer> {},
        .user_name = byte_buffer(assertion.user_name),
        .user_display_name = byte_buffer(assertion.user_display_name),
    };
}

}
