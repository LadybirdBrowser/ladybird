/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/Memory.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/PlatformAuthenticatorBackend.h>

#import <Foundation/Foundation.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <Security/Security.h>

namespace WebView {

// The service that the passkeys of the browser are kept under in the keychain of the user. Each passkey is a generic
// password item, whose account is the base64url encoding of the credential id.
// FIXME: Keep each private key as a key of the keychain that cannot be exported, with an access control that ties its
//        use to the verification of the user, and in the Secure Enclave where there is one. The browser process then
//        signs through the keychain and never holds the bytes of a private key. This needs the data protection
//        keychain, which a build has only when it is signed with the entitlements for it.
static NSString* const s_keychain_service = @"Ladybird Passkeys";

static NSString* ns_string(StringView string)
{
    return [[NSString alloc] initWithBytes:string.characters_without_null_termination() length:string.length() encoding:NSUTF8StringEncoding];
}

static NSMutableDictionary* keychain_query(NSString* account)
{
    NSMutableDictionary* query = [NSMutableDictionary dictionary];
    query[(__bridge id)kSecClass] = (__bridge id)kSecClassGenericPassword;
    query[(__bridge id)kSecAttrService] = s_keychain_service;
    if (account)
        query[(__bridge id)kSecAttrAccount] = account;
    return query;
}

class PlatformAuthenticatorBackendMacOS final : public PlatformAuthenticatorBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual bool can_verify_user() override
    {
        LAContext* context = [[LAContext alloc] init];
        return [context canEvaluatePolicy:LAPolicyDeviceOwnerAuthentication error:nil];
    }

    virtual u64 verify_user(String const& action, RequestPin, Function<void(bool)> on_complete) override
    {
        // NB: The user answers one prompt at a time. A page in another tab does not get to take away the prompt that
        //     the user is looking at, so a new user verification fails while one is open.
        if (m_user_verification_context) {
            Core::EventLoop::current().deferred_invoke([on_complete = move(on_complete)] mutable {
                on_complete(false);
            });
            return 0;
        }
        LAContext* context = [[LAContext alloc] init];
        m_user_verification_context = context;
        auto user_verification_id = ++m_user_verification_id;
        __block auto held_on_complete = move(on_complete);
        __block auto event_loop = Core::EventLoop::current_weak();
        [context evaluatePolicy:LAPolicyDeviceOwnerAuthentication
                localizedReason:ns_string(action)
                          reply:^(BOOL success, NSError*) {
                              // NB: The reply comes on a queue of the framework, and the browser's state is touched
                              //     on its own thread only.
                              auto origin_event_loop = event_loop->take();
                              if (!origin_event_loop.is_alive())
                                  return;
                              bool is_verified = success;
                              origin_event_loop->deferred_invoke([this, user_verification_id, on_complete = move(held_on_complete), is_verified] mutable {
                                  if (m_user_verification_id == user_verification_id)
                                      m_user_verification_context = nil;
                                  on_complete(is_verified);
                              });
                          }];
        return user_verification_id;
    }

    virtual void cancel_user_verification(u64 user_verification_id) override
    {
        if (user_verification_id != m_user_verification_id)
            return;
        [m_user_verification_context invalidate];
        m_user_verification_context = nil;
    }

    virtual Optional<Vector<PublicKeyCredentialSource>> load_credentials() override
    {
        Vector<PublicKeyCredentialSource> credentials;

        // NB: This reads what the keychain says about each item, and not the data of an item, which has the private
        //     key. The keychain can ask the user before it gives the data of an item, and names the item when it
        //     does. A ceremony for one Relying Party must not make the user answer for the passkey of another.
        NSMutableDictionary* list_query = keychain_query(nil);
        list_query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitAll;
        list_query[(__bridge id)kSecReturnAttributes] = @YES;
        CFTypeRef list_result = nullptr;
        auto list_status = SecItemCopyMatching((__bridge CFDictionaryRef)list_query, &list_result);
        if (list_status == errSecItemNotFound)
            return credentials;
        if (list_status != errSecSuccess)
            return {};
        NSArray* items = (__bridge_transfer NSArray*)list_result;

        for (NSDictionary* item in items) {
            NSString* account = item[(__bridge id)kSecAttrAccount];
            if (![account isKindOfClass:[NSString class]])
                continue;
            auto credential_id = decode_base64url(StringView { [account UTF8String], strlen([account UTF8String]) });
            if (credential_id.is_error())
                continue;

            NSData* description = item[(__bridge id)kSecAttrGeneric];
            if (![description isKindOfClass:[NSData class]])
                continue;
            if (auto credential = deserialize_credential(credential_id.release_value(), { [description bytes], [description length] }); credential.has_value())
                credentials.append(credential.release_value());
        }
        return credentials;
    }

    virtual bool store_credential(PublicKeyCredentialSource const& credential) override
    {
        // NB: A credential that was loaded has no private key here, and an item without one could never sign.
        if (credential.private_key.is_empty())
            return false;
        auto account = MUST(encode_base64url(credential.id, AK::OmitPadding::Yes));
        auto data = serialize_credential(credential);
        auto description = this->description(credential);
        auto label = credential.user_name.has_value() && !credential.user_name->is_empty()
            ? MUST(String::formatted("Ladybird passkey for {} ({})", credential.rp_id, credential.user_name->to_utf8()))
            : MUST(String::formatted("Ladybird passkey for {}", credential.rp_id));

        NSMutableDictionary* attributes = keychain_query(ns_string(account));
        attributes[(__bridge id)kSecAttrLabel] = ns_string(label);
        attributes[(__bridge id)kSecAttrGeneric] = [NSData dataWithBytes:description.data() length:description.size()];
        attributes[(__bridge id)kSecValueData] = [NSData dataWithBytes:data.data() length:data.size()];
        return SecItemAdd((__bridge CFDictionaryRef)attributes, nullptr) == errSecSuccess;
    }

    virtual void update_credential(PublicKeyCredentialSource const& credential) override
    {
        // NB: Only the description of a credential changes. Its private key stays as the keychain has it.
        auto account = MUST(encode_base64url(credential.id, AK::OmitPadding::Yes));
        write_description(ns_string(account), credential);
    }

    // NB: A credential that this loads has no private key. The keychain gives the key here, for the one credential
    //     that is about to sign.
    virtual bool unprotect_private_key(PublicKeyCredentialSource& credential) override
    {
        auto account = MUST(encode_base64url(credential.id, AK::OmitPadding::Yes));
        auto data = read_data(ns_string(account));
        if (data.is_error())
            return false;
        auto stored_credential = deserialize_credential(credential.id, data.value());
        secure_zero(data.value().data(), data.value().size());
        if (!stored_credential.has_value() || stored_credential->private_key.is_empty())
            return false;
        credential.private_key = move(stored_credential->private_key);
        return true;
    }

    virtual bool remove_credential(ReadonlyBytes credential_id) override
    {
        auto account = MUST(encode_base64url(credential_id, AK::OmitPadding::Yes));
        auto status = SecItemDelete((__bridge CFDictionaryRef)keychain_query(ns_string(account)));
        if (status == errSecSuccess || status == errSecItemNotFound)
            return true;
        warnln("Could not remove a passkey from the keychain: {}", status);
        return false;
    }

private:
    // What the keychain says about a credential without its data: all of the credential but its private key.
    static ByteBuffer description(PublicKeyCredentialSource const& credential)
    {
        auto credential_without_private_key = credential;
        secure_zero(credential_without_private_key.private_key.data(), credential_without_private_key.private_key.size());
        credential_without_private_key.private_key.clear();
        return serialize_credential(credential_without_private_key);
    }

    static void write_description(NSString* account, PublicKeyCredentialSource const& credential)
    {
        auto description = PlatformAuthenticatorBackendMacOS::description(credential);
        NSDictionary* changes = @ { (__bridge id)kSecAttrGeneric : [NSData dataWithBytes:description.data() length:description.size()] };
        if (auto status = SecItemUpdate((__bridge CFDictionaryRef)keychain_query(account), (__bridge CFDictionaryRef)changes); status != errSecSuccess)
            warnln("Could not update a passkey in the keychain: {}", status);
    }

    // The data of an item, which has the private key of its credential.
    // NB: The keychain can ask the user before it gives this.
    static ErrorOr<ByteBuffer, OSStatus> read_data(NSString* account)
    {
        NSMutableDictionary* query = keychain_query(account);
        query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
        query[(__bridge id)kSecReturnData] = @YES;
        CFTypeRef result = nullptr;
        if (auto status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result); status != errSecSuccess)
            return status;
        NSData* data = (__bridge_transfer NSData*)result;
        auto bytes = ByteBuffer::copy([data bytes], [data length]);
        if (bytes.is_error())
            return errSecAllocate;
        return bytes.release_value();
    }

    // The context of the user verification that is open, if any.
    LAContext* m_user_verification_context { nil };
    u64 m_user_verification_id { 0 };
};

OwnPtr<PlatformAuthenticatorBackend> PlatformAuthenticatorBackend::create()
{
    return make<PlatformAuthenticatorBackendMacOS>();
}

}
