/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Memory.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/WebSocket.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibUnicode/Normalize.h>
#include <LibWebCommon/HTML/RegistrableDomainSuffix.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/Application.h>
#include <LibWebView/BluetoothAdvertScanner.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/FidoHIDDevice.h>
#include <LibWebView/Passkeys.h>
#include <LibWebView/PlatformAuthenticatorBackend.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/SettingsUI.h>

namespace WebView {

#if !defined(AK_OS_MACOS) && !defined(AK_OS_LINUX)
// FIXME: Reach the security keys through the platform of the other systems.
Vector<NonnullOwnPtr<FidoHIDDevice>> FidoHIDDevice::open_new_devices(HashTable<u64> const&)
{
    return {};
}

bool FidoHIDDevice::is_any_connected()
{
    return false;
}
#endif

}

namespace WebView::Passkeys {

using Web::WebAuthentication::AuthenticatorAttachment;
using Web::WebAuthentication::AuthenticatorError;
using Web::WebAuthentication::GetAssertionRequest;
using Web::WebAuthentication::GetAssertionResponse;
using Web::WebAuthentication::GetAssertionResult;
using Web::WebAuthentication::MakeCredentialRequest;
using Web::WebAuthentication::MakeCredentialResponse;
using Web::WebAuthentication::MakeCredentialResult;
using Web::WebAuthentication::ResidentKeyRequirement;
using Web::WebAuthentication::UserVerificationRequirement;

// NB: These enums cross to Rust and back by their values.
#define SAME_IN_RUST(type, value) static_assert(to_underlying(type::value) == to_underlying(FFI::type::value))
SAME_IN_RUST(AuthenticatorAttachment, Platform);
SAME_IN_RUST(AuthenticatorAttachment, CrossPlatform);
SAME_IN_RUST(AuthenticatorError, NotAllowed);
SAME_IN_RUST(AuthenticatorError, InvalidState);
SAME_IN_RUST(AuthenticatorError, Security);
SAME_IN_RUST(AuthenticatorError, NotSupported);
SAME_IN_RUST(AuthenticatorError, Constraint);
SAME_IN_RUST(ResidentKeyRequirement, Discouraged);
SAME_IN_RUST(ResidentKeyRequirement, Preferred);
SAME_IN_RUST(ResidentKeyRequirement, Required);
SAME_IN_RUST(UserVerificationRequirement, Required);
SAME_IN_RUST(UserVerificationRequirement, Preferred);
SAME_IN_RUST(UserVerificationRequirement, Discouraged);
SAME_IN_RUST(PasskeyChoiceKind, Account);
SAME_IN_RUST(PasskeyChoiceKind, AccountOrSecurityKey);
SAME_IN_RUST(PasskeyChoiceKind, AccountForFormControl);
SAME_IN_RUST(PasskeyChoiceKind, Authenticator);
SAME_IN_RUST(PasskeyChoiceKind, OtherWaysToSignIn);
SAME_IN_RUST(PasskeyChoiceKind, OtherWaysToCreate);
SAME_IN_RUST(PasskeyChoiceKind, PasskeysNotRead);
SAME_IN_RUST(SecurityKeyPromptKind, SignIn);
SAME_IN_RUST(SecurityKeyPromptKind, CreatePasskey);
SAME_IN_RUST(PhonePromptState, ShowsQRCode);
SAME_IN_RUST(PhonePromptState, BluetoothIsOff);
SAME_IN_RUST(PhonePromptState, BluetoothIsNotAllowed);
SAME_IN_RUST(PhonePromptState, NoBluetooth);
SAME_IN_RUST(PhonePromptState, Connecting);
SAME_IN_RUST(PhonePromptState, WaitingForUser);
SAME_IN_RUST(PinPromptReason, SecurityKeyRequired);
SAME_IN_RUST(PinPromptReason, SecurityKeyWrong);
SAME_IN_RUST(PasskeyMessage, SecurityKeyHasNoPasskey);
SAME_IN_RUST(PasskeyMessage, SecurityKeyAlreadyHasPasskey);
SAME_IN_RUST(PasskeyMessage, SecurityKeyPinBlocked);
SAME_IN_RUST(PasskeyMessage, SecurityKeyNotSupported);
SAME_IN_RUST(PasskeyMessage, PhoneHasNoPasskey);
SAME_IN_RUST(PasskeyMessage, PhoneAlreadyHasPasskey);
SAME_IN_RUST(PasskeyMessage, PhoneNotSupported);
#undef SAME_IN_RUST

static FFI::FfiBytes ffi(ReadonlyBytes bytes)
{
    return { bytes.data(), bytes.size() };
}

static ByteBuffer byte_buffer(FFI::FfiBytes bytes)
{
    return MUST(ByteBuffer::copy(bytes.data, bytes.length));
}

static String string(FFI::FfiBytes bytes)
{
    return MUST(String::from_utf8(string_view(bytes)));
}

static FFI::Passkeys const& passkeys();

static void did_happen(FFI::WaitId wait, FFI::FfiEventKind kind, u32 number = 0, ReadonlyBytes bytes = {})
{
    FFI::webview_passkeys_did_happen(&passkeys(), wait, kind, number, ffi(bytes));
}

// A request of a page that is not over yet.
struct PendingRequest {
    NonnullRefPtr<WebContentPage> page;
    Variant<IPC::Reply<MakeCredentialResult>, IPC::Reply<GetAssertionResult>> reply;
    RefPtr<Core::Timer> lifetime_timer {};
};

static HashMap<FFI::RequestId, PendingRequest>& pending_requests()
{
    static NeverDestroyed<HashMap<FFI::RequestId, PendingRequest>> requests;
    return *requests;
}

// The view to show and ask the user things for the request in. A page that closed has none: Its view can be gone, and
// with it the tab.
static ViewImplementation* view_to_ask_user_in(FFI::RequestId request_id)
{
    auto request = pending_requests().find(request_id);
    if (request == pending_requests().end() || !request->value.page->is_open())
        return nullptr;
    return request->value.page->view_if_exists();
}

static bool is_test_mode()
{
    return Application::web_content_options().is_test_mode == IsTestMode::Yes;
}

// The authenticator that is built into the browser keeps its credentials with the platform, and asks the user of the
// device for every ceremony. There is none in a test, and none on a platform without a backend.
static PlatformAuthenticatorBackend* platform_backend()
{
    // NB: A test must neither ask the user of the device nor reach the credentials that the platform keeps.
    static NeverDestroyed<OwnPtr<PlatformAuthenticatorBackend>> backend { is_test_mode() ? nullptr : PlatformAuthenticatorBackend::create() };
    return backend->ptr();
}

// Whether the document may use the Relying Party ID, which the browser process decides by itself for a renderer that
// may have skipped its own check.
static ErrorOr<void, AuthenticatorError> validate_rp_id(URL::Origin const& caller_origin, StringView rp_id)
{
    // Let callerOrigin be origin. If callerOrigin is an opaque origin, throw a "NotAllowedError" DOMException.
    if (caller_origin.is_opaque())
        return AuthenticatorError::NotAllowed;

    // Let effectiveDomain be the callerOrigin's effective domain. If effective domain is not a valid domain, then
    // throw a "SecurityError" DOMException.
    auto effective_domain = caller_origin.effective_domain();
    if (!effective_domain.has_value() || !effective_domain->is_domain())
        return AuthenticatorError::Security;

    // If pkOptions.rp.id is not a registrable domain suffix of and is not equal to effectiveDomain, and if the client
    // does not support related origin requests, throw a "SecurityError" DOMException.
    auto rp_id_host = URL::Parser::parse_host(rp_id);
    if (!rp_id_host.has_value())
        return AuthenticatorError::Security;
    // NB: The algorithm asserts that the public suffix of the origin, prefixed by U+002E (.), matches the end of the
    //     suffix, which holds for a renderer that ran the algorithm itself. This process does not trust a renderer to
    //     have done so, and an assertion that fails here would end the browser.
    if (*rp_id_host != *effective_domain) {
        auto public_suffix = effective_domain->public_suffix();
        if (!rp_id_host->has<String>() || !public_suffix.has_value() || !rp_id_host->get<String>().ends_with_bytes(MUST(String::formatted(".{}", *public_suffix))))
            return AuthenticatorError::Security;
    }
    if (!Web::DOM::is_a_registrable_domain_suffix_of_or_is_equal_to(*rp_id_host, *effective_domain))
        return AuthenticatorError::Security;
    // NB: The RP ID goes as it is into the hash that scopes a credential and into what the user is shown. One that is
    //     not the serialization of its own host, such as one with letters that the host parser maps to others, would
    //     show the user a name that is not the name of the site.
    if (rp_id_host->serialize() != rp_id)
        return AuthenticatorError::Security;
    return {};
}

// What the browser process itself knows about a document that asks for a WebAuthn ceremony. A renderer is not asked:
// One that an attacker controls would say what serves the attacker.
struct DocumentFacts {
    NonnullRefPtr<CanonicalDocument> document;
    // https://w3c.github.io/webappsec-credential-management/#same-origin-with-its-ancestors
    bool same_origin_with_ancestors { true };
    // Whether the permissions policy of the document allows the feature for its origin.
    bool is_allowed_by_permissions_policy { false };
    // Whether the document and every document above it have a potentially trustworthy origin. The API is exposed
    // only in a secure context, which a renderer that an attacker controls does not have to care about.
    bool is_secure_context { false };
    // Whether the tab of the document is the one that the user sees.
    bool is_visible { false };
};

static Optional<DocumentFacts> document_facts(WebContentPage const& page, Web::HTML::CrossProcessId document_id, Web::PermissionsPolicy::PolicyControlledFeature feature)
{
    Optional<DocumentFacts> facts;
    // NB: A renderer can still ask for a page whose traversable is gone.
    if (!page.has_traversable())
        return facts;
    page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        // NB: Only the document that the navigable shows can ask. A document that a navigation has made but not shown
        //     yet has an origin that the user does not see, and a renderer that an attacker controls could ask for it.
        NonnullRefPtr<CanonicalDocument> document = navigable.active_document();
        if (document->id() != document_id || document->host() != &page)
            return IterationDecision::Continue;

        DocumentFacts found { .document = document };
        // 3. For each navigable of document's ancestor navigables: if navigable's active document's origin is not
        //    same origin with origin, return false.
        for (auto const* ancestor = navigable.parent(); ancestor; ancestor = ancestor->parent()) {
            if (!ancestor->active_document().origin().is_same_origin(document->origin())) {
                found.same_origin_with_ancestors = false;
                break;
            }
        }
        auto is_trustworthy = [](URL::Origin const& origin) {
            return Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
        };
        found.is_secure_context = is_trustworthy(document->origin());
        for (auto const* ancestor = navigable.parent(); ancestor && found.is_secure_context; ancestor = ancestor->parent())
            found.is_secure_context = is_trustworthy(ancestor->active_document().origin());
        // NB: A page that the user does not see does not get to ask them things, such as with the prompt of the
        //     platform, which shows over whatever the user is doing.
        found.is_visible = navigable.top_level_traversable().system_visibility_state() == Web::HTML::VisibilityState::Visible;
        found.is_allowed_by_permissions_policy = Web::PermissionsPolicy::check_permissions_policy(document->permissions_policy(), feature, document->origin(), document->origin()) == Web::PermissionsPolicy::FeatureValue::Enabled;
        facts = found;
        return IterationDecision::Break;
    });
    return facts;
}

static void look_at_document(FFI::RequestId request_id, FFI::DocumentId document_id, bool is_for_new_credential, FFI::FfiBytes rp_id, void* context, void (*on_document)(void*, FFI::FfiDocument const*))
{
    auto& page = *pending_requests().get(request_id)->page;
    auto facts = document_facts(page, { document_id.namespace_id, document_id.local_id }, is_for_new_credential ? Web::PermissionsPolicy::PolicyControlledFeature::PublickeyCredentialsCreate : Web::PermissionsPolicy::PolicyControlledFeature::PublickeyCredentialsGet);
    if (!facts.has_value())
        return;

    auto* view = page.view_if_exists();
    bool may_wait = facts->is_secure_context && facts->is_allowed_by_permissions_policy;
    bool may_ask = may_wait && facts->is_visible && view;
    // https://w3c.github.io/webauthn/#sctn-createCredential
    // 2. If sameOriginWithAncestors is false:
    //    2. If the relevant global object, as determined by the calling create() implementation, does not have
    //       transient activation:
    //       1. Throw a "NotAllowedError" DOMException.
    //    3. Consume user activation of the relevant global object.
    // NB: The renderer did these steps with the activation of its window. This is the activation that this process
    //     gave the page for input of the user, which a renderer cannot claim.
    if (is_for_new_credential && may_ask && !facts->same_origin_with_ancestors)
        may_ask = page.consume_transient_user_activation();

    auto const& top_level_origin = facts->document->top_level_origin();
    auto serialized_origin = facts->document->origin().serialize();
    auto serialized_top_level_origin = top_level_origin.has_value() ? top_level_origin->serialize() : String {};
    auto rp_id_result = validate_rp_id(facts->document->origin(), string_view(rp_id));
    FFI::FfiDocument document {
        .may_wait = may_wait,
        .may_ask = may_ask,
        .view_id = view ? view->view_id() : 0,
        .is_rp_id_refused = rp_id_result.is_error(),
        .rp_id_error = rp_id_result.is_error() ? static_cast<FFI::AuthenticatorError>(rp_id_result.error()) : FFI::AuthenticatorError::NotAllowed,
        .same_origin_with_ancestors = facts->same_origin_with_ancestors,
        .origin = ffi_bytes(serialized_origin),
        .has_top_level_origin = top_level_origin.has_value(),
        .top_level_origin = ffi_bytes(serialized_top_level_origin),
        .can_show_security_key_prompt = view && view->on_request_security_key_prompt,
        .can_show_phone_prompt = view && view->on_request_security_key_prompt && view->on_update_phone_prompt,
    };
    on_document(context, &document);
}

static MakeCredentialResponse make_credential_response(FFI::FfiAnswer const& answer)
{
    Vector<String> transports;
    for (auto const& transport : ReadonlySpan<FFI::FfiBytes> { answer.transports, answer.transport_count })
        transports.append(string(transport));
    return {
        .client_data_json = byte_buffer(answer.client_data_json),
        .credential_id = byte_buffer(answer.credential_id),
        .attestation_object = byte_buffer(answer.attestation_object),
        .authenticator_data = byte_buffer(answer.authenticator_data),
        .public_key = answer.has_public_key ? Optional<ByteBuffer> { byte_buffer(answer.public_key) } : Optional<ByteBuffer> {},
        .public_key_algorithm = answer.public_key_algorithm,
        .transports = move(transports),
        .authenticator_attachment = static_cast<AuthenticatorAttachment>(answer.attachment),
        .is_resident_key = answer.is_resident_key,
    };
}

static GetAssertionResponse get_assertion_response(FFI::FfiAnswer const& answer)
{
    return {
        .client_data_json = byte_buffer(answer.client_data_json),
        .credential_id = byte_buffer(answer.credential_id),
        .authenticator_data = byte_buffer(answer.authenticator_data),
        .signature = byte_buffer(answer.signature),
        .user_handle = answer.has_user_handle ? Optional<ByteBuffer> { byte_buffer(answer.user_handle) } : Optional<ByteBuffer> {},
        .authenticator_attachment = static_cast<AuthenticatorAttachment>(answer.attachment),
    };
}

static void end_request(FFI::RequestId request_id, FFI::FfiAnswer const* answer)
{
    auto request = pending_requests().take(request_id);
    VERIFY(request.has_value());
    if (request->lifetime_timer)
        request->lifetime_timer->stop();
    // NB: A reply that is not used tells the page that there is none.
    if (!answer)
        return;
    request->reply.visit(
        [&](IPC::Reply<MakeCredentialResult> const& reply) {
            reply(answer->is_success ? MakeCredentialResult { make_credential_response(*answer) } : MakeCredentialResult { static_cast<AuthenticatorError>(answer->error) });
        },
        [&](IPC::Reply<GetAssertionResult> const& reply) {
            reply(answer->is_success ? GetAssertionResult { get_assertion_response(*answer) } : GetAssertionResult { static_cast<AuthenticatorError>(answer->error) });
        });
}

static void choose(FFI::RequestId request_id, FFI::WaitId wait, FFI::PasskeyChoiceKind ffi_kind, FFI::FfiBytes rp_id, Utf16String const* options, size_t option_count)
{
    auto kind = static_cast<PasskeyChoiceKind>(ffi_kind);
    auto on_choice = [wait](Optional<u32> choice) {
        did_happen(wait, choice.has_value() ? FFI::FfiEventKind::Chose : FFI::FfiEventKind::ChoseNothing, choice.value_or(0));
    };
    auto* view = view_to_ask_user_in(request_id);
    if (view && view->on_request_passkey_choice) {
        view->on_request_passkey_choice(kind, string(rp_id), Vector<Utf16String> { ReadonlySpan<Utf16String> { options, option_count } }, move(on_choice));
        return;
    }
    // NB: Without a user interface to ask with, the first option is used: the newest credential, or the built-in
    //     authenticator. With conditional mediation the user did not ask to sign in, so none is used. When the
    //     passkeys were not read, the first option is to try again, which no user asked for here.
    bool uses_first_option = view && option_count > 0 && kind != PasskeyChoiceKind::AccountForFormControl && kind != PasskeyChoiceKind::PasskeysNotRead;
    on_choice(uses_first_option ? Optional<u32> { 0 } : Optional<u32> {});
}

static void show_security_key_prompt(FFI::RequestId request_id, FFI::WaitId wait, FFI::SecurityKeyPromptKind kind, FFI::FfiBytes rp_id, FFI::FfiBytes qr_code)
{
    if (auto* view = view_to_ask_user_in(request_id); view && view->on_request_security_key_prompt)
        view->on_request_security_key_prompt(static_cast<SecurityKeyPromptKind>(kind), string(rp_id), string_view(qr_code).bytes(), [wait] { did_happen(wait, FFI::FfiEventKind::CancelledPrompt); });
}

static void show_phone_prompt_state(FFI::RequestId request_id, FFI::PhonePromptState state)
{
    if (auto* view = view_to_ask_user_in(request_id); view && view->on_update_phone_prompt)
        view->on_update_phone_prompt(static_cast<PhonePromptState>(state));
}

static void ask_for_pin(FFI::RequestId request_id, PinPromptReason reason, String const& rp_id, Function<void(Optional<String>)> on_pin)
{
    auto* view = view_to_ask_user_in(request_id);
    if (!view || !view->on_request_pin) {
        on_pin({});
        return;
    }
    view->on_request_pin(reason, rp_id, move(on_pin));
}

static void request_pin(FFI::RequestId request_id, FFI::WaitId wait, FFI::PinPromptReason reason, FFI::FfiBytes rp_id)
{
    ask_for_pin(request_id, static_cast<PinPromptReason>(reason), string(rp_id), [wait](Optional<String> pin) {
        // NB: CTAP wants the PIN in Unicode Normalization Form C.
        auto normalized_pin = pin.has_value() ? Unicode::normalize(*pin, Unicode::NormalizationForm::NFC) : String {};
        did_happen(wait, FFI::FfiEventKind::GavePin, 0, normalized_pin.bytes());
    });
}

static void show_message(FFI::RequestId request_id, FFI::PasskeyMessage message, FFI::FfiBytes rp_id)
{
    if (auto* view = view_to_ask_user_in(request_id); view && view->on_show_passkey_message)
        view->on_show_passkey_message(static_cast<PasskeyMessage>(message), string(rp_id));
}

static void dismiss_prompt(FFI::RequestId request_id)
{
    if (auto* view = view_to_ask_user_in(request_id); view && view->on_dismiss_passkey_prompt)
        view->on_dismiss_passkey_prompt();
}

static u64 verify_user(FFI::RequestId request_id, FFI::WaitId wait, FFI::FfiBytes action, bool can_ask_for_pin, FFI::FfiBytes rp_id)
{
    PlatformAuthenticatorBackend::RequestPin request_browser_pin;
    if (can_ask_for_pin) {
        request_browser_pin = [request_id, rp_id = string(rp_id)](PinPromptReason reason, Function<void(Optional<String>)> on_pin) {
            ask_for_pin(request_id, reason, rp_id, move(on_pin));
        };
    }
    auto has_system_prompt = !platform_backend()->verifies_user_with_pin();
    if (has_system_prompt)
        Application::the().did_open_system_prompt();
    return platform_backend()->verify_user(string(action), move(request_browser_pin), [wait, has_system_prompt](bool is_verified) {
        if (has_system_prompt)
            Application::the().did_close_system_prompt();
        did_happen(wait, FFI::FfiEventKind::VerifiedUser, is_verified ? 1 : 0);
    });
}

static FFI::FfiCredential ffi_credential(PublicKeyCredentialSource const& credential)
{
    return {
        .id = ffi(credential.id),
        .private_key = ffi(credential.private_key),
        .rp_id = ffi_bytes(credential.rp_id),
        .has_user_handle = credential.user_handle.has_value(),
        .user_handle = ffi(credential.user_handle.has_value() ? credential.user_handle->bytes() : ReadonlyBytes {}),
        .is_resident_credential = credential.is_resident_credential,
        .has_sign_count = credential.sign_count.has_value(),
        .sign_count = credential.sign_count.value_or(0),
        .backup_eligibility = credential.backup_eligibility,
        .backup_state = credential.backup_state,
        .user_name = credential.user_name.has_value() ? &*credential.user_name : nullptr,
        .user_display_name = credential.user_display_name.has_value() ? &*credential.user_display_name : nullptr,
        .has_creation_time = credential.creation_time.has_value(),
        .creation_time = credential.creation_time.has_value() ? credential.creation_time->nanoseconds_since_epoch() : 0,
        .has_last_used_time = credential.last_used_time.has_value(),
        .last_used_time = credential.last_used_time.has_value() ? credential.last_used_time->nanoseconds_since_epoch() : 0,
    };
}

static PublicKeyCredentialSource credential_source(FFI::FfiCredential const& credential)
{
    auto name = [](Utf16String const* name) { return name ? Optional<Utf16String> { *name } : Optional<Utf16String> {}; };
    auto time = [](bool has_time, i64 time) { return has_time ? Optional<UnixDateTime> { UnixDateTime::from_nanoseconds_since_epoch(time) } : Optional<UnixDateTime> {}; };
    return {
        .id = byte_buffer(credential.id),
        .private_key = byte_buffer(credential.private_key),
        .rp_id = string(credential.rp_id),
        .user_handle = credential.has_user_handle ? Optional<ByteBuffer> { byte_buffer(credential.user_handle) } : Optional<ByteBuffer> {},
        .is_resident_credential = credential.is_resident_credential,
        .sign_count = credential.has_sign_count ? Optional<u32> { credential.sign_count } : Optional<u32> {},
        .backup_eligibility = credential.backup_eligibility,
        .backup_state = credential.backup_state,
        .user_name = name(credential.user_name),
        .user_display_name = name(credential.user_display_name),
        .creation_time = time(credential.has_creation_time, credential.creation_time),
        .last_used_time = time(credential.has_last_used_time, credential.last_used_time),
    };
}

// Calls the backend with the credential, whose private key can be one in plain form and does not stay in memory after.
template<typename Callback>
static auto with_credential(FFI::FfiCredential const* ffi_source, Callback callback)
{
    auto credential = credential_source(*ffi_source);
    ScopeGuard forget_private_key = [&] { secure_zero(credential.private_key.data(), credential.private_key.size()); };
    return callback(*platform_backend(), credential);
}

static void tell_settings_pages()
{
    WebContentClient::for_each_client([](WebContentClient& client) {
        client.for_each_page([](WebContentPage& page) {
            if (auto* settings_ui = as_if<SettingsUI>(page.web_ui().ptr()))
                settings_ui->platform_passkeys_did_change();
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
}

static void run_on_thread(void* job, void (*work)(void*), void (*on_done)(void*))
{
    auto thread = Threading::Thread::construct("Security key"sv, [job, work, on_done, event_loop = Core::EventLoop::current_weak()]() -> intptr_t {
        work(job);
        // NB: Without the event loop, the process is on its way out, and the job must not die on this thread.
        if (auto strong_event_loop = event_loop->take())
            strong_event_loop->deferred_invoke([job, on_done] { on_done(job); });
        return 0;
    });
    thread->start();
    thread->detach();
}

#if defined(AK_OS_MACOS) || defined(AK_OS_LINUX)
static constexpr bool can_reach_security_keys = true;
#else
static constexpr bool can_reach_security_keys = false;
#endif

static bool has_means(FFI::Means means)
{
    switch (means) {
    case FFI::Means::PlatformBackend:
        return platform_backend();
    case FFI::Means::PlatformVerifiesUserWithPin:
        return platform_backend() && platform_backend()->verifies_user_with_pin();
    case FFI::Means::PlatformCanVerifyUser:
        return platform_backend() && platform_backend()->can_verify_user();
    case FFI::Means::PlatformCanKeepCredentials:
        return platform_backend() && platform_backend()->can_keep_credentials();
    case FFI::Means::PlatformCanHaveCredentials:
        return platform_backend() && platform_backend()->can_have_credentials();
    case FFI::Means::SecurityKeys:
        // NB: A test must not reach the devices of the machine that it runs on.
        return can_reach_security_keys && !is_test_mode();
    case FFI::Means::ConnectedSecurityKey:
        return FidoHIDDevice::is_any_connected();
    case FFI::Means::Phones:
        return BluetoothAdvertScanner::is_supported() && !is_test_mode();
    }
    VERIFY_NOT_REACHED();
}

// The connection to the phone that a ceremony waits for. The phone answers a scan of its QR code with a Bluetooth
// advert, and the rest goes through a WebSocket to a tunnel service, which RequestServer makes on every platform.
struct PhoneConnection {
    OwnPtr<BluetoothAdvertScanner> scanner;
    RefPtr<Requests::WebSocket> tunnel;
};

static HashMap<FFI::WaitId, PhoneConnection>& phone_connections()
{
    static NeverDestroyed<HashMap<FFI::WaitId, PhoneConnection>> connections;
    return *connections;
}

static bool listen_for_phone(FFI::WaitId wait)
{
    auto scanner = BluetoothAdvertScanner::create();
    if (!scanner)
        return false;
    auto& started_scanner = *scanner;
    phone_connections().set(wait, { .scanner = move(scanner), .tunnel = {} });
    started_scanner.start(
        { FFI::SERVICE_DATA_UUID, FFI::LEGACY_SERVICE_DATA_UUID },
        [wait](ReadonlyBytes service_data) { did_happen(wait, FFI::FfiEventKind::Advert, 0, service_data); },
        [wait](BluetoothAdvertScanner::Availability availability) {
            auto state = [&] {
                switch (availability) {
                case BluetoothAdvertScanner::Availability::Available:
                    return PhonePromptState::ShowsQRCode;
                case BluetoothAdvertScanner::Availability::PoweredOff:
                    return PhonePromptState::BluetoothIsOff;
                case BluetoothAdvertScanner::Availability::NotAllowed:
                    return PhonePromptState::BluetoothIsNotAllowed;
                case BluetoothAdvertScanner::Availability::NotSupported:
                    return PhonePromptState::NoBluetooth;
                }
                VERIFY_NOT_REACHED();
            }();
            did_happen(wait, FFI::FfiEventKind::BluetoothChanged, to_underlying(state));
        });
    return true;
}

static bool open_tunnel(FFI::WaitId wait, FFI::FfiBytes url_string, FFI::FfiBytes subprotocol)
{
    auto connection = phone_connections().find(wait);
    if (connection == phone_connections().end())
        return false;
    connection->value.scanner->stop();
    auto url = URL::Parser::basic_parse(string_view(url_string));
    auto client = Application::the().request_server_client();
    if (!url.has_value() || client.is_error())
        return false;

    // NB: The tunnel service gets nothing that tells it who the user is: no cookies, and no origin of a page.
    auto tunnel = client.value()->websocket_connect(*url, {}, url->origin().serialize().to_byte_string(), { ByteString { string_view(subprotocol) } }, {}, HTTP::HeaderList::create(), 0, {}, HTTP::Cookie::IncludeCredentials::No);
    if (!tunnel)
        return false;
    tunnel->on_open = [wait] { did_happen(wait, FFI::FfiEventKind::TunnelOpened); };
    tunnel->on_message = [wait](Requests::WebSocket::Message message) {
        // NB: Every message of the protocol is a binary one.
        did_happen(wait, message.is_text ? FFI::FfiEventKind::TunnelFailed : FFI::FfiEventKind::TunnelMessage, 0, message.data);
    };
    tunnel->on_error = [wait](Requests::WebSocket::Error) { did_happen(wait, FFI::FfiEventKind::TunnelFailed); };
    tunnel->on_close = [wait](u16, ByteString, bool) { did_happen(wait, FFI::FfiEventKind::TunnelFailed); };
    connection->value.tunnel = move(tunnel);
    return true;
}

static void send_to_phone(FFI::WaitId wait, FFI::FfiBytes message)
{
    if (auto connection = phone_connections().find(wait); connection != phone_connections().end() && connection->value.tunnel)
        connection->value.tunnel->send(string_view(message).bytes(), false);
}

static void close_phone(FFI::WaitId wait)
{
    auto connection = phone_connections().take(wait);
    if (!connection.has_value())
        return;
    connection->scanner->stop();
    if (auto& tunnel = connection->tunnel) {
        tunnel->on_open = nullptr;
        tunnel->on_message = nullptr;
        tunnel->on_error = nullptr;
        tunnel->on_close = nullptr;
        // NB: The close comes after the messages that were sent before it, so the phone still gets a last message.
        tunnel->close(1000);
    }
    // NB: This can be inside a call from the scanner or the tunnel, which outlive that call.
    Core::deferred_invoke([connection = connection.release_value()] { });
}

static FFI::Passkeys const& passkeys()
{
    static auto const* passkeys = [] {
        FFI::Host host {
            .has = has_means,
            .look_at_document = look_at_document,
            .end_request = end_request,
            .choose = choose,
            .show_security_key_prompt = show_security_key_prompt,
            .show_phone_prompt_state = show_phone_prompt_state,
            .request_pin = request_pin,
            .show_message = show_message,
            .dismiss_prompt = dismiss_prompt,
            .verify_user = verify_user,
            .cancel_user_verification = [](u64 id) { platform_backend()->cancel_user_verification(id); },
            .open_storage = [](FFI::WaitId wait, FFI::StorageOpener opener) {
                auto backend_opener = opener == FFI::StorageOpener::User ? PlatformAuthenticatorBackend::StorageOpener::User : PlatformAuthenticatorBackend::StorageOpener::Page;
                return platform_backend()->open_storage(backend_opener, [wait] { did_happen(wait, FFI::FfiEventKind::OpenedStorage); }); },
            .cancel_open_storage = [](u64 id) { platform_backend()->cancel_open_storage(id); },
            .load_credentials = [](void* context, void (*on_credential)(void*, FFI::FfiCredential const*)) {
                auto credentials = platform_backend()->load_credentials();
                if (!credentials.has_value())
                    return false;
                for (auto const& credential : *credentials) {
                    auto ffi_source = ffi_credential(credential);
                    on_credential(context, &ffi_source);
                }
                return true; },
            .store_credential = [](FFI::FfiCredential const* source) { return with_credential(source, [](auto& backend, auto& credential) { return backend.store_credential(credential); }); },
            .update_credential = [](FFI::FfiCredential const* source) { with_credential(source, [](auto& backend, auto& credential) { backend.update_credential(credential); }); },
            .remove_credential = [](FFI::FfiBytes id) { return platform_backend()->remove_credential(string_view(id).bytes()); },
            .presence_of_credential = [](FFI::FfiBytes id) {
                auto has_credential = platform_backend()->has_credential(string_view(id).bytes());
                if (!has_credential.has_value())
                    return FFI::CredentialPresence::Unknown;
                return *has_credential ? FFI::CredentialPresence::Present : FFI::CredentialPresence::Gone; },
            .unprotect_private_key = [](FFI::FfiCredential const* source, void* context, FFI::OnBytes on_private_key) { return with_credential(source, [&](auto& backend, auto& credential) {
                                                                                                                            auto is_unprotected = backend.unprotect_private_key(credential);
                                                                                                                            on_private_key(context, ffi(credential.private_key));
                                                                                                                            return is_unprotected;
                                                                                                                        }); },
            .protect_private_key = [](FFI::FfiCredential const* source, void* context, FFI::OnBytes on_private_key) { with_credential(source, [&](auto& backend, auto& credential) {
                                                                                                                          backend.protect_private_key(credential);
                                                                                                                          on_private_key(context, ffi(credential.private_key));
                                                                                                                      }); },
            .passkeys_did_change = tell_settings_pages,
            .defer = [](FFI::WaitId wait) { Core::deferred_invoke([wait] { did_happen(wait, FFI::FfiEventKind::Deferred); }); },
            .run_on_thread = run_on_thread,
            .open_new_devices = [](u64 const* known_device_ids, size_t known_device_count, void* devices, FFI::FfiAddDevice add_device) {
                HashTable<u64> known;
                for (auto id : ReadonlySpan<u64> { known_device_ids, known_device_count })
                    known.set(id);
                for (auto& device : FidoHIDDevice::open_new_devices(known)) {
                    auto id = device->id();
                    // NB: The session owns the device until it gives it to close_device.
                    add_device(devices, device.leak_ptr(), id);
                } },
            .write_report = [](void* device, u8 const* report) { return !static_cast<FidoHIDDevice*>(device)->write_report({ report, FidoHIDDevice::report_size }).is_error(); },
            .read_report = [](void* device, u32 timeout_in_milliseconds, u8* report) -> i32 {
                auto input = static_cast<FidoHIDDevice*>(device)->read_report(timeout_in_milliseconds);
                if (input.is_error())
                    return -1;
                if (!input.value().has_value())
                    return 0;
                input.value()->span().copy_to({ report, FidoHIDDevice::report_size });
                return 1;
            },
            .close_device = [](void* device) { delete static_cast<FidoHIDDevice*>(device); },
            .listen_for_phone = listen_for_phone,
            .open_tunnel = open_tunnel,
            .send_to_phone = send_to_phone,
            .close_phone = close_phone,
        };
        return FFI::webview_passkeys_create(&host);
    }();
    return *passkeys;
}

static FFI::DocumentId ffi_document_id(Web::HTML::CrossProcessId id)
{
    return { .namespace_id = id.namespace_id, .local_id = id.local_id };
}

static FFI::RequestId next_request_id()
{
    static FFI::RequestId last_request_id = 0;
    return ++last_request_id;
}

template<typename Result>
static void start_request(WebContentPage& page, Web::HTML::CrossProcessId document_id, FFI::FfiRequest const& request, IPC::Reply<Result> reply)
{
    // NB: A page can host a document before it has a view, and after its view is gone.
    if (!page.is_open() || !page.view_if_exists())
        return;
    auto request_id = next_request_id();
    // NB: The callback goes with the reply.
    reply.on_cancelled([request_id] { FFI::webview_passkeys_cancel_request(&passkeys(), request_id); });
    pending_requests().set(request_id, { .page = page, .reply = move(reply) });

    auto lifetime = FFI::webview_passkeys_start_request(&passkeys(), request_id, &page, ffi_document_id(document_id), &request);
    auto pending_request = pending_requests().find(request_id);
    if (lifetime == 0 || pending_request == pending_requests().end())
        return;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(lifetime), [request_id] {
        // NB: The timer outlives the end of the request, which would otherwise take it away here.
        auto protected_timer = pending_requests().get(request_id)->lifetime_timer;
        FFI::webview_passkeys_cancel_request(&passkeys(), request_id);
    });
    timer->start();
    pending_request->value.lifetime_timer = move(timer);
}

static Vector<FFI::FfiBytes> ffi_byte_strings(Vector<ByteBuffer> const& buffers)
{
    Vector<FFI::FfiBytes> byte_strings;
    byte_strings.ensure_capacity(buffers.size());
    for (auto const& buffer : buffers)
        byte_strings.unchecked_append(ffi(buffer));
    return byte_strings;
}

void make_credential(WebContentPage& page, Web::HTML::CrossProcessId document_id, MakeCredentialRequest const& request, IPC::Reply<MakeCredentialResult> reply)
{
    auto exclude_credential_ids = ffi_byte_strings(request.exclude_credential_ids);
    FFI::FfiRequest ffi_request {
        .is_for_new_credential = true,
        .challenge = ffi(request.challenge),
        .rp_id = ffi_bytes(request.rp_id),
        .credential_ids = exclude_credential_ids.data(),
        .credential_id_count = exclude_credential_ids.size(),
        .user_verification = static_cast<FFI::UserVerificationRequirement>(request.user_verification),
        .rp_name = &request.rp_name,
        .user_id = ffi(request.user_id),
        .user_name = &request.user_name,
        .user_display_name = &request.user_display_name,
        .public_key_algorithms = request.public_key_algorithms.data(),
        .public_key_algorithm_count = request.public_key_algorithms.size(),
        .has_authenticator_attachment = request.authenticator_attachment.has_value(),
        .authenticator_attachment = static_cast<FFI::AuthenticatorAttachment>(request.authenticator_attachment.value_or(AuthenticatorAttachment::Platform)),
        .resident_key = static_cast<FFI::ResidentKeyRequirement>(request.resident_key),
        .is_conditional = false,
        .has_timeout = request.timeout.has_value(),
        .timeout = request.timeout.value_or(0),
    };
    start_request(page, document_id, ffi_request, move(reply));
}

void get_assertion(WebContentPage& page, Web::HTML::CrossProcessId document_id, GetAssertionRequest const& request, IPC::Reply<GetAssertionResult> reply)
{
    auto allow_credential_ids = ffi_byte_strings(request.allow_credential_ids);
    FFI::FfiRequest ffi_request {
        .is_for_new_credential = false,
        .challenge = ffi(request.challenge),
        .rp_id = ffi_bytes(request.rp_id),
        .credential_ids = allow_credential_ids.data(),
        .credential_id_count = allow_credential_ids.size(),
        .user_verification = static_cast<FFI::UserVerificationRequirement>(request.user_verification),
        .rp_name = nullptr,
        .user_id = {},
        .user_name = nullptr,
        .user_display_name = nullptr,
        .public_key_algorithms = nullptr,
        .public_key_algorithm_count = 0,
        .has_authenticator_attachment = false,
        .authenticator_attachment = FFI::AuthenticatorAttachment::Platform,
        .resident_key = FFI::ResidentKeyRequirement::Discouraged,
        .is_conditional = request.is_conditional,
        .has_timeout = request.timeout.has_value(),
        .timeout = request.timeout.value_or(0),
    };
    start_request(page, document_id, ffi_request, move(reply));
}

void did_focus_field(WebContentPage& page, Web::HTML::CrossProcessId document_id)
{
    FFI::webview_passkeys_did_focus_field(&passkeys(), &page, ffi_document_id(document_id));
}

void page_did_close(WebContentPage& page)
{
    Vector<FFI::RequestId> request_ids;
    for (auto const& [request_id, request] : pending_requests()) {
        if (request.page.ptr() == &page)
            request_ids.append(request_id);
    }
    for (auto request_id : request_ids)
        FFI::webview_passkeys_cancel_request(&passkeys(), request_id);
}

bool is_user_verifying_platform_authenticator_available(ViewImplementation const& view)
{
    return FFI::webview_passkeys_is_user_verifying_platform_authenticator_available(&passkeys(), view.view_id(), !!view.on_request_pin);
}

String run_automation_command(u64 view_id, StringView command, StringView parameters)
{
    String response;
    FFI::webview_passkeys_run_automation_command(&passkeys(), view_id, ffi_bytes(command), ffi_bytes(parameters), &response, set_string);
    return response;
}

void remove_virtual_authenticators_of_view(u64 view_id)
{
    FFI::webview_passkeys_remove_virtual_authenticators_of_view(&passkeys(), view_id);
}

void open_storage(Function<void()> on_done)
{
    if (auto* backend = platform_backend())
        backend->open_storage(PlatformAuthenticatorBackend::StorageOpener::User, move(on_done));
    else
        on_done();
}

JsonValue passkeys_for_settings()
{
    String passkeys_json;
    FFI::webview_passkeys_for_settings(&passkeys(), &passkeys_json, set_string);
    return MUST(JsonValue::from_string(passkeys_json));
}

bool remove_passkey(StringView id)
{
    return FFI::webview_passkeys_remove_passkey(&passkeys(), ffi_bytes(id));
}

}
