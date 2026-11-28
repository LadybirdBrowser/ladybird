/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <LibWebView/PlatformAuthenticatorBackend.h>

namespace WebView {

#if !defined(AK_OS_MACOS)
// FIXME: Keep the credentials with the Secret Service on Linux, and with the platform of the other systems.
OwnPtr<PlatformAuthenticatorBackend> PlatformAuthenticatorBackend::create()
{
    return {};
}
#endif

ByteBuffer PlatformAuthenticatorBackend::serialize_credential(PublicKeyCredentialSource const& credential)
{
    JsonObject object;
    object.set("rpId"sv, credential.rp_id);
    object.set("privateKey"sv, MUST(encode_base64url(credential.private_key, AK::OmitPadding::Yes)));
    if (credential.user_handle.has_value())
        object.set("userHandle"sv, MUST(encode_base64url(*credential.user_handle, AK::OmitPadding::Yes)));
    object.set("isResidentCredential"sv, credential.is_resident_credential);
    object.set("signCount"sv, credential.sign_count.value_or(0));
    if (credential.user_name.has_value())
        object.set("userName"sv, credential.user_name->to_utf8());
    if (credential.user_display_name.has_value())
        object.set("userDisplayName"sv, credential.user_display_name->to_utf8());
    if (credential.creation_time.has_value())
        object.set("creationTime"sv, credential.creation_time->milliseconds_since_epoch());
    if (credential.last_used_time.has_value())
        object.set("lastUsedTime"sv, credential.last_used_time->milliseconds_since_epoch());
    auto serialized = object.serialized();
    return MUST(ByteBuffer::copy(serialized.bytes()));
}

Optional<PublicKeyCredentialSource> PlatformAuthenticatorBackend::deserialize_credential(ByteBuffer credential_id, ReadonlyBytes data)
{
    auto value = JsonValue::from_string(StringView { data });
    if (value.is_error() || !value.value().is_object())
        return {};
    auto const& object = value.value().as_object();

    auto decode_member = [&](StringView key) -> Optional<ByteBuffer> {
        auto encoded = object.get_string(key);
        if (!encoded.has_value())
            return {};
        auto decoded = decode_base64url(*encoded);
        if (decoded.is_error())
            return {};
        return decoded.release_value();
    };
    auto utf16_member = [&](StringView key) -> Optional<Utf16String> {
        if (auto string = object.get_string(key); string.has_value())
            return Utf16String::from_utf8(*string);
        return {};
    };

    auto time_member = [&](StringView key) -> Optional<UnixDateTime> {
        if (auto milliseconds = object.get_i64(key); milliseconds.has_value())
            return UnixDateTime::from_milliseconds_since_epoch(*milliseconds);
        return {};
    };

    auto rp_id = object.get_string("rpId"sv);
    auto private_key = decode_member("privateKey"sv);
    if (!rp_id.has_value() || !private_key.has_value())
        return {};
    return PublicKeyCredentialSource {
        .id = move(credential_id),
        .private_key = private_key.release_value(),
        .rp_id = *rp_id,
        .user_handle = decode_member("userHandle"sv),
        .is_resident_credential = object.get_bool("isResidentCredential"sv).value_or(false),
        .sign_count = object.get_u32("signCount"sv).value_or(0),
        .backup_eligibility = false,
        .backup_state = false,
        .user_name = utf16_member("userName"sv),
        .user_display_name = utf16_member("userDisplayName"sv),
        .creation_time = time_member("creationTime"sv),
        .last_used_time = time_member("lastUsedTime"sv),
    };
}

}
